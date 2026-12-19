package recipe

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"sync"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

var (
	amd64 = kitchenbase.Platform{OS: "linux", Architecture: "amd64"}
	arm64 = kitchenbase.Platform{OS: "linux", Architecture: "arm64", Variant: "v8"}
)

func fakeDigest(s string) string {
	h := sha256.Sum256([]byte(s))
	return "sha256:" + hex.EncodeToString(h[:])
}

// fakeResolver answers from a table keyed by reference and platform, and counts each question.
type fakeResolver struct {
	mu      sync.Mutex
	images  map[string]Resolved // "<ref> <platform>"
	queries map[string]int
}

func newFakeResolver() *fakeResolver {
	return &fakeResolver{images: map[string]Resolved{}, queries: map[string]int{}}
}

// add makes ref resolve to the image named by marker on each platform it is given.
func (f *fakeResolver) add(ref, marker string, ps ...kitchenbase.Platform) {
	for _, p := range ps {
		f.images[ref+" "+p.String()] = Resolved{
			Digest: fakeDigest(marker + " " + p.String()),
			Config: ImageConfig{OS: p.OS, Architecture: p.Architecture, Variant: p.Variant},
			At:     "registry.test",
		}
	}
}

func (f *fakeResolver) set(ref string, p kitchenbase.Platform, change func(*Resolved)) {
	r := f.images[ref+" "+p.String()]
	change(&r)
	f.images[ref+" "+p.String()] = r
}

func (f *fakeResolver) Resolve(_ context.Context, ref string, p kitchenbase.Platform) (Resolved, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.queries[ref+" "+p.String()]++
	r, ok := f.images[ref+" "+p.String()]
	if !ok {
		return Resolved{}, fmt.Errorf("no manifest %s for %s", ref, p)
	}
	return r, nil
}

func (f *fakeResolver) total() int {
	n := 0
	for _, c := range f.queries {
		n += c
	}
	return n
}

const baseRef = "docker.io/sandcastle/kitchen-base:1"

// world is a registry with the approved base version 1 on both platforms, and an approval list naming them.
type world struct {
	resolver  *fakeResolver
	approvals kitchenbase.Approvals
}

func newWorld() *world {
	w := &world{resolver: newFakeResolver()}
	w.resolver.add(baseRef, "base-1", amd64, arm64)
	w.resolver.add("docker.io/sandcastle/kitchen-base:stable", "base-1", amd64, arm64)
	w.approvals = kitchenbase.Approvals{Schema: kitchenbase.ApprovalsSchema, Serial: 3, ContractVersion: machineimage.ContractVersion, Repository: kitchenbase.Repository}
	w.approve("1", "base-1", amd64, arm64)
	return w
}

func (w *world) approve(version, marker string, ps ...kitchenbase.Platform) {
	for _, p := range ps {
		w.approvals.Releases = append(w.approvals.Releases, kitchenbase.Release{
			Schema: kitchenbase.ReleaseSchema, Version: version, Platform: p, ContractVersion: machineimage.ContractVersion,
			ManifestDigest: fakeDigest(marker + " " + p.String()),
		})
	}
}

func (w *world) env() Env { return Env{Approvals: w.approvals, Resolver: w.resolver} }

func (w *world) plan(t *testing.T, s Spec) Plan {
	t.Helper()
	p, err := MakePlan(context.Background(), s, w.env())
	if err != nil {
		t.Fatalf("MakePlan: %v", err)
	}
	if err := p.Check(s); err != nil {
		t.Fatalf("Check of its own plan: %v", err)
	}
	return p
}

func (w *world) refusal(t *testing.T, s Spec) *Refused {
	t.Helper()
	_, err := MakePlan(context.Background(), s, w.env())
	var r *Refused
	if !errors.As(err, &r) {
		t.Fatalf("MakePlan error = %v, want a *Refused", err)
	}
	return r
}

func file(p, mode, body string) File {
	return File{Path: p, Mode: mode, Size: int64(len(body)), Bytes: []byte(body)}
}

// spec is a Spec for .kitchen/Dockerfile with the given recipe and files, the recipe not copied.
func spec(recipe string, files ...File) Spec {
	return Spec{
		RequestID: "req-1", RepositoryID: 42, Commit: "1111111111111111111111111111111111111111",
		DockerfilePath: ".kitchen/Dockerfile", Recipe: []byte(recipe), Files: files, Platform: "linux/amd64",
	}
}
