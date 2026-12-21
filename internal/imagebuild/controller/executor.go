package controller

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/worker"
	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// Phase is a step of an attempt, in the Kitchen's words, so its Launch log names the same phases whichever
// path built the image.
type Phase string

const (
	PhaseBuilder Phase = "builder"
	PhaseContext Phase = "context"
	PhaseBuild   Phase = "build"
	PhasePackage Phase = "package"
)

// PhaseDone is the log line an attempt writes when a phase ends: "phase-done <phase> <seconds>". Clients read
// the phases' times from it.
const PhaseDone = "phase-done"

// Failure codes are "<phase>_<reason>": the phase that failed and why.
const (
	reasonFailed   = "failed"
	reasonDeadline = "deadline"
)

// FailureCode is the job error code of a failure in phase.
func FailureCode(phase Phase, reason string) string { return string(phase) + "_" + reason }

// Executor runs queued jobs one at a time in disposable workers. It is the only writer of worker instances, so
// a worker it is not running is left over from a crash and is deleted.
type Executor struct {
	cfg   Config
	store *store.Store
	incus worker.Incus
	owner string
	now   func() time.Time
	logf  func(string, ...any)

	// beat is the heartbeat interval and limit an attempt's bound; tests shorten both.
	beat  time.Duration
	limit time.Duration
	idle  time.Duration

	mu      sync.Mutex
	running map[string]bool // worker names of attempts in progress
}

// NewExecutor runs jobs of st in cfg.Worker's project.
func NewExecutor(cfg Config, st *store.Store, incus worker.Incus, owner string, logf func(string, ...any)) *Executor {
	return &Executor{cfg: cfg, store: st, incus: incus, owner: owner, now: time.Now, logf: logf, running: map[string]bool{},
		beat: 20 * time.Second, limit: cfg.Worker.BuildTimeout(), idle: 3 * time.Second}
}

// Run claims and runs jobs until ctx ends. Each pass first recovers lapsed claims and does pending cleanup.
func (e *Executor) Run(ctx context.Context) error {
	var swept time.Time
	for {
		if time.Since(swept) >= time.Minute || e.idle < time.Second {
			e.Sweep(ctx)
			swept = time.Now()
		}
		job, fence, err := e.store.ClaimNext(ctx, e.owner)
		switch {
		case errors.Is(err, store.ErrNotFound):
			select {
			case <-ctx.Done():
				return nil
			case <-time.After(e.idle):
			}
			continue
		case err != nil:
			if ctx.Err() != nil {
				return nil
			}
			e.logf("image-build: claim: %v", err)
			select {
			case <-ctx.Done():
				return nil
			case <-time.After(10 * time.Second):
			}
			continue
		}
		e.Attempt(ctx, job, fence)
		swept = time.Time{}
	}
}

// Sweep recovers lapsed claims, runs the durable cleanup tasks, deletes workers no attempt runs and image files
// past their time. Nothing in it stops the executor: a failure is a log line and the next sweep tries again.
func (e *Executor) Sweep(ctx context.Context) {
	if rep, err := e.store.Recover(ctx); err != nil {
		e.logf("image-build: recover: %v", err)
	} else if len(rep.Requeued)+len(rep.Failed)+len(rep.Cancelled) > 0 {
		e.logf("image-build: recovered: requeued %v, failed %v, cancelled %v", rep.Requeued, rep.Failed, rep.Cancelled)
	}
	tasks, err := e.store.PendingCleanup(ctx, 50)
	if err != nil {
		e.logf("image-build: cleanup: %v", err)
	}
	for _, t := range tasks {
		if err := e.cleanup(ctx, t); err != nil {
			e.logf("image-build: cleanup %d: %v", t.ID, err)
			continue
		}
		if err := e.store.CompleteCleanup(ctx, t.ID); err != nil {
			e.logf("image-build: cleanup %d: %v", t.ID, err)
		}
	}
	if names, err := e.incus.List(ctx, worker.Prefix); err != nil {
		e.logf("image-build: list workers: %v", err)
	} else {
		for _, name := range names {
			if !e.isRunning(name) {
				e.logf("image-build: deleting %s, left by an attempt that did not finish", name)
				if err := e.incus.Delete(ctx, name); err != nil {
					e.logf("image-build: delete %s: %v", name, err)
				}
			}
		}
	}
	e.expireArtifacts()
}

func (e *Executor) cleanup(ctx context.Context, t store.CleanupTask) error {
	switch t.Kind {
	case store.CleanupSpool:
		if err := os.Remove(t.Target); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		return nil
	case store.CleanupAttempt:
		job, epoch, ok := strings.Cut(t.Ref, "@")
		if !ok {
			return nil
		}
		var n int64
		if _, err := fmt.Sscan(epoch, &n); err != nil {
			return nil
		}
		name := worker.Name(job, n)
		if e.isRunning(name) {
			return fmt.Errorf("%s still runs", name)
		}
		os.RemoveAll(e.partialDir(job))
		return e.incus.Delete(ctx, name)
	}
	return nil
}

// expireArtifacts removes a job's image files ArtifactTTL after they were written, and partial ones of
// attempts that are not running.
func (e *Executor) expireArtifacts() {
	entries, err := os.ReadDir(e.cfg.ArtifactDir())
	if err != nil {
		return
	}
	for _, entry := range entries {
		path := filepath.Join(e.cfg.ArtifactDir(), entry.Name())
		info, err := entry.Info()
		if err != nil {
			continue
		}
		if strings.HasSuffix(entry.Name(), ".partial") {
			if !e.isRunningJob(strings.TrimSuffix(entry.Name(), ".partial")) {
				os.RemoveAll(path)
			}
			continue
		}
		if e.now().Sub(info.ModTime()) > e.cfg.ArtifactTTL() {
			os.RemoveAll(path)
		}
	}
}

func (e *Executor) isRunning(name string) bool {
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.running[name]
}

func (e *Executor) isRunningJob(jobID string) bool {
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.running["job:"+jobID]
}

func (e *Executor) partialDir(jobID string) string {
	return filepath.Join(e.cfg.ArtifactDir(), jobID+".partial")
}

// attempt is the state of one running attempt.
type attempt struct {
	e      *Executor
	job    *store.Job
	fence  store.Fence
	build  api.Build
	worker string
	log    *jobLog
	// cancelled is set when a heartbeat finds the job cancelling.
	cancelled chan struct{}
}

// Attempt runs one claimed job to ready, failed or cancelled. The worker is deleted on every way out, and the
// partial image files with it.
func (e *Executor) Attempt(ctx context.Context, job *store.Job, fence store.Fence) {
	e.AttemptWithin(ctx, job, fence, e.limit)
}

// AttemptWithin is Attempt with its own time limit.
func (e *Executor) AttemptWithin(ctx context.Context, job *store.Job, fence store.Fence, limit time.Duration) {
	a := &attempt{e: e, job: job, fence: fence, worker: worker.Name(job.ID, fence.Epoch), cancelled: make(chan struct{})}
	a.log = &jobLog{store: e.store, fence: fence, logf: e.logf}
	e.mu.Lock()
	e.running[a.worker], e.running["job:"+job.ID] = true, true
	e.mu.Unlock()
	defer func() {
		e.mu.Lock()
		delete(e.running, a.worker)
		delete(e.running, "job:"+job.ID)
		e.mu.Unlock()
	}()

	if until := time.Until(job.Deadline); !job.Deadline.IsZero() && until < limit {
		limit = until
	}
	jctx, cancel := context.WithTimeout(ctx, limit)
	defer cancel()
	go a.heartbeat(jctx, cancel)

	phase, err := a.run(jctx)
	if err == nil {
		return
	}
	// The worker goes first, whatever happened; a crash before this line leaves it to the next sweep.
	cleanCtx, cleanCancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cleanCancel()
	a.removeWorker(cleanCtx)
	os.RemoveAll(e.partialDir(job.ID))

	select {
	case <-a.cancelled:
		a.log.say("-- cancelled; the worker is gone")
		a.log.flush(cleanCtx)
		if ferr := e.store.FinishCancel(cleanCtx, fence); ferr != nil {
			e.logf("image-build: finish cancel %s: %v", job.ID, ferr)
		}
		return
	default:
	}
	code := FailureCode(phase, reasonFailed)
	if errors.Is(jctx.Err(), context.DeadlineExceeded) {
		code = FailureCode(phase, reasonDeadline)
		err = fmt.Errorf("the build did not finish within %s", limit.Round(time.Minute))
	}
	a.log.say("!! " + Redact(err.Error()))
	a.log.flush(cleanCtx)
	if ferr := e.store.Fail(cleanCtx, fence, code); ferr != nil {
		e.logf("image-build: fail %s: %v", job.ID, ferr)
	}
}

// removeWorker deletes the attempt's worker and says so in the job's log.
func (a *attempt) removeWorker(ctx context.Context) {
	if err := a.e.incus.Delete(ctx, a.worker); err != nil {
		a.e.logf("image-build: delete %s: %v", a.worker, err)
		a.log.say("!! the worker " + a.worker + " was not deleted; the next sweep deletes it")
		return
	}
	a.log.say("-- worker " + a.worker + " deleted")
}

// heartbeat renews the claim and notices a cancellation. A lost claim stops the attempt too: another owner may
// hold the job now.
func (a *attempt) heartbeat(ctx context.Context, cancel context.CancelFunc) {
	tick := time.NewTicker(a.e.beat)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-tick.C:
		}
		a.log.flush(ctx)
		state, err := a.e.store.Heartbeat(ctx, a.fence)
		if err != nil && ctx.Err() == nil {
			a.e.logf("image-build: heartbeat %s: %v", a.job.ID, err)
			if errors.Is(err, store.ErrStaleOwner) {
				cancel()
				return
			}
			continue
		}
		if state == store.Cancelling {
			close(a.cancelled)
			cancel()
			return
		}
	}
}

// run is the attempt's phases. It answers the phase an error happened in.
func (a *attempt) run(ctx context.Context) (Phase, error) {
	if err := json.Unmarshal(a.job.PinnedPlan, &a.build); err != nil {
		return PhaseBuilder, fmt.Errorf("the job's build record is unreadable")
	}
	w := a.e.cfg.Worker
	timed := func(p Phase, start time.Time) {
		a.log.say(fmt.Sprintf("%s %s %d", PhaseDone, p, int(time.Since(start).Seconds())))
	}

	start := time.Now()
	a.log.say(fmt.Sprintf("-- worker %s: %s, %d CPUs, %d MiB, %d GiB disk, %d processes, network %s, at most %d minutes",
		a.worker, w.Type, w.CPUs, w.MemoryMiB, w.DiskGiB, w.Processes, w.Network, w.BuildMinutes))
	if err := a.e.incus.Launch(ctx, worker.Spec{
		Name: a.worker, Image: w.Image, Type: w.Type, Network: w.Network, CPUs: w.CPUs, MemoryMiB: w.MemoryMiB, Processes: w.Processes,
		Labels: map[string]string{"job": a.job.ID, "launch-project": a.job.Scope.LaunchProject},
	}); err != nil {
		return PhaseBuilder, fmt.Errorf("the worker could not be started: %w", err)
	}
	if code, err := a.exec(ctx, worker.Ready, nil, a.log, a.log); err != nil || code != 0 {
		return PhaseBuilder, execError("the worker did not come up", code, err)
	}
	timed(PhaseBuilder, start)

	start = time.Now()
	input, err := os.Open(a.job.SpoolPath)
	if err != nil {
		return PhaseContext, fmt.Errorf("the build's input is gone")
	}
	code, err := a.exec(ctx, worker.Unpack, input, a.log, a.log)
	input.Close()
	if err != nil || code != 0 {
		return PhaseContext, execError("the build files could not be sent to the worker", code, err)
	}
	timed(PhaseContext, start)

	start = time.Now()
	code, err = a.exec(ctx, worker.Build(a.build.RecipePath), nil, a.log, a.log)
	if err != nil {
		return PhaseBuild, err
	}
	if code != 0 {
		return PhaseBuild, errors.New(worker.Refusal(code))
	}
	timed(PhaseBuild, start)

	start = time.Now()
	if err := a.e.store.Advance(ctx, a.fence, store.Exporting); err != nil {
		return PhasePackage, err
	}
	packaged, err := a.export(ctx)
	if err != nil {
		return PhasePackage, err
	}
	a.log.say(fmt.Sprintf("-- packaged: rootfs sha256 %s, fingerprint %s", packaged.SHA256, packaged.Fingerprint))
	a.removeWorker(ctx)
	timed(PhasePackage, start)

	if err := a.e.store.Advance(ctx, a.fence, store.Importing); err != nil {
		return PhasePackage, err
	}
	if err := a.e.store.RecordCandidate(ctx, a.fence, packaged.Fingerprint); err != nil {
		return PhasePackage, err
	}
	if err := a.e.store.Advance(ctx, a.fence, store.Verifying); err != nil {
		return PhasePackage, err
	}
	final := filepath.Join(a.e.cfg.ArtifactDir(), a.job.ID)
	os.RemoveAll(final)
	if err := os.Rename(a.e.partialDir(a.job.ID), final); err != nil {
		return PhasePackage, err
	}
	a.log.flush(ctx)
	if _, err := a.e.store.Promote(ctx, a.fence, store.Verified{
		Fingerprint: packaged.Fingerprint, RecipeSHA256: "-", ContextDigest: spoolDigest(a.job), ResolvedSources: "kitchen-base embedded",
		Architecture: packaged.Architecture, ContractVersion: packaged.ContractVersion, BuiltFromCommit: a.build.Commit,
		VerificationReportDigest: "sha256:" + packaged.SHA256,
	}); err != nil {
		os.RemoveAll(final)
		return PhasePackage, err
	}
	return "", nil
}

func spoolDigest(j *store.Job) string {
	if j.SpoolID != "" {
		return j.SpoolID
	}
	return "-"
}

// export streams the export into the packaging, into the job's partial directory.
func (a *attempt) export(ctx context.Context) (machineimage.Packaged, error) {
	arch, err := machineimage.ArchFromDocker(a.e.cfg.Architecture)
	if err != nil {
		return machineimage.Packaged{}, err
	}
	dir := a.e.partialDir(a.job.ID)
	os.RemoveAll(dir)
	if err := os.MkdirAll(a.e.cfg.ArtifactDir(), 0o700); err != nil {
		return machineimage.Packaged{}, err
	}
	reader, writer := io.Pipe()
	type result struct {
		code int
		err  error
	}
	done := make(chan result, 1)
	go func() {
		code, err := a.exec(ctx, worker.Export, nil, writer, a.log)
		if err == nil && code != 0 {
			err = fmt.Errorf("docker export ended with exit %d", code)
		}
		writer.CloseWithError(err)
		done <- result{code, err}
	}()
	packaged, perr := machineimage.Package(reader, dir, arch, "Sandcastle Machine image from a repository Dockerfile", a.e.now().UTC())
	reader.CloseWithError(errors.New("packaging stopped"))
	r := <-done
	switch {
	case r.err != nil:
		return machineimage.Packaged{}, fmt.Errorf("docker export failed: %w", r.err)
	case perr != nil:
		return machineimage.Packaged{}, perr
	}
	return packaged, nil
}

func (a *attempt) exec(ctx context.Context, command []string, stdin io.Reader, stdout, stderr io.Writer) (int, error) {
	if stdin == nil {
		stdin = strings.NewReader("")
	}
	return a.e.incus.Exec(ctx, a.worker, command, stdin, stdout, stderr)
}

func execError(what string, code int, err error) error {
	if err != nil {
		return fmt.Errorf("%s: %w", what, err)
	}
	return fmt.Errorf("%s (exit %d)", what, code)
}

// jobLog is an io.Writer of a command's output into the job's log, line by line, redacted, flushed on every
// heartbeat and at the end. The store caps what it keeps.
type jobLog struct {
	store *store.Store
	fence store.Fence
	logf  func(string, ...any)

	mu      sync.Mutex
	partial []byte
	pending []string

	// flushing serializes flushes: lines a heartbeat flush took are written before the attempt's last flush
	// returns, and so before the job finishes and the claim that may write them ends.
	flushing sync.Mutex
}

func (l *jobLog) Write(p []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.partial = append(l.partial, p...)
	last := strings.LastIndexByte(string(l.partial), '\n')
	if last < 0 {
		if len(l.partial) > 64<<10 {
			l.pending = append(l.pending, Redact(string(l.partial)))
			l.partial = nil
		}
		return len(p), nil
	}
	for _, line := range strings.Split(string(l.partial[:last]), "\n") {
		l.pending = append(l.pending, Redact(strings.TrimRight(line, "\r")))
	}
	l.partial = append([]byte(nil), l.partial[last+1:]...)
	return len(p), nil
}

func (l *jobLog) say(line string) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.pending = append(l.pending, Redact(line))
}

func (l *jobLog) flush(ctx context.Context) {
	l.flushing.Lock()
	defer l.flushing.Unlock()
	l.mu.Lock()
	lines := l.pending
	l.pending = nil
	l.mu.Unlock()
	if len(lines) == 0 {
		return
	}
	if err := l.store.AppendLog(ctx, l.fence, lines); err != nil {
		l.logf("image-build: log %s: %v", l.fence.JobID, err)
	}
}
