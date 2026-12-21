package recipe

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// ociRegistry serves manifests and blobs by repository and reference, and counts every request.
type ociRegistry struct {
	mu        sync.Mutex
	manifests map[string][]byte // "<repo> <ref>"
	types     map[string]string
	blobs     map[string][]byte
	requests  []string
}

func newOCIRegistry(t *testing.T) (*ociRegistry, string) {
	r := &ociRegistry{manifests: map[string][]byte{}, types: map[string]string{}, blobs: map[string][]byte{}}
	srv := httptest.NewServer(r)
	t.Cleanup(srv.Close)
	return r, strings.TrimPrefix(srv.URL, "http://")
}

func (r *ociRegistry) ServeHTTP(w http.ResponseWriter, req *http.Request) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.requests = append(r.requests, req.Method+" "+req.URL.Path)
	path := strings.TrimPrefix(req.URL.Path, "/v2/")
	if repo, ref, ok := strings.Cut(path, "/manifests/"); ok {
		body, ok := r.manifests[repo+" "+ref]
		if !ok {
			http.NotFound(w, req)
			return
		}
		w.Header().Set("Content-Type", r.types[repo+" "+ref])
		w.Write(body)
		return
	}
	if _, d, ok := strings.Cut(path, "/blobs/"); ok {
		if body, ok := r.blobs[d]; ok {
			w.Write(body)
			return
		}
	}
	http.NotFound(w, req)
}

// image stores a platform image and returns its manifest digest.
func (r *ociRegistry) image(repo string, p kitchenbase.Platform, marker string, volumes ...string) string {
	cfg := map[string]any{"os": p.OS, "architecture": p.Architecture, "variant": p.Variant, "config": map[string]any{"Labels": map[string]string{"m": marker}}}
	if len(volumes) > 0 {
		v := map[string]struct{}{}
		for _, x := range volumes {
			v[x] = struct{}{}
		}
		cfg["config"].(map[string]any)["Volumes"] = v
	}
	cb, _ := json.Marshal(cfg)
	cd := digestHex(cb)
	r.blobs[cd] = cb
	mb, _ := json.Marshal(map[string]any{"schemaVersion": 2, "mediaType": "application/vnd.oci.image.manifest.v1+json",
		"config": map[string]any{"mediaType": "application/vnd.oci.image.config.v1+json", "digest": cd, "size": len(cb)}, "layers": []any{}})
	md := digestHex(mb)
	r.manifests[repo+" "+md] = mb
	r.types[repo+" "+md] = "application/vnd.oci.image.manifest.v1+json"
	return md
}

// tag points tag at an index of the given platform manifests.
func (r *ociRegistry) tag(repo, tag string, manifests map[kitchenbase.Platform]string) string {
	var ms []any
	for p, d := range manifests {
		ms = append(ms, map[string]any{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": d, "size": 1, "platform": p})
	}
	ib, _ := json.Marshal(map[string]any{"schemaVersion": 2, "mediaType": "application/vnd.oci.image.index.v1+json", "manifests": ms})
	r.manifests[repo+" "+tag] = ib
	r.types[repo+" "+tag] = "application/vnd.oci.image.index.v1+json"
	r.manifests[repo+" "+digestHex(ib)] = ib
	r.types[repo+" "+digestHex(ib)] = "application/vnd.oci.image.index.v1+json"
	return digestHex(ib)
}

func TestRegistryResolverPinsThePlatformDigestAtTheMirror(t *testing.T) {
	reg, addr := newOCIRegistry(t)
	a := reg.image("sandcastle/kitchen-base", amd64, "a")
	b := reg.image("sandcastle/kitchen-base", arm64, "b")
	reg.tag("sandcastle/kitchen-base", "1", map[kitchenbase.Platform]string{amd64: a, arm64: b})
	res := RegistryResolver{Mirrors: map[string]kitchenbase.RegistryConfig{"docker.io": {Address: addr, PlainHTTP: true}}}
	got, err := res.Resolve(context.Background(), baseRef, arm64)
	if err != nil {
		t.Fatal(err)
	}
	if got.Digest != b || got.At != addr || got.Config.Architecture != "arm64" {
		t.Fatalf("resolved %+v, want %s at %s", got, b, addr)
	}
	// Pinned by the index digest, it still resolves to the platform's own manifest.
	idx := reg.tag("sandcastle/kitchen-base", "1", map[kitchenbase.Platform]string{amd64: a, arm64: b})
	got, err = res.Resolve(context.Background(), "docker.io/sandcastle/kitchen-base@"+idx, amd64)
	if err != nil || got.Digest != a {
		t.Fatalf("by index digest: %+v %v", got, err)
	}
	if _, err := res.Resolve(context.Background(), "docker.io/sandcastle/kitchen-base:9", amd64); err == nil {
		t.Fatal("a missing version resolved")
	}
	if _, err := (RegistryResolver{}).Resolve(context.Background(), baseRef, amd64); err == nil || !strings.Contains(err.Error(), "install's registry only") {
		t.Fatalf("the base resolved without a mirror: %v", err)
	}
}

// The live shape of the plan: a tag moved between two plans gives each plan its own digest, and a solve held to
// the first plan's policy names the first digest whatever the tag says now.
func TestTagMovementBetweenPlans(t *testing.T) {
	reg, addr := newOCIRegistry(t)
	base := reg.image("sandcastle/kitchen-base", amd64, "base")
	reg.tag("sandcastle/kitchen-base", "1", map[kitchenbase.Platform]string{amd64: base})
	old := reg.image("library/alpine", amd64, "old")
	reg.tag("library/alpine", "3", map[kitchenbase.Platform]string{amd64: old})
	env := Env{
		Approvals: kitchenbase.Approvals{Serial: 1, Releases: []kitchenbase.Release{{Version: "1", Platform: amd64, ContractVersion: 1, ManifestDigest: base}}},
		Resolver:  RegistryResolver{Mirrors: map[string]kitchenbase.RegistryConfig{"docker.io": {Address: addr, PlainHTTP: true}}},
	}
	s := spec("FROM alpine:3 AS a\nFROM sandcastle/kitchen-base:1\nCOPY --from=a /etc/os-release /x\n")
	first, err := MakePlan(context.Background(), s, env)
	if err != nil {
		t.Fatal(err)
	}
	moved := reg.image("library/alpine", amd64, "new")
	reg.tag("library/alpine", "3", map[kitchenbase.Platform]string{amd64: moved})
	second, err := MakePlan(context.Background(), s, env)
	if err != nil {
		t.Fatal(err)
	}
	if first.Sources[0].Digest != old || second.Sources[0].Digest != moved || first.Key == second.Key {
		t.Fatalf("first %s second %s", first.Sources[0].Digest, second.Sources[0].Digest)
	}
	for _, r := range first.SourcePolicy().Rules {
		if r.Action == "CONVERT" && r.Selector.Identifier == "docker-image://docker.io/library/alpine:3" && !strings.HasSuffix(r.Updates.Identifier, old) {
			t.Fatalf("first policy converts to %s", r.Updates.Identifier)
		}
	}
	if err := first.Check(s); err != nil {
		t.Fatalf("the first plan no longer checks after the tag moved: %v", err)
	}
}

func TestRegistryResolverFindsInheritedVolumes(t *testing.T) {
	reg, addr := newOCIRegistry(t)
	d := reg.image("sandcastle/kitchen-base", amd64, "v", "/var/lib/docker")
	reg.tag("sandcastle/kitchen-base", "1", map[kitchenbase.Platform]string{amd64: d})
	env := Env{
		Approvals: kitchenbase.Approvals{Serial: 1, Releases: []kitchenbase.Release{{Version: "1", Platform: amd64, ContractVersion: 1, ManifestDigest: d}}},
		Resolver:  RegistryResolver{Mirrors: map[string]kitchenbase.RegistryConfig{"docker.io": {Address: addr, PlainHTTP: true}}},
	}
	_, err := MakePlan(context.Background(), spec("FROM sandcastle/kitchen-base:1\n"), env)
	if err == nil || !strings.Contains(err.Error(), "VOLUME /var/lib/docker") {
		t.Fatalf("err = %v", err)
	}
	for _, r := range reg.requests {
		if strings.Contains(r, "/blobs/") && !strings.HasPrefix(r, "GET") {
			t.Fatalf("planning sent %s", r)
		}
	}
}
