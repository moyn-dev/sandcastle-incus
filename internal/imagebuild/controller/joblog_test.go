package controller

import (
	"context"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
)

// The heartbeat flushes the job's log while the attempt runs. The attempt's last flush, the one right before
// the job is promoted or failed, must not return while lines a heartbeat flush took are still unwritten:
// once the job is finished the owner is gone and those lines can no longer be written.
func TestAFlushReturnsOnlyOnceEveryLineTakenBeforeItIsWritten(t *testing.T) {
	ctx := context.Background()
	st, err := store.Open(ctx, filepath.Join(t.TempDir(), "builds.db"), store.Options{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { st.Close() })
	scope := store.Scope{Install: "sc", Tenant: "acme", LaunchProject: "kitchen", GitHubHost: "github.com", RepositoryID: 42}
	if _, err := st.Submit(ctx, scope, store.Request{RequestID: "r1", Key: store.BuildKey(strings.Repeat("ab", 32)),
		PinnedPlan: []byte(`{}`), Input: store.SpoolInput{Path: "/spool/r1", SHA256: "sha256:r1", Size: 1}}); err != nil {
		t.Fatal(err)
	}
	job, fence, err := st.ClaimNext(ctx, "test-owner")
	if err != nil {
		t.Fatal(err)
	}
	l := &jobLog{store: st, fence: fence, logf: t.Logf}

	// Hold the database's write lock, so the heartbeat's flush takes its lines and then waits to write them.
	lock, err := st.DB().BeginTx(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	l.say("phase-done package 0")
	heartbeat := make(chan struct{})
	go func() { defer close(heartbeat); l.flush(ctx) }()
	for taken := false; !taken; {
		l.mu.Lock()
		taken = len(l.pending) == 0
		l.mu.Unlock()
		time.Sleep(time.Millisecond)
	}

	last := make(chan struct{})
	go func() { defer close(last); l.flush(ctx) }()
	time.AfterFunc(100*time.Millisecond, func() { lock.Rollback() })
	<-last
	lines, err := st.Logs(ctx, scope, job.ID, 0, 10)
	if err != nil {
		t.Fatal(err)
	}
	if len(lines) != 1 || lines[0].Line != "phase-done package 0" {
		t.Fatalf("the last flush returned with the log at %+v", lines)
	}
	<-heartbeat
}
