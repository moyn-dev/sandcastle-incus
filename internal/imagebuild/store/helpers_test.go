package store

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"path/filepath"
	"sync"
	"testing"
	"time"
)

type fakeClock struct {
	mu sync.Mutex
	t  time.Time
}

func (c *fakeClock) Now() time.Time {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.t
}

func (c *fakeClock) Advance(d time.Duration) {
	c.mu.Lock()
	c.t = c.t.Add(d)
	c.mu.Unlock()
}

var testLimits = Limits{
	MaxActiveJobsPerScope: 4,
	MaxSpoolBytes:         1000,
	MaxScopeSpoolBytes:    2500,
	LogCapBytes:           100,
	MaxRequeues:           2,
	OwnerLease:            time.Minute,
	SpoolTTL:              time.Hour,
	JobTimeout:            10 * time.Hour,
}

type harness struct {
	t     *testing.T
	s     *Store
	clock *fakeClock
	path  string
}

func newHarness(t *testing.T, limits Limits) *harness {
	t.Helper()
	clock := &fakeClock{t: time.Date(2026, 12, 19, 12, 0, 0, 0, time.UTC)}
	path := filepath.Join(t.TempDir(), "builds.db")
	s, err := Open(context.Background(), path, Options{Limits: limits, Now: clock.Now})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.Close() })
	return &harness{t: t, s: s, clock: clock, path: path}
}

var scopeA = Scope{Install: "sc", Tenant: "acme", LaunchProject: "kitchen-launch", GitHubHost: "github.com", RepositoryID: 42}
var scopeB = Scope{Install: "sc", Tenant: "other", LaunchProject: "kitchen-launch", GitHubHost: "github.com", RepositoryID: 42}

func key(n int) BuildKey {
	sum := sha256.Sum256([]byte(fmt.Sprint("key", n)))
	return BuildKey(hex.EncodeToString(sum[:]))
}

func req(id string, k BuildKey) Request {
	return Request{
		RequestID:  id,
		Key:        k,
		PinnedPlan: []byte(`{"plan":"` + string(k[:8]) + `"}`),
		Input:      SpoolInput{Path: "/spool/" + id, SHA256: "sha256:" + id, Size: 100},
		Resources:  `{"cpu":2}`,
	}
}

func (h *harness) submit(sc Scope, r Request) *SubmitResult {
	h.t.Helper()
	out, err := h.s.Submit(context.Background(), sc, r)
	if err != nil {
		h.t.Fatalf("submit %s: %v", r.RequestID, err)
	}
	return out
}

func (h *harness) claim() (*Job, Fence) {
	h.t.Helper()
	j, f, err := h.s.ClaimNext(context.Background(), "worker-1")
	if err != nil {
		h.t.Fatalf("claim: %v", err)
	}
	return j, f
}

// toVerifying drives a claimed job to verifying with a recorded candidate.
func (h *harness) toVerifying(f Fence, fingerprint string) {
	h.t.Helper()
	ctx := context.Background()
	for _, st := range []State{Exporting, Importing} {
		if err := h.s.Advance(ctx, f, st); err != nil {
			h.t.Fatalf("advance %s: %v", st, err)
		}
	}
	if err := h.s.RecordCandidate(ctx, f, fingerprint); err != nil {
		h.t.Fatal(err)
	}
	if err := h.s.Advance(ctx, f, Verifying); err != nil {
		h.t.Fatal(err)
	}
}

func verified(fingerprint string) Verified {
	return Verified{
		Fingerprint: fingerprint, RecipeSHA256: "r", ContextDigest: "c", ResolvedSources: "[]",
		Architecture: "x86_64", ContractVersion: 1, BuiltFromCommit: "abc123", VerificationReportDigest: "rep",
	}
}

// build runs one submitted job to ready and returns its version.
func (h *harness) build(fingerprint string) *ImageVersion {
	h.t.Helper()
	_, f := h.claim()
	h.toVerifying(f, fingerprint)
	v, err := h.s.Promote(context.Background(), f, verified(fingerprint))
	if err != nil {
		h.t.Fatalf("promote: %v", err)
	}
	return v
}

func (h *harness) lastGoodFingerprint(sc Scope, k BuildKey) string {
	h.t.Helper()
	v, err := h.s.LastGood(context.Background(), sc, k)
	if errors.Is(err, ErrNotFound) {
		return ""
	}
	if err != nil {
		h.t.Fatal(err)
	}
	return v.Fingerprint
}

func (h *harness) job(sc Scope, id string) *Job {
	h.t.Helper()
	j, err := h.s.Job(context.Background(), sc, id)
	if err != nil {
		h.t.Fatal(err)
	}
	return j
}

func (h *harness) sub(sc Scope, id string) *Subscription {
	h.t.Helper()
	s, err := h.s.Subscription(context.Background(), sc, id)
	if err != nil {
		h.t.Fatal(err)
	}
	return s
}

func wantErr(t *testing.T, err, target error) {
	t.Helper()
	if !errors.Is(err, target) {
		t.Fatalf("err = %v, want %v", err, target)
	}
}
