package store

import (
	"context"
	"errors"
	"testing"
)

func TestReplayedAnswersAKnownRequestWithoutItsKey(t *testing.T) {
	h := newHarness(t, testLimits)
	ctx := context.Background()
	if got, err := h.s.Replayed(ctx, scopeA, "r1", false); err != nil || got != nil {
		t.Fatalf("Replayed of an unknown ID in an unknown scope = %+v, %v; want nil, nil", got, err)
	}
	first := h.submit(scopeA, req("r1", key(1)))
	got, err := h.s.Replayed(ctx, scopeA, "r1", false)
	if err != nil || got == nil || got.JobID != first.JobID || got.SubscriptionID != first.SubscriptionID || !got.Replayed {
		t.Fatalf("Replayed = %+v, %v; want job %s subscription %s replayed", got, err, first.JobID, first.SubscriptionID)
	}
	if got, err := h.s.Replayed(ctx, scopeB, "r1", false); err != nil || got != nil {
		t.Fatalf("Replayed in another scope = %+v, %v; want nil, nil", got, err)
	}
	if _, err := h.s.Replayed(ctx, scopeA, "r1", true); !errors.Is(err, ErrRequestConflict) {
		t.Fatalf("Replayed of a submit ID as a refresh = %v, want ErrRequestConflict", err)
	}
	if got, err := h.s.Replayed(ctx, scopeA, "r2", false); err != nil || got != nil {
		t.Fatalf("Replayed of a new ID = %+v, %v", got, err)
	}
}
