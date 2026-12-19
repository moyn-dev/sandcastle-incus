package store

import (
	"context"
	"fmt"
	"strings"
	"sync"
	"testing"
	"time"
)

// The lifecycle from the issue #472 contract, written out independently of
// the table in state.go: forward phases, failure or cancellation from any
// active phase, recovery back to queued from an owned phase, and a queued
// job with no worker cancels outright.
var wantEdges = map[string]bool{
	"queued>building": true, "building>exporting": true, "exporting>importing": true,
	"importing>verifying": true, "verifying>ready": true,
	"queued>failed": true, "building>failed": true, "exporting>failed": true, "importing>failed": true, "verifying>failed": true,
	"queued>cancelling": true, "building>cancelling": true, "exporting>cancelling": true, "importing>cancelling": true,
	"verifying>cancelling": true, "cancelling>cancelled": true, "queued>cancelled": true,
	"building>queued": true, "exporting>queued": true, "importing>queued": true, "verifying>queued": true,
}

// pathTo reaches each state from queued through legal moves.
var pathTo = map[State][]State{
	Queued:     nil,
	Building:   {Building},
	Exporting:  {Building, Exporting},
	Importing:  {Building, Exporting, Importing},
	Verifying:  {Building, Exporting, Importing, Verifying},
	Ready:      {Building, Exporting, Importing, Verifying, Ready},
	Failed:     {Failed},
	Cancelling: {Cancelling},
	Cancelled:  {Cancelling, Cancelled},
}

func TestEveryTransitionInGoAndInTheDatabase(t *testing.T) {
	h := newHarness(t, Limits{MaxActiveJobsPerScope: 100, MaxSpoolBytes: 1000, MaxScopeSpoolBytes: 1 << 20, LogCapBytes: 100, MaxRequeues: 1, OwnerLease: time.Minute, SpoolTTL: time.Hour, JobTimeout: time.Hour})
	db := h.s.DB()
	n := 0
	for _, from := range AllStates {
		for _, to := range AllStates {
			if from == to {
				continue
			}
			want := wantEdges[string(from)+">"+string(to)]
			if got := CanTransition(from, to); got != want {
				t.Errorf("CanTransition(%s, %s) = %v, want %v", from, to, got, want)
			}
			n++
			out := h.submit(scopeA, req(fmt.Sprint("r", n), key(n)))
			for _, st := range pathTo[from] {
				if _, err := db.Exec(`UPDATE jobs SET state = ? WHERE id = ?`, st, out.JobID); err != nil {
					t.Fatalf("setup %s via %s: %v", from, st, err)
				}
			}
			_, err := db.Exec(`UPDATE jobs SET state = ? WHERE id = ?`, to, out.JobID)
			if want && err != nil {
				t.Errorf("database refused legal %s -> %s: %v", from, to, err)
			}
			if !want && err == nil {
				t.Errorf("database allowed illegal %s -> %s", from, to)
			}
		}
	}
	if _, err := db.Exec(`INSERT INTO jobs(id, scope_id, build_key, generation, refresh, attempt, pinned_plan, spool_id, resources, state, deadline, created_at, updated_at)
		SELECT 'x', scope_id, build_key, 999, 0, 1, pinned_plan, spool_id, resources, 'ready', deadline, created_at, updated_at FROM jobs LIMIT 1`); err == nil {
		t.Error("database accepted a job born ready")
	}
}

func TestAdvanceOnlyEntersBuildPhases(t *testing.T) {
	h := newHarness(t, testLimits)
	h.submit(scopeA, req("r1", key(1)))
	_, f := h.claim()
	for _, to := range []State{Ready, Failed, Cancelled, Cancelling, Queued, Building} {
		wantErr(t, h.s.Advance(context.Background(), f, to), ErrIllegalTransition)
	}
	wantErr(t, h.s.Advance(context.Background(), f, Importing), ErrIllegalTransition) // skips exporting
}

func TestConcurrentMissMakesOneAttempt(t *testing.T) {
	h := newHarness(t, testLimits)
	const n = 32
	results := make([]*SubmitResult, n)
	errs := make([]error, n)
	var wg sync.WaitGroup
	for i := 0; i < n; i++ {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			results[i], errs[i] = h.s.Submit(context.Background(), scopeA, req(fmt.Sprint("req-", i), key(1)))
		}(i)
	}
	wg.Wait()
	queued := 0
	for i := 0; i < n; i++ {
		if errs[i] != nil {
			t.Fatalf("submit %d: %v", i, errs[i])
		}
		if results[i].JobID != results[0].JobID {
			t.Fatalf("submit %d got job %s, want %s", i, results[i].JobID, results[0].JobID)
		}
		if results[i].Outcome == OutcomeQueued {
			queued++
		} else if results[i].Outcome != OutcomeJoined {
			t.Fatalf("submit %d outcome %s", i, results[i].Outcome)
		}
	}
	if queued != 1 {
		t.Fatalf("queued = %d, want exactly 1", queued)
	}
	var jobs, spools, subs int
	h.s.DB().QueryRow(`SELECT COUNT(*) FROM jobs`).Scan(&jobs)
	h.s.DB().QueryRow(`SELECT COUNT(*) FROM spools WHERE released_at IS NULL`).Scan(&spools)
	h.s.DB().QueryRow(`SELECT COUNT(*) FROM subscriptions WHERE state = 'active'`).Scan(&subs)
	if jobs != 1 || spools != 1 || subs != n {
		t.Fatalf("jobs=%d spools=%d active subs=%d, want 1, 1, %d", jobs, spools, subs, n)
	}
	v := h.build("fp-1")
	for i := 0; i < n; i++ {
		s := h.sub(scopeA, results[i].SubscriptionID)
		if s.State != SubDelivered || s.VersionID != v.ID {
			t.Fatalf("subscriber %d = %+v, want delivered %s", i, s, v.ID)
		}
	}
}

func TestRequestReplayAndLostReplies(t *testing.T) {
	h := newHarness(t, testLimits)
	first := h.submit(scopeA, req("r1", key(1)))
	h.submit(scopeA, req("r2", key(1)))
	_, f := h.claim()

	// The reply to r1 was lost; the client resends after the job moved on.
	again := h.submit(scopeA, req("r1", key(1)))
	if !again.Replayed || again.JobID != first.JobID || again.SubscriptionID != first.SubscriptionID || again.Outcome != OutcomeQueued {
		t.Fatalf("replay = %+v, want the first answer %+v", again, first)
	}
	var subs int
	h.s.DB().QueryRow(`SELECT COUNT(*) FROM subscriptions`).Scan(&subs)
	if subs != 2 {
		t.Fatalf("subscriptions = %d, want 2 (replay must not subscribe again)", subs)
	}

	_, err := h.s.Submit(context.Background(), scopeA, req("r1", key(2)))
	wantErr(t, err, ErrRequestConflict)
	r := req("r1", key(1))
	r.Refresh = true
	_, err = h.s.Submit(context.Background(), scopeA, r)
	wantErr(t, err, ErrRequestConflict)

	// A request whose job failed keeps answering with that job, never with
	// an older or newer version.
	h.toVerifying(f, "fp")
	if err := h.s.Fail(context.Background(), f, "verify_ssh"); err != nil {
		t.Fatal(err)
	}
	again = h.submit(scopeA, req("r1", key(1)))
	if again.JobID != first.JobID || again.Version != nil {
		t.Fatalf("replay after failure = %+v", again)
	}
	if s := h.sub(scopeA, first.SubscriptionID); s.State != SubFailed {
		t.Fatalf("subscription = %s, want failed", s.State)
	}
	if j := h.job(scopeA, first.JobID); j.ErrorCode != "verify_ssh" || j.ErrorPhase != Verifying {
		t.Fatalf("job error = %q in %q", j.ErrorCode, j.ErrorPhase)
	}
}

func TestRefusedRequestIsNotRecorded(t *testing.T) {
	limits := testLimits
	limits.MaxActiveJobsPerScope = 1
	h := newHarness(t, limits)
	h.submit(scopeA, req("r1", key(1)))
	_, err := h.s.Submit(context.Background(), scopeA, req("r2", key(2)))
	wantErr(t, err, ErrQuota)
	h.build("fp-1")
	if out := h.submit(scopeA, req("r2", key(2))); out.Outcome != OutcomeQueued {
		t.Fatalf("resubmitted r2 = %s, want queued", out.Outcome)
	}
}

func TestQuotasChargeOnlyNewJobs(t *testing.T) {
	limits := testLimits
	limits.MaxActiveJobsPerScope = 2
	h := newHarness(t, limits)
	h.submit(scopeA, req("a", key(1)))
	h.submit(scopeA, req("b", key(2)))

	_, err := h.s.Submit(context.Background(), scopeA, req("c", key(3)))
	var qe *QuotaError
	wantErr(t, err, ErrQuota)
	if !asQuota(err, &qe) || qe.Limit != "active jobs per scope" {
		t.Fatalf("quota error = %v", err)
	}
	if out := h.submit(scopeA, req("join", key(1))); out.Outcome != OutcomeJoined {
		t.Fatalf("join at quota = %s, want joined", out.Outcome)
	}
	if out := h.submit(scopeB, req("other-scope", key(3))); out.Outcome != OutcomeQueued {
		t.Fatalf("other scope = %s, want queued", out.Outcome)
	}

	big := req("big", key(4))
	big.Input.Size = 1001
	_, err = h.s.Submit(context.Background(), scopeB, big)
	if !asQuota(err, &qe) || qe.Limit != "spool bytes" {
		t.Fatalf("big spool = %v", err)
	}
	fill := req("fill", key(5))
	fill.Input.Size = 1000
	h.submit(scopeB, fill) // scope B now holds 1100 of 2500 live spool bytes
	over := req("over", key(6))
	over.Input.Size = 1000
	h.s.limits.MaxActiveJobsPerScope = 10
	h.submit(scopeB, over) // 2100
	over2 := req("over2", key(7))
	over2.Input.Size = 500
	_, err = h.s.Submit(context.Background(), scopeB, over2)
	if !asQuota(err, &qe) || qe.Limit != "spool bytes per scope" {
		t.Fatalf("scope spool bytes = %v", err)
	}
}

func asQuota(err error, target **QuotaError) bool {
	qe, ok := err.(*QuotaError)
	if ok {
		*target = qe
	}
	return ok
}

func TestJoinerCancellation(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	a := h.submit(scopeA, req("a", key(1)))
	b := h.submit(scopeA, req("b", key(1)))
	_, f := h.claim()

	if s, err := h.s.CancelSubscription(ctx, scopeA, a.SubscriptionID); err != nil || s.State != SubCancelled {
		t.Fatalf("cancel a = %+v, %v", s, err)
	}
	if st, err := h.s.Heartbeat(ctx, f); err != nil || st != Building {
		t.Fatalf("after one of two leaves: %s, %v; want building", st, err)
	}
	if _, err := h.s.CancelSubscription(ctx, scopeA, b.SubscriptionID); err != nil {
		t.Fatal(err)
	}
	if st, err := h.s.Heartbeat(ctx, f); err != nil || st != Cancelling {
		t.Fatalf("after the last leaves: %s, %v; want cancelling", st, err)
	}
	wantErr(t, h.s.Advance(ctx, f, Exporting), ErrIllegalTransition)
	wantErr(t, h.s.Fail(ctx, f, "boom"), ErrIllegalTransition)
	_, err := h.s.Submit(ctx, scopeA, req("during-cancel", key(1)))
	wantErr(t, err, ErrKeyCancelling)
	if err := h.s.FinishCancel(ctx, f); err != nil {
		t.Fatal(err)
	}
	if out := h.submit(scopeA, req("during-cancel", key(1))); out.Outcome != OutcomeQueued || out.Replayed {
		t.Fatalf("resubmit after cancel = %+v", out)
	}
	if j := h.job(scopeA, a.JobID); j.State != Cancelled {
		t.Fatalf("job = %s", j.State)
	}
}

func TestCancelQueuedJobEndsAtOnce(t *testing.T) {
	h := newHarness(t, testLimits)
	a := h.submit(scopeA, req("a", key(1)))
	st, err := h.s.CancelJob(context.Background(), scopeA, a.JobID)
	if err != nil || st != Cancelled {
		t.Fatalf("cancel queued = %s, %v", st, err)
	}
	if _, _, err := h.s.ClaimNext(context.Background(), "w"); err != ErrNotFound {
		t.Fatalf("claim after cancel = %v", err)
	}
	_, err = h.s.CancelJob(context.Background(), scopeB, a.JobID)
	wantErr(t, err, ErrNotFound)
}

func TestLogsStayWithinCap(t *testing.T) {
	h := newHarness(t, testLimits) // cap 100 bytes
	ctx := context.Background()
	out := h.submit(scopeA, req("a", key(1)))
	_, f := h.claim()
	for i := 0; i < 50; i++ {
		if err := h.s.AppendLog(ctx, f, []string{fmt.Sprintf("line %03d", i)}); err != nil {
			t.Fatal(err)
		}
	}
	if err := h.s.AppendLog(ctx, f, []string{strings.Repeat("é", 200)}); err != nil {
		t.Fatal(err)
	}
	var retained int64
	h.s.DB().QueryRow(`SELECT COALESCE(SUM(length(CAST(line AS BLOB))), 0) FROM job_logs WHERE job_id = ?`, out.JobID).Scan(&retained)
	if retained > 100 {
		t.Fatalf("retained %d log bytes, cap 100", retained)
	}
	lines, err := h.s.Logs(ctx, scopeA, out.JobID, 0, 100)
	if err != nil {
		t.Fatal(err)
	}
	last := lines[len(lines)-1]
	if last.Seq != 51 || len(last.Line) > 100 || !strings.HasPrefix(last.Line, "éé") || last.Phase != Building {
		t.Fatalf("last line = seq %d len %d phase %s", last.Seq, len(last.Line), last.Phase)
	}
	if _, err := h.s.Logs(ctx, scopeB, out.JobID, 0, 10); err != ErrNotFound {
		t.Fatalf("other scope logs = %v", err)
	}
}

func TestRetryReusesPinnedInput(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	first := h.submit(scopeA, req("a", key(1)))
	_, f := h.claim()
	if err := h.s.Fail(ctx, f, "solve"); err != nil {
		t.Fatal(err)
	}
	prev := h.job(scopeA, first.JobID)

	retry, err := h.s.Retry(ctx, scopeA, "retry-1", first.JobID)
	if err != nil {
		t.Fatal(err)
	}
	j := h.job(scopeA, retry.JobID)
	if j.RetryOf != prev.ID || j.Attempt != 2 || j.Generation != prev.Generation+1 || string(j.PinnedPlan) != string(prev.PinnedPlan) || j.SpoolID != prev.SpoolID {
		t.Fatalf("retry job = %+v", j)
	}
	if again, err := h.s.Retry(ctx, scopeA, "retry-1", first.JobID); err != nil || !again.Replayed || again.JobID != retry.JobID {
		t.Fatalf("retry replay = %+v, %v", again, err)
	}
	if again, err := h.s.Retry(ctx, scopeA, "retry-2", first.JobID); err != nil || again.Outcome != OutcomeJoined || again.JobID != retry.JobID {
		t.Fatalf("second retry while active = %+v, %v", again, err)
	}
	_, err = h.s.Retry(ctx, scopeA, "retry-x", retry.JobID)
	wantErr(t, err, ErrNotRetryable)
	_, err = h.s.Retry(ctx, scopeB, "retry-y", first.JobID)
	wantErr(t, err, ErrNotFound)

	h.build("fp-1")
	_, err = h.s.Retry(ctx, scopeA, "retry-ready", retry.JobID)
	wantErr(t, err, ErrNotRetryable)
}

func TestRetryNeedsAFreshSnapshotAfterExpiry(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	first := h.submit(scopeA, req("a", key(1)))
	if _, err := h.s.CancelJob(ctx, scopeA, first.JobID); err != nil {
		t.Fatal(err)
	}
	h.clock.Advance(testLimits.SpoolTTL + time.Second)
	rep, err := h.s.Recover(ctx)
	if err != nil || rep.Released != 1 {
		t.Fatalf("recover = %+v, %v", rep, err)
	}
	_, err = h.s.Retry(ctx, scopeA, "r", first.JobID)
	wantErr(t, err, ErrInputExpired)

	// A newer submission replaces the retained input of an older failure.
	second := h.submit(scopeA, req("b", key(2)))
	if _, err := h.s.CancelJob(ctx, scopeA, second.JobID); err != nil {
		t.Fatal(err)
	}
	third := h.submit(scopeA, req("c", key(2)))
	if _, err := h.s.CancelJob(ctx, scopeA, third.JobID); err != nil {
		t.Fatal(err)
	}
	_, err = h.s.Retry(ctx, scopeA, "r2", second.JobID)
	wantErr(t, err, ErrInputExpired)
}

func TestCrossScopeNeverShares(t *testing.T) {
	h := newHarness(t, testLimits)
	a := h.submit(scopeA, req("same-id", key(1)))
	h.build("fp-a")
	if out := h.submit(scopeA, req("again", key(1))); out.Outcome != OutcomeHit {
		t.Fatalf("scope A = %s, want hit", out.Outcome)
	}
	b := h.submit(scopeB, req("same-id", key(1)))
	if b.Outcome != OutcomeQueued || b.Replayed || b.JobID == a.JobID {
		t.Fatalf("scope B = %+v, want its own queued job", b)
	}
	if _, err := h.s.Job(context.Background(), scopeB, a.JobID); err != ErrNotFound {
		t.Fatalf("scope B reads scope A job: %v", err)
	}
	if _, err := h.s.Subscription(context.Background(), scopeB, a.SubscriptionID); err != ErrNotFound {
		t.Fatalf("scope B reads scope A subscription: %v", err)
	}
	if fp := h.lastGoodFingerprint(scopeB, key(1)); fp != "" {
		t.Fatalf("scope B last good = %q", fp)
	}
}
