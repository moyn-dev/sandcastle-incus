package store

import (
	"context"
	"testing"
	"time"
)

func TestPromotionDeliversAndLaterRequestsHit(t *testing.T) {
	h := newHarness(t, testLimits)
	a := h.submit(scopeA, req("a", key(1)))
	v := h.build("fp-1")
	if v.Generation != 1 || v.BuildID != a.JobID || v.Fingerprint != "fp-1" || v.Scope != scopeA {
		t.Fatalf("version = %+v", v)
	}
	if s := h.sub(scopeA, a.SubscriptionID); s.State != SubDelivered || s.VersionID != v.ID {
		t.Fatalf("subscription = %+v", s)
	}
	hit := h.submit(scopeA, req("b", key(1)))
	if hit.Outcome != OutcomeHit || hit.Version == nil || hit.Version.ID != v.ID || hit.JobID != "" {
		t.Fatalf("second request = %+v", hit)
	}
	if again := h.submit(scopeA, req("b", key(1))); !again.Replayed || again.Version.ID != v.ID {
		t.Fatalf("replayed hit = %+v", again)
	}
	var live int
	h.s.DB().QueryRow(`SELECT COUNT(*) FROM spools WHERE released_at IS NULL`).Scan(&live)
	if live != 0 {
		t.Fatalf("live spools after success = %d", live)
	}
}

func TestPromoteRequiresTheRecordedCandidate(t *testing.T) {
	h := newHarness(t, testLimits)
	h.submit(scopeA, req("a", key(1)))
	_, f := h.claim()
	h.toVerifying(f, "fp-candidate")
	_, err := h.s.Promote(context.Background(), f, verified("fp-other"))
	wantErr(t, err, ErrInvalid)
	if fp := h.lastGoodFingerprint(scopeA, key(1)); fp != "" {
		t.Fatalf("last good = %q", fp)
	}
}

func TestRefreshMakesANewGenerationAndKeepsTheOld(t *testing.T) {
	h := newHarness(t, testLimits)
	h.submit(scopeA, req("a", key(1)))
	v1 := h.build("fp-1")

	r := req("refresh", key(1))
	r.Refresh = true
	refresh := h.submit(scopeA, r)
	if refresh.Outcome != OutcomeQueued {
		t.Fatalf("refresh = %s, want queued", refresh.Outcome)
	}
	follower := h.submit(scopeA, req("during", key(1)))
	if follower.Outcome != OutcomeJoined || follower.JobID != refresh.JobID {
		t.Fatalf("request during refresh = %+v, want to join it", follower)
	}
	r2 := req("refresh-2", key(1))
	r2.Refresh = true
	if out := h.submit(scopeA, r2); out.Outcome != OutcomeJoined || out.JobID != refresh.JobID {
		t.Fatalf("concurrent refresh = %+v", out)
	}
	if fp := h.lastGoodFingerprint(scopeA, key(1)); fp != "fp-1" {
		t.Fatalf("during refresh last good = %q", fp)
	}
	v2 := h.build("fp-2")
	if v2.Generation != 2 || h.lastGoodFingerprint(scopeA, key(1)) != "fp-2" {
		t.Fatalf("after refresh: v2 gen %d, last good %q", v2.Generation, h.lastGoodFingerprint(scopeA, key(1)))
	}
	old, err := loadVersion(h.s.reader(context.Background()), v1.ID)
	if err != nil || *old != *v1 {
		t.Fatalf("generation 1 changed: %+v, %v", old, err)
	}
	if s := h.sub(scopeA, follower.SubscriptionID); s.VersionID != v2.ID {
		t.Fatalf("follower got %s, want %s", s.VersionID, v2.ID)
	}
}

// Every way a refresh can end without success leaves the pointer alone.
func TestLastGoodOnlyMovesOnVerifiedPromotion(t *testing.T) {
	ctx := context.Background()
	refresh := func(h *harness, id string) (*SubmitResult, Fence) {
		r := req(id, key(1))
		r.Refresh = true
		out := h.submit(scopeA, r)
		_, f := h.claim()
		h.toVerifying(f, "fp-new-"+id)
		return out, f
	}
	cases := map[string]func(*harness){
		"failed": func(h *harness) {
			_, f := refresh(h, "x")
			if err := h.s.Fail(ctx, f, "boot"); err != nil {
				t.Fatal(err)
			}
		},
		"cancelled before promotion": func(h *harness) {
			out, f := refresh(h, "x")
			if _, err := h.s.CancelJob(ctx, scopeA, out.JobID); err != nil {
				t.Fatal(err)
			}
			_, err := h.s.Promote(ctx, f, verified("fp-new-x"))
			wantErr(t, err, ErrIllegalTransition)
			if err := h.s.FinishCancel(ctx, f); err != nil {
				t.Fatal(err)
			}
		},
		"stale owner promotes late": func(h *harness) {
			_, f := refresh(h, "x")
			h.clock.Advance(testLimits.OwnerLease + time.Second)
			if rep, err := h.s.Recover(ctx); err != nil || len(rep.Requeued) != 1 {
				t.Fatalf("recover = %+v, %v", rep, err)
			}
			_, err := h.s.Promote(ctx, f, verified("fp-new-x"))
			wantErr(t, err, ErrStaleOwner)
			_, f2 := h.claim()
			if f2.Epoch <= f.Epoch {
				t.Fatalf("new epoch %d not after %d", f2.Epoch, f.Epoch)
			}
			_, err = h.s.Promote(ctx, f, verified("fp-new-x"))
			wantErr(t, err, ErrStaleOwner)
		},
		"lapsed lease not yet recovered": func(h *harness) {
			_, f := refresh(h, "x")
			h.clock.Advance(testLimits.OwnerLease + time.Second)
			_, err := h.s.Promote(ctx, f, verified("fp-new-x"))
			wantErr(t, err, ErrStaleOwner)
		},
	}
	for name, run := range cases {
		t.Run(name, func(t *testing.T) {
			h := newHarness(t, testLimits)
			h.submit(scopeA, req("a", key(1)))
			v1 := h.build("fp-1")
			run(h)
			if fp := h.lastGoodFingerprint(scopeA, key(1)); fp != "fp-1" {
				t.Fatalf("last good = %q, want fp-1", fp)
			}
			if out := h.submit(scopeA, req("after", key(1))); out.Outcome == OutcomeHit && out.Version.ID != v1.ID {
				t.Fatalf("hit on %s, want %s", out.Version.ID, v1.ID)
			}
		})
	}
}

func TestPromotionWinsOverALaterCancel(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	a := h.submit(scopeA, req("a", key(1)))
	v := h.build("fp-1")
	s, err := h.s.CancelSubscription(ctx, scopeA, a.SubscriptionID)
	if err != nil || s.State != SubDelivered || s.VersionID != v.ID {
		t.Fatalf("late cancel = %+v, %v", s, err)
	}
	if st, err := h.s.CancelJob(ctx, scopeA, a.JobID); err != nil || st != Ready {
		t.Fatalf("late job cancel = %s, %v", st, err)
	}
}

func TestPromotionRacingCancellationHasOneWinner(t *testing.T) {
	ctx := context.Background()
	for i := 0; i < 20; i++ {
		h := newHarness(t, testLimits)
		a := h.submit(scopeA, req("a", key(1)))
		_, f := h.claim()
		h.toVerifying(f, "fp")
		done := make(chan error, 2)
		go func() { _, err := h.s.Promote(ctx, f, verified("fp")); done <- err }()
		go func() { _, err := h.s.CancelSubscription(ctx, scopeA, a.SubscriptionID); done <- err }()
		<-done
		<-done
		j := h.job(scopeA, a.JobID)
		fp := h.lastGoodFingerprint(scopeA, key(1))
		sub := h.sub(scopeA, a.SubscriptionID)
		switch j.State {
		case Ready:
			if fp != "fp" || sub.State != SubDelivered {
				t.Fatalf("ready but pointer %q sub %s", fp, sub.State)
			}
		case Cancelling:
			if fp != "" || sub.State != SubCancelled {
				t.Fatalf("cancelling but pointer %q sub %s", fp, sub.State)
			}
		default:
			t.Fatalf("job state %s", j.State)
		}
		var terminals int
		h.s.DB().QueryRow(`SELECT COUNT(*) FROM job_events WHERE job_id = ? AND to_state IN ('ready','cancelling','failed','cancelled')`, a.JobID).Scan(&terminals)
		if terminals != 1 {
			t.Fatalf("%d decisions, want 1", terminals)
		}
	}
}

func TestInvalidatedVersionIsRebuiltNotSubstituted(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	h.submit(scopeA, req("a", key(1)))
	v1 := h.build("fp-1")
	if err := h.s.InvalidateVersion(ctx, scopeB, v1.ID); err != ErrNotFound {
		t.Fatalf("other scope invalidates: %v", err)
	}
	if err := h.s.InvalidateVersion(ctx, scopeA, v1.ID); err != nil {
		t.Fatal(err)
	}
	out := h.submit(scopeA, req("b", key(1)))
	if out.Outcome != OutcomeQueued {
		t.Fatalf("after invalidation = %s, want queued", out.Outcome)
	}
	if v2 := h.build("fp-2"); v2.Generation != 2 {
		t.Fatalf("rebuild generation %d", v2.Generation)
	}
}

func TestRecordsAreImmutableInTheDatabase(t *testing.T) {
	h := newHarness(t, testLimits)
	a := h.submit(scopeA, req("a", key(1)))
	v := h.build("fp-1")
	db := h.s.DB()
	for name, stmt := range map[string]string{
		"version":          `UPDATE versions SET fingerprint = 'evil' WHERE id = '` + v.ID + `'`,
		"terminal job":     `UPDATE jobs SET candidate = 'evil' WHERE id = '` + a.JobID + `'`,
		"request result":   `UPDATE requests SET job_id = NULL`,
		"resolved sub":     `UPDATE subscriptions SET state = 'active', version_id = NULL WHERE id = '` + a.SubscriptionID + `'`,
		"pointer backward": `UPDATE last_good SET generation = 0`,
	} {
		if _, err := db.Exec(stmt); err == nil {
			t.Errorf("%s: database accepted %s", name, stmt)
		}
	}
}
