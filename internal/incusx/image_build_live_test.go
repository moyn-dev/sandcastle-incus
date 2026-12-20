package incusx

import (
	"archive/tar"
	"bytes"
	"context"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	incus "github.com/lxc/incus/v6/client"

	ibapi "github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/controller"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/worker"
)

// TestImageBuildWorkersLive runs the image build service's isolation on the local Incus (unix socket): the build
// network's ACL, the restricted project, the worker image, and real attempts (ready, failed, past their limit,
// cancelled), each leaving no worker. It changes the local Incus only under the names below and removes them at
// the end. SANDCASTLE_IMAGEBUILD_LIVE=1 runs it; SANDCASTLE_IMAGEBUILD_LIVE_KEEP=1 keeps the project, network and
// worker image for a second run.
func TestImageBuildWorkersLive(t *testing.T) {
	if os.Getenv("SANDCASTLE_IMAGEBUILD_LIVE") != "1" {
		t.Skip("SANDCASTLE_IMAGEBUILD_LIVE=1 runs the image build service on the local Incus")
	}
	const project, network, acl = "imagebuild-livetest", "ibn-livetest", "ibn-livetest-egress"
	raw, err := incus.ConnectIncusUnix("", nil)
	if err != nil {
		t.Fatal(err)
	}
	pool := os.Getenv("SANDCASTLE_IMAGEBUILD_LIVE_POOL")
	if pool == "" {
		pool = "default"
	}
	ctx := context.Background()
	c := TenantCreator{Log: func(s string) { t.Log(s) }}
	if _, err := c.ensureImageBuildNetwork(raw, network, acl, os.Getenv("SANDCASTLE_IMAGEBUILD_LIVE_SUBNET"), nil); err != nil {
		t.Fatal(err)
	}
	if _, err := c.ensureImageBuildProject(raw, project, network, pool, 20); err != nil {
		t.Fatal(err)
	}
	if os.Getenv("SANDCASTLE_IMAGEBUILD_LIVE_KEEP") != "1" {
		t.Cleanup(func() { removeLive(t, raw, project, network, acl) })
	}
	start := time.Now()
	if _, err := c.ensureImageBuildWorkerImage(ctx, raw, project, ImageBuildDefaultWorkerSource, "container", false); err != nil {
		t.Fatal(err)
	}
	t.Logf("worker image ready after %s", time.Since(start).Round(time.Second))
	workers := &ImageBuildWorkers{server: raw.UseProject(project)}

	t.Run("egress reaches the internet and nothing private", func(t *testing.T) {
		spec := worker.Spec{Name: "ibw-liveprobe", Image: ImageBuildWorkerImage, Type: "container", Network: network, CPUs: 1, MemoryMiB: 1024, Processes: 1000}
		_ = workers.Delete(ctx, spec.Name)
		if err := workers.Launch(ctx, spec); err != nil {
			t.Fatal(err)
		}
		defer workers.Delete(ctx, spec.Name)
		var out bytes.Buffer
		workers.Exec(ctx, spec.Name, worker.Ready, strings.NewReader(""), &out, &out)
		targets := strings.Fields(os.Getenv("SANDCASTLE_IMAGEBUILD_LIVE_PRIVATE"))
		if n, _, err := raw.GetNetwork(network); err == nil {
			gw, _, _ := strings.Cut(n.Config["ipv4.address"], "/")
			// The build bridge's own address on the host: sshd and T3 listen on every address there.
			targets = append(targets, gw+":22", gw+":3773")
		}
		targets = append(targets, "100.100.100.100:53", "169.254.169.254:80", "10.0.0.1:443", "192.168.0.1:80")
		for _, target := range targets {
			host, port, _ := strings.Cut(target, ":")
			code, _ := workers.Exec(ctx, spec.Name, []string{"timeout", "6", "bash", "-c", "exec 3<>/dev/tcp/" + host + "/" + port},
				strings.NewReader(""), &out, &out)
			t.Logf("probe %s: exit %d", target, code)
			if code == 0 && port == "53" && hostLocal(host) {
				// Incus's bridge ACLs always let DNS to the host through (ADR-0042, consequences).
				t.Logf("a worker reaches the host's DNS listener %s, as Incus's bridge ACLs allow", target)
			} else if code == 0 {
				t.Errorf("a worker reaches %s", target)
			}
		}
		code, _ := workers.Exec(ctx, spec.Name, []string{"timeout", "20", "bash", "-c", "exec 3<>/dev/tcp/deb.debian.org/80"}, strings.NewReader(""), &out, &out)
		if code != 0 {
			t.Errorf("a worker does not reach deb.debian.org: %s", out.String())
		}
		var limits, limitsErr bytes.Buffer
		code, err := workers.Exec(ctx, spec.Name, []string{"sh", "-c", "nproc; cat /sys/fs/cgroup/memory.max; cat /sys/fs/cgroup/pids.max; test -e /run/secrets || echo no-secrets"},
			strings.NewReader(""), &limits, &limitsErr)
		t.Logf("inside a worker (exit %d, %v): %q %q", code, err, limits.String(), limitsErr.String())
		if got := strings.Fields(limits.String()); len(got) != 4 || got[0] != "1" || got[1] != "1073741824" || got[2] != "1000" || got[3] != "no-secrets" {
			t.Errorf("the worker's CPUs, memory, processes and secrets are %v, want [1 1073741824 1000 no-secrets]", got)
		}
	})

	dir := t.TempDir()
	cfg := controller.Config{Schema: controller.ConfigSchema, Install: "live", Tenant: "live", Listen: "127.0.0.1:0", DataDir: dir,
		Execution: ibapi.ExecutionIsolated, Architecture: "amd64",
		Worker: &controller.WorkerConfig{IncusDir: "/unused", Remote: "local", Project: project, Network: network, Image: ImageBuildWorkerImage,
			Type: "container", CPUs: 2, MemoryMiB: 4096, DiskGiB: 20, Processes: 4000, BuildMinutes: 25}}
	st, err := store.Open(ctx, cfg.DBPath(), store.Options{})
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	svc := controller.NewService(cfg, st)
	who := controller.Enrollment{LaunchProject: "boxes", GitHubHost: "github.com", NotAfter: time.Now().Add(time.Hour)}
	exec := controller.NewExecutor(cfg, st, workers, "live", t.Logf)

	attempt := func(t *testing.T, id, recipe string, limit time.Duration, cancelAfter time.Duration) *ibapi.Job {
		t.Helper()
		sub, e := svc.Submit(ctx, who, ibapi.SubmitRequest{API: ibapi.APIVersion, Handle: ibapi.Handle{Project: "boxes", RepositoryID: 1},
			RequestID: id, Refresh: true, Build: ibapi.Build{Key: strings.Repeat("0", 63) + string(id[len(id)-1]), RecipePath: ".kitchen/Dockerfile",
				Commit: strings.Repeat("a", 40), Architecture: "amd64"}}, bytes.NewReader(liveTar(t, recipe)))
		if e != nil {
			t.Fatal(e)
		}
		job, fence, err := st.ClaimNext(ctx, "live")
		if err != nil {
			t.Fatal(err)
		}
		if cancelAfter > 0 {
			go func() {
				time.Sleep(cancelAfter)
				svc.Cancel(ctx, who, ibapi.CancelRequest{API: ibapi.APIVersion, Handle: ibapi.Handle{Project: "boxes", RepositoryID: 1}, JobID: sub.JobID})
			}()
		}
		start := time.Now()
		exec.AttemptWithin(ctx, job, fence, limit)
		got, e := svc.Status(ctx, who, ibapi.JobRequest{API: ibapi.APIVersion, Handle: ibapi.Handle{Project: "boxes", RepositoryID: 1}, JobID: sub.JobID})
		if e != nil {
			t.Fatal(e)
		}
		page, _ := svc.Logs(ctx, who, ibapi.LogsRequest{API: ibapi.APIVersion, Handle: ibapi.Handle{Project: "boxes", RepositoryID: 1}, JobID: sub.JobID})
		var tail []string
		for _, l := range page.Lines {
			tail = append(tail, l.Line)
		}
		if len(tail) > 25 {
			tail = tail[len(tail)-25:]
		}
		t.Logf("%s: %s %s after %s\n%s", id, got.State, got.ErrorCode, time.Since(start).Round(time.Second), strings.Join(tail, "\n"))
		left, _ := workers.List(ctx, worker.Prefix)
		if len(left) != 0 {
			t.Errorf("workers left after %s: %v", id, left)
		}
		return got
	}

	t.Run("a build is packaged and its worker deleted", func(t *testing.T) {
		job := attempt(t, "live-ready-1", "FROM sandcastle/kitchen-base:1\nRUN apt-get update && apt-get install -y hello && rm -rf /var/lib/apt/lists/*\n", 25*time.Minute, 0)
		if job.State != "ready" || job.Version == nil {
			t.Fatalf("job %+v", job)
		}
		for _, f := range []string{ibapi.ArtifactMetadata, ibapi.ArtifactRootfs} {
			info, err := os.Stat(filepath.Join(cfg.ArtifactDir(), job.ID, f))
			if err != nil {
				t.Fatal(err)
			}
			t.Logf("%s: %d bytes", f, info.Size())
		}
		t.Logf("fingerprint %s", job.Version.Fingerprint)
	})
	t.Run("a failing build", func(t *testing.T) {
		job := attempt(t, "live-fail-2", "FROM sandcastle/kitchen-base:1\nRUN echo failing-on-purpose && false\n", 25*time.Minute, 0)
		if job.State != "failed" || job.ErrorCode != "build_failed" {
			t.Fatalf("job %+v", job)
		}
	})
	t.Run("a build past its limit", func(t *testing.T) {
		job := attempt(t, "live-late-3", "FROM sandcastle/kitchen-base:1\nRUN sleep 900\n", 4*time.Minute, 0)
		if job.State != "failed" || !strings.HasSuffix(job.ErrorCode, "_deadline") {
			t.Fatalf("job %+v", job)
		}
	})
	t.Run("a cancelled build", func(t *testing.T) {
		job := attempt(t, "live-cancel-4", "FROM sandcastle/kitchen-base:1\nRUN sleep 900\n", 25*time.Minute, 90*time.Second)
		if job.State != "cancelled" {
			t.Fatalf("job %+v", job)
		}
	})
}

// hostLocal says whether ip is an address of this host.
func hostLocal(ip string) bool {
	addrs, _ := net.InterfaceAddrs()
	for _, a := range addrs {
		if n, ok := a.(*net.IPNet); ok && n.IP.String() == ip {
			return true
		}
	}
	return false
}

// liveTar is the Kitchen's build tar: base/ from images/kitchen-base, the recipe, an empty context.
func liveTar(t *testing.T, recipe string) []byte {
	var buf bytes.Buffer
	tw := tar.NewWriter(&buf)
	root := filepath.Join("..", "..", "images", "kitchen-base")
	filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		rel, _ := filepath.Rel(root, path)
		info, _ := d.Info()
		tw.WriteHeader(&tar.Header{Name: "base/" + rel, Mode: int64(info.Mode().Perm()), Size: int64(len(data)), Typeflag: tar.TypeReg})
		tw.Write(data)
		return nil
	})
	tw.WriteHeader(&tar.Header{Name: "recipe/.kitchen/Dockerfile", Mode: 0o644, Size: int64(len(recipe)), Typeflag: tar.TypeReg})
	tw.Write([]byte(recipe))
	tw.WriteHeader(&tar.Header{Name: "context/", Mode: 0o755, Typeflag: tar.TypeDir})
	tw.Close()
	return buf.Bytes()
}

func removeLive(t *testing.T, raw incus.InstanceServer, project, network, acl string) {
	p := raw.UseProject(project)
	w := &ImageBuildWorkers{server: p}
	if names, err := p.GetInstanceNames(""); err == nil {
		for _, n := range names {
			w.Delete(context.Background(), n)
		}
	}
	if fps, err := p.GetImageFingerprints(); err == nil {
		for _, fp := range fps {
			if op, err := p.DeleteImage(fp); err == nil {
				op.Wait()
			}
		}
	}
	if err := raw.DeleteProject(project); err != nil {
		t.Logf("delete project: %v", err)
	}
	def := raw.UseProject("default")
	if err := def.DeleteNetwork(network); err != nil {
		t.Logf("delete network: %v", err)
	}
	if err := def.DeleteNetworkACL(acl); err != nil {
		t.Logf("delete acl: %v", err)
	}
}
