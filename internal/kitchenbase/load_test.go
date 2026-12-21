package kitchenbase

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// fakeRegistry is the OCI distribution API as far as the loader uses it, behind Basic authentication.
type fakeRegistry struct {
	mu        sync.Mutex
	blobs     map[string][]byte
	manifests map[string][]byte // by digest
	tags      map[string]string // tag -> digest
	uploads   int
	puts      []string
}

func newFakeRegistry(t *testing.T) (*fakeRegistry, *httptest.Server) {
	f := &fakeRegistry{blobs: map[string][]byte{}, manifests: map[string][]byte{}, tags: map[string]string{}}
	srv := httptest.NewServer(f)
	t.Cleanup(srv.Close)
	return f, srv
}

func (f *fakeRegistry) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if u, p, ok := r.BasicAuth(); !ok || u != "pusher" || p != "s3cret" {
		w.Header().Set("WWW-Authenticate", `Basic realm="test"`)
		w.WriteHeader(http.StatusUnauthorized)
		return
	}
	path := strings.TrimPrefix(r.URL.Path, "/v2/")
	switch {
	case strings.HasSuffix(path, "/blobs/uploads/") && r.Method == http.MethodPost:
		w.Header().Set("Location", "/v2/upload/session-1")
		w.WriteHeader(http.StatusAccepted)
	case strings.HasPrefix(path, "upload/") && r.Method == http.MethodPut:
		body, _ := io.ReadAll(r.Body)
		d := r.URL.Query().Get("digest")
		if digestOf(body) != d {
			http.Error(w, "digest mismatch", http.StatusBadRequest)
			return
		}
		f.blobs[d] = body
		f.uploads++
		w.WriteHeader(http.StatusCreated)
	case strings.Contains(path, "/blobs/"):
		if _, ok := f.blobs[path[strings.LastIndex(path, "/")+1:]]; ok {
			w.WriteHeader(http.StatusOK)
			return
		}
		w.WriteHeader(http.StatusNotFound)
	case strings.Contains(path, "/manifests/"):
		ref := path[strings.LastIndex(path, "/")+1:]
		switch r.Method {
		case http.MethodPut:
			body, _ := io.ReadAll(r.Body)
			d := digestOf(body)
			if strings.HasPrefix(ref, "sha256:") && ref != d {
				http.Error(w, "digest mismatch", http.StatusBadRequest)
				return
			}
			f.manifests[d] = body
			if !strings.HasPrefix(ref, "sha256:") {
				f.tags[ref] = d
			}
			f.puts = append(f.puts, ref)
			w.Header().Set("Docker-Content-Digest", d)
			w.WriteHeader(http.StatusCreated)
		default:
			d := ref
			if !strings.HasPrefix(ref, "sha256:") {
				d = f.tags[ref]
			}
			body, ok := f.manifests[d]
			if !ok {
				w.WriteHeader(http.StatusNotFound)
				return
			}
			w.Header().Set("Docker-Content-Digest", d)
			w.Write(body)
		}
	default:
		w.WriteHeader(http.StatusNotFound)
	}
}

// fixture is a signed release: artifacts for each platform of each version and the approval list.
type fixture struct {
	dir, approvals, signers, key string
}

func needSSHKeygen(t *testing.T) {
	if _, err := exec.LookPath("ssh-keygen"); err != nil {
		t.Skip("no ssh-keygen")
	}
}

func run(t *testing.T, name string, args ...string) {
	t.Helper()
	if out, err := exec.Command(name, args...).CombinedOutput(); err != nil {
		t.Fatalf("%s %v: %v\n%s", name, args, err, out)
	}
}

func newFixture(t *testing.T) *fixture {
	needSSHKeygen(t)
	d := t.TempDir()
	f := &fixture{dir: filepath.Join(d, "artifacts"), key: filepath.Join(d, "key"), signers: filepath.Join(d, "signers")}
	os.MkdirAll(f.dir, 0o755)
	run(t, "ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", f.key)
	pub, _ := os.ReadFile(f.key + ".pub")
	os.WriteFile(f.signers, []byte(SignerIdentity+" "+string(pub)), 0o644)
	return f
}

// release writes a synthetic artifact for version v on platform p, with marker as its base layer's content.
func (f *fixture) release(t *testing.T, v, platform, marker string) Release {
	t.Helper()
	p, _ := ParsePlatform(platform)
	var raw bytes.Buffer
	tw := tar.NewWriter(&raw)
	body := []byte(marker)
	tw.WriteHeader(&tar.Header{Name: "etc/kitchen-base-marker", Typeflag: tar.TypeReg, Mode: 0o644, Size: int64(len(body))})
	tw.Write(body)
	tw.Close()
	var gz bytes.Buffer
	zw := gzip.NewWriter(&gz)
	zw.Write(raw.Bytes())
	zw.Close()
	cfg, _ := json.Marshal(map[string]any{"architecture": p.Architecture, "os": p.OS, "variant": p.Variant,
		"config": map[string]any{"Labels": map[string]string{ContractLabel: fmt.Sprint(machineimage.ContractVersion)}},
		"rootfs": map[string]any{"type": "layers", "diff_ids": []string{digestOf(raw.Bytes())}}})
	man, _ := json.Marshal(Manifest{SchemaVersion: 2, MediaType: mediaOCIManifest,
		Config: Descriptor{MediaType: "application/vnd.oci.image.config.v1+json", Digest: digestOf(cfg), Size: int64(len(cfg))},
		Layers: []Descriptor{{MediaType: "application/vnd.oci.image.layer.v1.tar+gzip", Digest: digestOf(gz.Bytes()), Size: int64(gz.Len())}}})
	ld := t.TempDir()
	os.MkdirAll(filepath.Join(ld, "blobs", "sha256"), 0o755)
	for _, b := range [][]byte{cfg, man, gz.Bytes()} {
		os.WriteFile(filepath.Join(ld, "blobs", "sha256", strings.TrimPrefix(digestOf(b), "sha256:")), b, 0o644)
	}
	l := Layout{Dir: ld, ManifestDigest: digestOf(man), ManifestBytes: man}
	json.Unmarshal(man, &l.Manifest)
	json.Unmarshal(cfg, &l.config)
	r := Release{Schema: ReleaseSchema, Version: v, Platform: p, ContractVersion: machineimage.ContractVersion,
		InputKey: digestOf([]byte(v + platform)), Upstream: "ubuntu:26.04@sha256:" + strings.Repeat("a", 64),
		ManifestDigest: l.ManifestDigest, ManifestMediaType: mediaOCIManifest, ManifestSize: int64(len(man)),
		ConfigDigest: l.Manifest.Config.Digest}
	r.Artifact = r.Name() + ".oci.tar"
	out, err := os.Create(filepath.Join(f.dir, r.Artifact))
	if err != nil {
		t.Fatal(err)
	}
	if err := l.WriteArtifact(out, v); err != nil {
		t.Fatal(err)
	}
	out.Close()
	r.ArtifactSHA256, r.ArtifactSize, _ = FileDigest(filepath.Join(f.dir, r.Artifact))
	if err := r.Validate(); err != nil {
		t.Fatal(err)
	}
	return r
}

// approve writes and signs the approval list after prev.
func (f *fixture) approve(t *testing.T, prev *Approvals, rs ...Release) Approvals {
	t.Helper()
	a, err := Approve(prev, rs)
	if err != nil {
		t.Fatal(err)
	}
	f.approvals = filepath.Join(f.dir, fmt.Sprintf("kitchen-base-approvals-%d.json", a.Serial))
	body, _ := json.MarshalIndent(a, "", "  ")
	os.WriteFile(f.approvals, body, 0o644)
	os.Remove(f.approvals + ".sig")
	run(t, "ssh-keygen", "-q", "-Y", "sign", "-f", f.key, "-n", SignatureNamespace, f.approvals)
	return a
}

func (f *fixture) opts(srv *httptest.Server, version string) LoadOptions {
	return LoadOptions{Approvals: f.approvals, AllowedSigners: f.signers, Artifacts: f.dir, Version: version,
		Registry: RegistryConfig{Address: strings.TrimPrefix(srv.URL, "http://"), Username: "pusher", Password: "s3cret", PlainHTTP: true}}
}

func TestLoadPushesByDigestAndReusesOnASecondRun(t *testing.T) {
	f := newFixture(t)
	reg, srv := newFakeRegistry(t)
	a := f.approve(t, nil, f.release(t, "1", "linux/amd64", "one-amd"), f.release(t, "1", "linux/arm64", "one-arm"))

	res, err := Load(context.Background(), f.opts(srv, ""))
	if err != nil {
		t.Fatal(err)
	}
	if res.Version != "1" || !res.TagCreated || !res.MovingTagMoved || len(res.Platforms) != 2 {
		t.Fatalf("first load: %+v", res)
	}
	if reg.tags["1"] != res.IndexDigest || reg.tags[MovingTag] != res.IndexDigest {
		t.Errorf("tags %v, index %s", reg.tags, res.IndexDigest)
	}
	var idx Index
	json.Unmarshal(reg.manifests[res.IndexDigest], &idx)
	for i, r := range a.Releases {
		if idx.Manifests[i].Digest != r.ManifestDigest || idx.Manifests[i].Platform.String() != r.Platform.String() {
			t.Errorf("index entry %d: %+v, want %s %s", i, idx.Manifests[i], r.Platform, r.ManifestDigest)
		}
		if _, ok := reg.manifests[r.ManifestDigest]; !ok {
			t.Errorf("the registry lacks %s by digest", r.ManifestDigest)
		}
	}
	if reg.uploads != 4 {
		t.Errorf("uploads %d, want 4 (a config and a layer per platform)", reg.uploads)
	}

	again, err := Load(context.Background(), f.opts(srv, "1"))
	if err != nil {
		t.Fatal(err)
	}
	if reg.uploads != 4 || again.TagCreated || again.MovingTagMoved || again.IndexDigest != res.IndexDigest {
		t.Errorf("a second load changed the registry: uploads %d, %+v", reg.uploads, again)
	}
}

func TestLoadNeverMovesAVersionTag(t *testing.T) {
	f := newFixture(t)
	reg, srv := newFakeRegistry(t)
	f.approve(t, nil, f.release(t, "1", "linux/amd64", "one"))
	if _, err := Load(context.Background(), f.opts(srv, "1")); err != nil {
		t.Fatal(err)
	}
	// Another signer's list, or the same signer by mistake, with other bytes under version 1.
	g := newFixture(t)
	g.key, g.signers = f.key, f.signers
	g.approve(t, nil, g.release(t, "1", "linux/amd64", "other bytes"))
	before := reg.uploads
	_, err := Load(context.Background(), g.opts(srv, "1"))
	if err == nil || !strings.Contains(err.Error(), "a version's tag is never moved") {
		t.Fatalf("err %v", err)
	}
	if reg.uploads != before {
		t.Errorf("a refused load uploaded %d blobs", reg.uploads-before)
	}
}

func TestLoadMovesTheMovingTagForwardOnly(t *testing.T) {
	f := newFixture(t)
	reg, srv := newFakeRegistry(t)
	r1 := f.release(t, "1", "linux/amd64", "one")
	a1 := f.approve(t, nil, r1)
	f.approve(t, &a1, f.release(t, "2", "linux/amd64", "two"))
	two, err := Load(context.Background(), f.opts(srv, "2"))
	if err != nil {
		t.Fatal(err)
	}
	one, err := Load(context.Background(), f.opts(srv, "1"))
	if err != nil {
		t.Fatal(err)
	}
	if one.MovingTagMoved || reg.tags[MovingTag] != two.IndexDigest {
		t.Errorf("loading version 1 after 2 moved %s back", MovingTag)
	}
	if reg.tags["1"] != one.IndexDigest || reg.tags["2"] != two.IndexDigest {
		t.Errorf("tags %v", reg.tags)
	}
}

func TestLoadRefusesWhatIsNotApproved(t *testing.T) {
	cases := map[string]func(t *testing.T, f *fixture) string{
		"another signer": func(t *testing.T, f *fixture) string {
			other := newFixture(t)
			f.signers = other.signers
			return "the signature"
		},
		"a changed list": func(t *testing.T, f *fixture) string {
			body, _ := os.ReadFile(f.approvals)
			os.WriteFile(f.approvals, bytes.Replace(body, []byte(`"serial": 1`), []byte(`"serial": 7`), 1), 0o644)
			return "the signature"
		},
		"an unsigned list": func(t *testing.T, f *fixture) string {
			os.Remove(f.approvals + ".sig")
			return "signature check"
		},
		"a changed artifact": func(t *testing.T, f *fixture) string {
			p := filepath.Join(f.dir, "kitchen-base-1-linux-amd64.oci.tar")
			body, _ := os.ReadFile(p)
			body[len(body)-2048] ^= 1
			os.WriteFile(p, body, 0o644)
			return "the approval list has"
		},
		"a version not approved": func(t *testing.T, f *fixture) string { return `version "3" is not in approval list` },
	}
	for name, mutate := range cases {
		t.Run(name, func(t *testing.T) {
			f := newFixture(t)
			reg, srv := newFakeRegistry(t)
			f.approve(t, nil, f.release(t, "1", "linux/amd64", "one"))
			want := mutate(t, f)
			v := "1"
			if name == "a version not approved" {
				v = "3"
			}
			_, err := Load(context.Background(), f.opts(srv, v))
			if err == nil || !strings.Contains(err.Error(), want) {
				t.Fatalf("err %v, want %q", err, want)
			}
			if reg.uploads != 0 || len(reg.puts) != 0 {
				t.Errorf("a refused load wrote to the registry: %d blobs, %v", reg.uploads, reg.puts)
			}
		})
	}
}

func TestLoadNeedsTheCredentialAndAPrivateTransport(t *testing.T) {
	f := newFixture(t)
	_, srv := newFakeRegistry(t)
	f.approve(t, nil, f.release(t, "1", "linux/amd64", "one"))
	o := f.opts(srv, "1")
	o.Registry.Password = "wrong"
	if _, err := Load(context.Background(), o); err == nil || !strings.Contains(err.Error(), "refused the credential of pusher") {
		t.Errorf("a wrong credential: %v", err)
	}
	if strings.Contains(fmt.Sprint(o.Registry.Password), "s3cret") {
		t.Fatal("test setup")
	}
	o = f.opts(srv, "1")
	o.Registry.Address = "registry.example.ts.net:5000"
	if _, err := Load(context.Background(), o); err == nil || !strings.Contains(err.Error(), "loopback interface only") {
		t.Errorf("plain HTTP to a remote registry: %v", err)
	}
}

func TestApproveIsAppendOnly(t *testing.T) {
	f := newFixture(t)
	r1 := f.release(t, "1", "linux/amd64", "one")
	a1, err := Approve(nil, []Release{r1})
	if err != nil || a1.Serial != 1 || a1.ContractVersion != machineimage.ContractVersion {
		t.Fatalf("%+v %v", a1, err)
	}
	same, err := Approve(&a1, []Release{r1})
	if err != nil || same.Serial != 1 {
		t.Errorf("approving the same release again: serial %d %v", same.Serial, err)
	}
	r1b := f.release(t, "1", "linux/amd64", "other")
	if _, err := Approve(&a1, []Release{r1b}); err == nil || !strings.Contains(err.Error(), "never replaced") {
		t.Errorf("other bytes under an approved version: %v", err)
	}
	r2 := f.release(t, "2", "linux/amd64", "two")
	a2, err := Approve(&a1, []Release{r2})
	if err != nil || a2.Serial != 2 || len(a2.Releases) != 2 || a2.Newest() != "2" {
		t.Errorf("%+v %v", a2, err)
	}
	old := r2
	old.ContractVersion = machineimage.ContractVersion + 1
	if _, err := Approve(&a2, []Release{old}); err == nil || !strings.Contains(err.Error(), "contract version") {
		t.Errorf("another contract: %v", err)
	}
}

func TestVersionIndexIsStable(t *testing.T) {
	f := newFixture(t)
	amd, arm := f.release(t, "1", "linux/amd64", "a"), f.release(t, "1", "linux/arm64", "b")
	x, _ := VersionIndex("1", []Release{amd, arm})
	y, _ := VersionIndex("1", []Release{arm, amd})
	if !bytes.Equal(x, y) {
		t.Errorf("the index depends on the order of the list:\n%s\n%s", x, y)
	}
}
