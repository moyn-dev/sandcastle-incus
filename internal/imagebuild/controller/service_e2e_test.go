package controller

import (
	"archive/tar"
	"bytes"
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/client"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/worker"
	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// fakeIncus is a build project whose workers answer the attempt's commands: a build that exits with buildCode
// (or waits until released when block is set), and an export of a bootable rootfs.
type fakeIncus struct {
	mu        sync.Mutex
	buildCode int
	block     chan struct{}
	launched  []worker.Spec
	live      map[string]bool
	deleted   []string
	unpacked  []byte
	leftovers []string
}

func newFakeIncus() *fakeIncus { return &fakeIncus{live: map[string]bool{}} }

func (f *fakeIncus) Launch(ctx context.Context, spec worker.Spec) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.launched = append(f.launched, spec)
	f.live[spec.Name] = true
	return nil
}

func (f *fakeIncus) Exec(ctx context.Context, name string, command []string, stdin io.Reader, stdout, stderr io.Writer) (int, error) {
	script := strings.Join(command, " ")
	switch {
	case strings.Contains(script, "tar -x"):
		data, _ := io.ReadAll(stdin)
		f.mu.Lock()
		f.unpacked = data
		f.mu.Unlock()
	case strings.Contains(script, "docker build"):
		io.WriteString(stdout, "-- base: docker build -t sandcastle/kitchen-base:1\nStep 1/2 : FROM ubuntu\n")
		if f.block != nil {
			select {
			case <-f.block:
			case <-ctx.Done():
				return -1, ctx.Err()
			}
		}
		return f.buildCode, nil
	case strings.Contains(script, "docker export"):
		stdout.Write(bootableExport())
	}
	return 0, nil
}

func (f *fakeIncus) Delete(ctx context.Context, name string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	delete(f.live, name)
	f.deleted = append(f.deleted, name)
	return nil
}

func (f *fakeIncus) List(ctx context.Context, prefix string) ([]string, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	out := append([]string(nil), f.leftovers...)
	f.leftovers = nil
	for name := range f.live {
		out = append(out, name)
	}
	return out, nil
}

func (f *fakeIncus) liveWorkers() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return len(f.live)
}

func bootableExport() []byte {
	var buf bytes.Buffer
	tw := tar.NewWriter(&buf)
	for _, f := range []struct{ name, body string }{
		{".dockerenv", ""}, {"etc/os-release", "ID=ubuntu\nVERSION_CODENAME=noble\n"}, {"etc/resolv.conf", "nameserver 172.17.0.1\n"},
		{"usr/sbin/init", "x"}, {"usr/lib/systemd/systemd", "x"}, {"usr/bin/cloud-init", "x"},
		{"usr/sbin/sshd", "x"}, {"usr/bin/sudo", "x"},
	} {
		tw.WriteHeader(&tar.Header{Name: f.name, Mode: 0o755, Size: int64(len(f.body)), Typeflag: tar.TypeReg, ModTime: time.Unix(1, 0)})
		tw.Write([]byte(f.body))
	}
	tw.Close()
	return buf.Bytes()
}

// harness is one controller on a loopback mTLS listener with two enrolled clients and one that is not.
type harness struct {
	t        *testing.T
	incus    *fakeIncus
	exec     *Executor
	kitchen  *client.Client // enrolled for kitchen
	other    *client.Client // enrolled for other, pointed at kitchen
	stranger *client.Client // not enrolled
}

func newHarness(t *testing.T) *harness {
	t.Helper()
	dir := t.TempDir()
	cfg := Config{
		Schema: ConfigSchema, Install: "sc", Tenant: "acme", Listen: "127.0.0.1:0", DataDir: dir, Execution: api.ExecutionIsolated,
		Architecture: "amd64",
		Worker: &WorkerConfig{IncusDir: "/x", Remote: "r", Project: "build", Network: "ibnet", Image: "image-build-worker",
			Type: "container", CPUs: 2, MemoryMiB: 2048, DiskGiB: 10, Processes: 2000, BuildMinutes: 1},
	}
	if err := cfg.Validate(); err != nil {
		t.Fatal(err)
	}
	st, err := store.Open(context.Background(), cfg.DBPath(), store.Options{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { st.Close() })

	now := time.Now()
	serverCert, _, err := cfg.Identity().Ensure("controller", []string{"127.0.0.1"}, time.Hour, false, now)
	if err != nil {
		t.Fatal(err)
	}
	ids := map[string]api.Identity{}
	var file EnrollmentFile
	file.Schema = EnrollmentsSchema
	for _, who := range []string{"kitchen", "other", "stranger"} {
		id := api.IdentityIn(filepath.Join(dir, "clients", who))
		cert, _, err := id.Ensure(who, nil, time.Hour, false, now)
		if err != nil {
			t.Fatal(err)
		}
		ids[who] = id
		if who != "stranger" {
			file = file.Put(Enrollment{Fingerprint: api.Fingerprint(cert.Raw), LaunchProject: who, GitHubHost: "github.com", Label: who,
				NotAfter: now.Add(time.Hour), EnrolledAt: now})
		}
	}
	data, _ := json.Marshal(file)
	if err := os.WriteFile(cfg.EnrollmentsPath(), data, 0o600); err != nil {
		t.Fatal(err)
	}

	svc := NewService(cfg, st)
	svc.logf = t.Logf
	srv := NewServer(svc, NewEnrollments(cfg.EnrollmentsPath()))
	pair, err := tls.LoadX509KeyPair(cfg.Identity().CertFile, cfg.Identity().KeyFile)
	if err != nil {
		t.Fatal(err)
	}
	l, err := tls.Listen("tcp", "127.0.0.1:0", srv.TLSConfig(pair))
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(cancel)
	go srv.Serve(ctx, l)

	incus := newFakeIncus()
	exec := NewExecutor(cfg, st, incus, "test-owner", t.Logf)
	exec.beat, exec.idle = 50*time.Millisecond, 20*time.Millisecond
	// The executor logs through t.Logf, so the test must not end while it runs: cancel, then wait.
	ran := make(chan struct{})
	go func() { defer close(ran); exec.Run(ctx) }()
	t.Cleanup(func() { cancel(); <-ran })

	open := func(who string) *client.Client {
		id := ids[who]
		kp, err := tls.LoadX509KeyPair(id.CertFile, id.KeyFile)
		if err != nil {
			t.Fatal(err)
		}
		return client.New(client.ServiceFile{Schema: client.ServiceSchema, Address: l.Addr().String(),
			ServerFingerprint: api.Fingerprint(serverCert.Raw), Project: "kitchen"}, kp)
	}
	return &harness{t: t, incus: incus, exec: exec, kitchen: open("kitchen"), other: open("other"), stranger: open("stranger")}
}

func buildTar() []byte {
	var buf bytes.Buffer
	tw := tar.NewWriter(&buf)
	for _, name := range []string{"base/Dockerfile", "recipe/.kitchen/Dockerfile", "context/README"} {
		tw.WriteHeader(&tar.Header{Name: name, Mode: 0o644, Size: 2, Typeflag: tar.TypeReg})
		tw.Write([]byte("x\n"))
	}
	tw.Close()
	return buf.Bytes()
}

func runRequest(t *testing.T, id string) client.RunRequest {
	return client.RunRequest{
		RepositoryID: 42, RequestID: id, Refresh: true, Tar: buildTar(), Out: t.TempDir(), Poll: 20 * time.Millisecond,
		Build: api.Build{Key: strings.Repeat("ab", 32), RecipePath: ".kitchen/Dockerfile", Commit: strings.Repeat("c", 40), Architecture: "amd64"},
	}
}

func TestABuildRunsInAWorkerAndTheClientFetchesTheImageByItsFingerprint(t *testing.T) {
	h := newHarness(t)
	req := runRequest(t, "kitchen-1-1")
	var progress bytes.Buffer
	res := h.kitchen.Run(context.Background(), req, &progress)
	if !res.OK {
		t.Fatalf("result %+v\n%s", res, progress.String())
	}
	got, err := machineimage.SplitFingerprint(filepath.Join(req.Out, api.ArtifactMetadata), filepath.Join(req.Out, api.ArtifactRootfs))
	if err != nil || got != res.Fingerprint {
		t.Fatalf("fetched %s (%v), result %s", got, err, res.Fingerprint)
	}
	var phases []string
	for _, p := range res.Phases {
		phases = append(phases, p.Phase)
	}
	if strings.Join(phases, ",") != "builder,context,build,package" {
		t.Fatalf("phases %v", phases)
	}
	if !strings.Contains(progress.String(), "Step 1/2 : FROM ubuntu") || strings.Contains(progress.String(), "phase-done") {
		t.Fatalf("progress:\n%s", progress.String())
	}
	if !bytes.Equal(h.incus.unpacked, req.Tar) {
		t.Fatal("the worker did not get exactly the build tar")
	}
	spec := h.incus.launched[0]
	if spec.Network != "ibnet" || spec.CPUs != 2 || spec.MemoryMiB != 2048 || spec.Processes != 2000 || spec.Type != "container" {
		t.Fatalf("worker spec %+v", spec)
	}
	waitFor(t, func() bool { return h.incus.liveWorkers() == 0 })

	// The same request again is a replay: the same job, its image fetched again.
	again := runRequest(t, "kitchen-1-1")
	res2 := h.kitchen.Run(context.Background(), again, io.Discard)
	if !res2.OK || res2.JobID != res.JobID || res2.Fingerprint != res.Fingerprint {
		t.Fatalf("replay %+v, first %+v", res2, res)
	}
	if len(h.incus.launched) != 1 {
		t.Fatalf("a replay launched %d workers", len(h.incus.launched))
	}
}

func TestAFailedBuildNamesItsPhaseAndDeletesItsWorker(t *testing.T) {
	h := newHarness(t)
	h.incus.buildCode = 13
	res := h.kitchen.Run(context.Background(), runRequest(t, "kitchen-2-1"), io.Discard)
	if res.OK || res.Phase != "build" || res.Code != "build_failed" || !strings.Contains(res.Message, "repository's Dockerfile failed") {
		t.Fatalf("result %+v", res)
	}
	waitFor(t, func() bool { return h.incus.liveWorkers() == 0 })
}

func TestABuildPastItsLimitFailsWithDeadlineAndDeletesItsWorker(t *testing.T) {
	h := newHarness(t)
	h.exec.limit = 300 * time.Millisecond
	h.incus.block = make(chan struct{})
	res := h.kitchen.Run(context.Background(), runRequest(t, "kitchen-3-1"), io.Discard)
	if res.OK || res.Code != "build_deadline" || !strings.Contains(res.Message, "did not finish") {
		t.Fatalf("result %+v", res)
	}
	waitFor(t, func() bool { return h.incus.liveWorkers() == 0 })
}

func TestAStoppedClientCancelsTheBuildAndItsWorkerGoes(t *testing.T) {
	h := newHarness(t)
	h.incus.block = make(chan struct{})
	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		waitFor(t, func() bool { return h.incus.liveWorkers() == 1 })
		time.Sleep(100 * time.Millisecond)
		cancel()
	}()
	res := h.kitchen.Run(ctx, runRequest(t, "kitchen-4-1"), io.Discard)
	if res.OK {
		t.Fatalf("result %+v", res)
	}
	waitFor(t, func() bool { return h.incus.liveWorkers() == 0 })
	job, err := h.kitchen.Status(context.Background(), api.JobRequest{Handle: h.kitchen.Handle(42), JobID: res.JobID})
	if err != nil {
		t.Fatal(err)
	}
	waitFor(t, func() bool {
		job, _ = h.kitchen.Status(context.Background(), api.JobRequest{Handle: h.kitchen.Handle(42), JobID: res.JobID})
		return job != nil && job.State == "cancelled"
	})
}

func TestCancelByRequestIDStopsTheBuild(t *testing.T) {
	h := newHarness(t)
	h.incus.block = make(chan struct{})
	done := make(chan client.Result, 1)
	go func() { done <- h.kitchen.Run(context.Background(), runRequest(t, "kitchen-5-1"), io.Discard) }()
	waitFor(t, func() bool { return h.incus.liveWorkers() == 1 })
	if _, err := h.kitchen.Cancel(context.Background(), api.CancelRequest{Handle: h.kitchen.Handle(42), RequestID: "kitchen-5-1"}); err != nil {
		t.Fatal(err)
	}
	res := <-done
	if res.OK || res.Code != "cancelled" {
		t.Fatalf("result %+v", res)
	}
	waitFor(t, func() bool { return h.incus.liveWorkers() == 0 })
	none, err := h.kitchen.Cancel(context.Background(), api.CancelRequest{Handle: h.kitchen.Handle(42), RequestID: "never-sent"})
	if err != nil || none.State != "none" {
		t.Fatalf("cancel of an unknown request: %+v %v", none, err)
	}
}

func TestTwoRequestsForOneKeyShareOneWorker(t *testing.T) {
	h := newHarness(t)
	h.incus.block = make(chan struct{})
	results := make(chan client.Result, 2)
	for _, id := range []string{"kitchen-6-1", "kitchen-6-2"} {
		go func() { results <- h.kitchen.Run(context.Background(), runRequest(t, id), io.Discard) }()
	}
	waitFor(t, func() bool { return h.incus.liveWorkers() == 1 })
	time.Sleep(200 * time.Millisecond)
	close(h.incus.block)
	a, b := <-results, <-results
	if !a.OK || !b.OK || a.JobID != b.JobID || len(h.incus.launched) != 1 {
		t.Fatalf("results %+v %+v, %d workers", a, b, len(h.incus.launched))
	}
}

func TestOnlyTheEnrolledProjectReachesItsJobs(t *testing.T) {
	h := newHarness(t)
	res := h.kitchen.Run(context.Background(), runRequest(t, "kitchen-7-1"), io.Discard)
	if !res.OK {
		t.Fatalf("result %+v", res)
	}
	ctx := context.Background()
	var ae *api.Error
	// Enrolled for another Launch Project: every answer about this one is not found, the same as no job.
	for name, err := range map[string]error{
		"status": second(h.other.Status(ctx, api.JobRequest{Handle: h.other.Handle(42), JobID: res.JobID})),
		"logs":   second(h.other.Logs(ctx, api.LogsRequest{Handle: h.other.Handle(42), JobID: res.JobID})),
		"cancel": second(h.other.Cancel(ctx, api.CancelRequest{Handle: h.other.Handle(42), JobID: res.JobID})),
		"fetch":  h.other.Fetch(ctx, api.ArtifactRequest{Handle: h.other.Handle(42), JobID: res.JobID, File: api.ArtifactRootfs}, io.Discard),
		"submit": resultError(h.other.Run(ctx, runRequest(t, "other-1"), io.Discard)),
	} {
		if !errors.As(err, &ae) || ae.Code != api.CodeNotFound {
			t.Fatalf("%s from another project: %v", name, err)
		}
	}
	// The right project, another repository: not found either.
	if _, err := h.kitchen.Status(ctx, api.JobRequest{Handle: h.kitchen.Handle(43), JobID: res.JobID}); !errors.As(err, &ae) || ae.Code != api.CodeNotFound {
		t.Fatalf("another repository: %v", err)
	}
	// Not enrolled: the handshake fails, nothing is answered.
	if _, err := h.stranger.Info(ctx); err == nil || errors.As(err, &ae) {
		t.Fatalf("an unenrolled client: %v", err)
	}
}

func TestASweepDeletesAWorkerNoAttemptRuns(t *testing.T) {
	h := newHarness(t)
	h.incus.mu.Lock()
	h.incus.leftovers = []string{worker.Prefix + "leftover"}
	h.incus.mu.Unlock()
	waitFor(t, func() bool {
		h.incus.mu.Lock()
		defer h.incus.mu.Unlock()
		for _, d := range h.incus.deleted {
			if d == worker.Prefix+"leftover" {
				return true
			}
		}
		return false
	})
}

func second[T any](_ T, err error) error { return err }

func waitFor(t *testing.T, ok func() bool) {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for !ok() {
		if time.Now().After(deadline) {
			t.Fatal("timed out")
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func resultError(r client.Result) error {
	if r.OK {
		return nil
	}
	return &api.Error{Code: api.Code(r.Code), Message: r.Message}
}

func TestARevokedOrExpiredEnrollmentIsRefusedWithoutARestart(t *testing.T) {
	h := newHarness(t)
	ctx := context.Background()
	if _, err := h.kitchen.Info(ctx); err != nil {
		t.Fatal(err)
	}
	path := h.exec.cfg.EnrollmentsPath()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var file EnrollmentFile
	if err := json.Unmarshal(data, &file); err != nil {
		t.Fatal(err)
	}
	expired := file
	expired.Enrollments = nil
	for _, e := range file.Enrollments {
		if e.LaunchProject == "kitchen" {
			e.NotAfter = time.Now().Add(-time.Minute)
		}
		expired.Enrollments = append(expired.Enrollments, e)
	}
	writeEnrollments(t, path, expired)
	if _, err := h.kitchen.Info(ctx); err == nil {
		t.Fatal("an expired enrollment was served")
	}
	revoked, _ := file.Remove("kitchen", "")
	writeEnrollments(t, path, revoked)
	if _, err := h.kitchen.Info(ctx); err == nil {
		t.Fatal("a revoked enrollment was served")
	}
	writeEnrollments(t, path, file)
	if _, err := h.kitchen.Info(ctx); err != nil {
		t.Fatalf("a renewed enrollment: %v", err)
	}
}

func writeEnrollments(t *testing.T, path string, f EnrollmentFile) {
	t.Helper()
	data, _ := json.Marshal(f)
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, data, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(tmp, path); err != nil {
		t.Fatal(err)
	}
}
