package store

import (
	"context"
	"testing"
	"time"
)

func TestRecoverRequeuesLapsedOwnersAndFencesThem(t *testing.T) {
	h := newHarness(t, testLimits) // MaxRequeues 2
	ctx := context.Background()
	a := h.submit(scopeA, req("a", key(1)))

	var fences []Fence
	for i := 0; i < 2; i++ {
		_, f := h.claim()
		fences = append(fences, f)
		if err := h.s.Advance(ctx, f, Exporting); err != nil {
			t.Fatal(err)
		}
		h.clock.Advance(testLimits.OwnerLease + time.Second)
		rep, err := h.s.Recover(ctx)
		if err != nil || len(rep.Requeued) != 1 || rep.Requeued[0] != a.JobID {
			t.Fatalf("recover %d = %+v, %v", i, rep, err)
		}
	}
	for _, f := range fences {
		wantErr(t, h.s.Advance(ctx, f, Importing), ErrStaleOwner)
		_, err := h.s.Heartbeat(ctx, f)
		wantErr(t, err, ErrStaleOwner)
		wantErr(t, h.s.AppendLog(ctx, f, []string{"late"}), ErrStaleOwner)
	}
	if s := h.sub(scopeA, a.SubscriptionID); s.State != SubActive {
		t.Fatalf("subscriber after requeue = %s, want still active", s.State)
	}

	// The third lapse exhausts the bound.
	h.claim()
	h.clock.Advance(testLimits.OwnerLease + time.Second)
	rep, err := h.s.Recover(ctx)
	if err != nil || len(rep.Failed) != 1 {
		t.Fatalf("recover = %+v, %v", rep, err)
	}
	j := h.job(scopeA, a.JobID)
	if j.State != Failed || j.ErrorCode != "recovery_exhausted" || j.ErrorPhase != Building || j.Requeues != 2 {
		t.Fatalf("job = %s %s %s requeues %d", j.State, j.ErrorCode, j.ErrorPhase, j.Requeues)
	}
	if s := h.sub(scopeA, a.SubscriptionID); s.State != SubFailed {
		t.Fatalf("subscriber = %s, want failed", s.State)
	}

	tasks, err := h.s.PendingCleanup(ctx, 100)
	if err != nil {
		t.Fatal(err)
	}
	attempts := map[string]bool{}
	for _, task := range tasks {
		if task.Kind == CleanupAttempt {
			attempts[task.Ref] = true
		}
	}
	for _, want := range []string{a.JobID + "@1", a.JobID + "@2", a.JobID + "@3"} {
		if !attempts[want] {
			t.Errorf("no cleanup for attempt %s (have %v)", want, attempts)
		}
	}
}

func TestRecoverFailsPastDeadlineWithPhase(t *testing.T) {
	limits := testLimits
	limits.JobTimeout = time.Hour
	limits.OwnerLease = 2 * time.Hour
	h := newHarness(t, limits)
	ctx := context.Background()
	a := h.submit(scopeA, req("a", key(1)))
	b := h.submit(scopeA, req("b", key(2)))
	_, f := h.claim() // a, still heartbeating
	if err := h.s.Advance(ctx, f, Exporting); err != nil {
		t.Fatal(err)
	}
	h.clock.Advance(time.Hour + time.Second)
	rep, err := h.s.Recover(ctx)
	if err != nil || len(rep.Failed) != 2 {
		t.Fatalf("recover = %+v, %v", rep, err)
	}
	if j := h.job(scopeA, a.JobID); j.ErrorCode != "deadline" || j.ErrorPhase != Exporting {
		t.Fatalf("a = %s in %s", j.ErrorCode, j.ErrorPhase)
	}
	if j := h.job(scopeA, b.JobID); j.ErrorCode != "deadline" || j.ErrorPhase != Queued {
		t.Fatalf("b = %s in %s", j.ErrorCode, j.ErrorPhase)
	}
	wantErr(t, h.s.Advance(ctx, f, Importing), ErrStaleOwner)
}

func TestRecoverFinishesAnAbandonedCancellation(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	a := h.submit(scopeA, req("a", key(1)))
	h.claim()
	if _, err := h.s.CancelJob(ctx, scopeA, a.JobID); err != nil {
		t.Fatal(err)
	}
	h.clock.Advance(testLimits.OwnerLease + time.Second)
	rep, err := h.s.Recover(ctx)
	if err != nil || len(rep.Cancelled) != 1 {
		t.Fatalf("recover = %+v, %v", rep, err)
	}
	if j := h.job(scopeA, a.JobID); j.State != Cancelled {
		t.Fatalf("job = %s", j.State)
	}
}

func TestCleanupIsDurableAndIdempotent(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	h.submit(scopeA, req("a", key(1)))
	h.build("fp-1") // releases the input, queues the attempt's cleanup

	tasks, err := h.s.PendingCleanup(ctx, 10)
	if err != nil || len(tasks) != 2 {
		t.Fatalf("tasks = %+v, %v", tasks, err)
	}
	var spool *CleanupTask
	for i := range tasks {
		if tasks[i].Kind == CleanupSpool {
			spool = &tasks[i]
		}
	}
	if spool == nil || spool.Target != "/spool/a" {
		t.Fatalf("spool task = %+v", spool)
	}

	// Pending work survives a restart.
	h.s.Close()
	s2, err := Open(ctx, h.path, Options{Limits: testLimits, Now: h.clock.Now})
	if err != nil {
		t.Fatal(err)
	}
	defer s2.Close()
	again, _ := s2.PendingCleanup(ctx, 10)
	if len(again) != 2 {
		t.Fatalf("after reopen %d tasks", len(again))
	}
	for i := 0; i < 2; i++ {
		if err := s2.CompleteCleanup(ctx, spool.ID); err != nil {
			t.Fatal(err)
		}
	}
	if left, _ := s2.PendingCleanup(ctx, 10); len(left) != 1 || left[0].Kind != CleanupAttempt {
		t.Fatalf("left = %+v", left)
	}
}

func TestReopenKeepsSchemaAndRefusesNewer(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	h.submit(scopeA, req("a", key(1)))
	h.s.Close()
	s2, err := Open(ctx, h.path, Options{Limits: testLimits, Now: h.clock.Now})
	if err != nil {
		t.Fatal(err)
	}
	if out, err := s2.Submit(ctx, scopeA, req("a", key(1))); err != nil || !out.Replayed {
		t.Fatalf("replay after reopen = %+v, %v", out, err)
	}
	if _, err := s2.DB().Exec(`PRAGMA user_version = 99`); err != nil {
		t.Fatal(err)
	}
	s2.Close()
	if _, err := Open(ctx, h.path, Options{}); err == nil {
		t.Fatal("opened a newer schema")
	}
}
