package kitchenbase

import (
	"archive/tar"
	"bufio"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

const (
	mediaOCIIndex     = "application/vnd.oci.image.index.v1+json"
	mediaOCIManifest  = "application/vnd.oci.image.manifest.v1+json"
	mediaDockerManif  = "application/vnd.docker.distribution.manifest.v2+json"
	refNameAnnotation = "org.opencontainers.image.ref.name"
	versionAnnotation = "org.opencontainers.image.version"
	// ContractLabel is the Dockerfile's LABEL naming the packaging contract the base is made for.
	ContractLabel = "dev.sandcastle.machine-image.contract"
)

// Descriptor is an OCI content descriptor.
type Descriptor struct {
	MediaType   string            `json:"mediaType"`
	Digest      string            `json:"digest"`
	Size        int64             `json:"size"`
	Platform    *Platform         `json:"platform,omitempty"`
	Annotations map[string]string `json:"annotations,omitempty"`
}

// Index is an OCI image index: a layout's index.json, or the multi-platform index of a version.
type Index struct {
	SchemaVersion int               `json:"schemaVersion"`
	MediaType     string            `json:"mediaType"`
	Manifests     []Descriptor      `json:"manifests"`
	Annotations   map[string]string `json:"annotations,omitempty"`
}

// Manifest is an image manifest, OCI or Docker schema 2; both have the same shape.
type Manifest struct {
	SchemaVersion int          `json:"schemaVersion"`
	MediaType     string       `json:"mediaType"`
	Config        Descriptor   `json:"config"`
	Layers        []Descriptor `json:"layers"`
}

type imageConfig struct {
	Architecture string `json:"architecture"`
	OS           string `json:"os"`
	Variant      string `json:"variant"`
	Config       struct {
		Labels map[string]string `json:"Labels"`
	} `json:"config"`
	RootFS struct {
		DiffIDs []string `json:"diff_ids"`
	} `json:"rootfs"`
}

// Layout is an OCI image layout of one image, extracted to a directory with every blob checked against its digest.
type Layout struct {
	Dir            string
	ManifestDigest string
	ManifestBytes  []byte
	Manifest       Manifest
	config         imageConfig
}

// BlobPath is where a blob of the layout lies.
func (l Layout) BlobPath(digest string) string {
	return filepath.Join(l.Dir, "blobs", "sha256", strings.TrimPrefix(digest, "sha256:"))
}

// Platform is what the image's config says it runs on.
func (l Layout) Platform() Platform {
	p := Platform{OS: l.config.OS, Architecture: l.config.Architecture, Variant: l.config.Variant}
	if p.Architecture == "arm64" && p.Variant == "" {
		p.Variant = "v8"
	}
	return p
}

// ExtractLayout reads an OCI image layout tarball (an artifact, or `docker save` of one image) into dir. Every blob
// must match its digest, and the layout must name exactly one image: an index of one manifest, or a manifest.
// When the layout's top entry is an index of several, the one for want is taken; want may be nil for exactly one.
func ExtractLayout(r io.Reader, dir string, want *Platform) (Layout, error) {
	l := Layout{Dir: dir}
	blobs := filepath.Join(dir, "blobs", "sha256")
	if err := os.MkdirAll(blobs, 0o755); err != nil {
		return l, err
	}
	var index []byte
	tr := tar.NewReader(r)
	for {
		hdr, err := tr.Next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return l, fmt.Errorf("layout: %w", err)
		}
		name := strings.TrimPrefix(hdr.Name, "./")
		switch {
		case hdr.Typeflag == tar.TypeDir:
			continue
		case name == "index.json":
			if index, err = io.ReadAll(io.LimitReader(tr, 1<<20)); err != nil {
				return l, err
			}
		case strings.HasPrefix(name, "blobs/sha256/") && hdr.Typeflag == tar.TypeReg:
			hex := strings.TrimPrefix(name, "blobs/sha256/")
			if !digestPattern.MatchString("sha256:" + hex) {
				return l, fmt.Errorf("layout: blob name %q", name)
			}
			if err := writeBlob(filepath.Join(blobs, hex), tr, "sha256:"+hex); err != nil {
				return l, err
			}
		}
	}
	if index == nil {
		return l, errors.New("layout: no index.json")
	}
	desc, err := l.pick(index, want)
	if err != nil {
		return l, err
	}
	if desc.MediaType != mediaOCIManifest && desc.MediaType != mediaDockerManif {
		return l, fmt.Errorf("layout: the image is a %s, not an image manifest", desc.MediaType)
	}
	if l.ManifestBytes, err = os.ReadFile(l.BlobPath(desc.Digest)); err != nil {
		return l, fmt.Errorf("layout: the manifest %s is missing", desc.Digest)
	}
	l.ManifestDigest = desc.Digest
	if err := json.Unmarshal(l.ManifestBytes, &l.Manifest); err != nil {
		return l, fmt.Errorf("layout: manifest: %w", err)
	}
	for _, d := range append([]Descriptor{l.Manifest.Config}, l.Manifest.Layers...) {
		st, err := os.Stat(l.BlobPath(d.Digest))
		if err != nil {
			return l, fmt.Errorf("layout: the blob %s is missing", d.Digest)
		}
		if st.Size() != d.Size {
			return l, fmt.Errorf("layout: the blob %s has %d bytes, the manifest says %d", d.Digest, st.Size(), d.Size)
		}
	}
	body, err := os.ReadFile(l.BlobPath(l.Manifest.Config.Digest))
	if err != nil {
		return l, err
	}
	if err := json.Unmarshal(body, &l.config); err != nil {
		return l, fmt.Errorf("layout: config: %w", err)
	}
	return l, nil
}

// pick finds the one image descriptor of a layout's index.json, following one level of nested index.
func (l Layout) pick(index []byte, want *Platform) (Descriptor, error) {
	var idx Index
	if err := json.Unmarshal(index, &idx); err != nil {
		return Descriptor{}, fmt.Errorf("layout: index.json: %w", err)
	}
	for depth := 0; ; depth++ {
		var cand []Descriptor
		for _, d := range idx.Manifests {
			if d.Platform != nil && d.Platform.Architecture == "unknown" {
				continue // an attestation
			}
			if want != nil && d.Platform != nil && d.Platform.String() != want.String() {
				continue
			}
			cand = append(cand, d)
		}
		if len(cand) != 1 {
			return Descriptor{}, fmt.Errorf("layout: index names %d images, want exactly one", len(cand))
		}
		if cand[0].MediaType != mediaOCIIndex || depth > 0 {
			return cand[0], nil
		}
		body, err := os.ReadFile(l.BlobPath(cand[0].Digest))
		if err != nil {
			return Descriptor{}, fmt.Errorf("layout: the index %s is missing", cand[0].Digest)
		}
		if err := json.Unmarshal(body, &idx); err != nil {
			return Descriptor{}, err
		}
	}
}

func writeBlob(path string, r io.Reader, digest string) error {
	f, err := os.Create(path)
	if err != nil {
		return err
	}
	h := sha256.New()
	if _, err := io.Copy(io.MultiWriter(f, h), r); err != nil {
		f.Close()
		return err
	}
	if err := f.Close(); err != nil {
		return err
	}
	if got := "sha256:" + hex.EncodeToString(h.Sum(nil)); got != digest {
		return fmt.Errorf("layout: the blob %s holds %s", digest, got)
	}
	return nil
}

// Check is what makes an extracted image a Kitchen base for p: the platform its config names, the contract label
// of this Sandcastle, and nothing forbidden in the layers it adds above the upstream image, whose diff IDs come
// first. It returns one line per finding.
func (l Layout) Check(p Platform, upstreamDiffIDs []string) ([]string, error) {
	var out []string
	if got := l.Platform(); got.String() != p.String() {
		out = append(out, fmt.Sprintf("the image is for %s, not %s", got, p))
	}
	want := fmt.Sprint(machineimage.ContractVersion)
	if got := l.config.Config.Labels[ContractLabel]; got != want {
		out = append(out, fmt.Sprintf("the image's %s label is %q; this Sandcastle packs contract %s", ContractLabel, got, want))
	}
	diff := l.config.RootFS.DiffIDs
	if len(diff) != len(l.Manifest.Layers) {
		return nil, fmt.Errorf("layout: %d layers and %d diff IDs", len(l.Manifest.Layers), len(diff))
	}
	if len(upstreamDiffIDs) >= len(diff) {
		out = append(out, "the image adds no layer above the upstream image")
		return out, nil
	}
	for i, id := range upstreamDiffIDs {
		if diff[i] != id {
			out = append(out, fmt.Sprintf("layer %d is %s, not the upstream image's %s: the base is not built on the pinned upstream", i+1, diff[i], id))
			return out, nil
		}
	}
	for i := len(upstreamDiffIDs); i < len(diff); i++ {
		findings, err := l.inspectLayer(l.Manifest.Layers[i])
		if err != nil {
			return nil, err
		}
		for _, f := range findings {
			out = append(out, fmt.Sprintf("layer %d: forbidden %s", i+1, f))
		}
	}
	return out, nil
}

func (l Layout) inspectLayer(d Descriptor) ([]machineimage.Finding, error) {
	f, err := os.Open(l.BlobPath(d.Digest))
	if err != nil {
		return nil, err
	}
	defer f.Close()
	r := bufio.NewReader(f)
	var layer io.Reader = r
	if magic, _ := r.Peek(2); len(magic) == 2 && magic[0] == 0x1f && magic[1] == 0x8b {
		gz, err := gzip.NewReader(r)
		if err != nil {
			return nil, err
		}
		layer = gz
	} else if strings.HasSuffix(d.MediaType, "zstd") {
		return nil, fmt.Errorf("layout: layer %s is zstd; a Kitchen base has gzip or plain layers", d.Digest)
	}
	inv, err := machineimage.Read(layer)
	if err != nil {
		return nil, err
	}
	return inv.Forbidden(), nil
}

// WriteArtifact writes the layout as a release artifact: an OCI image layout tarball whose index.json names the one
// manifest with its platform and version. Entries are sorted and have fixed owners, modes and times, so the same
// image always gives the same bytes.
func (l Layout) WriteArtifact(w io.Writer, version string) error {
	p := l.Platform()
	idx := Index{SchemaVersion: 2, MediaType: mediaOCIIndex, Manifests: []Descriptor{{
		MediaType:   l.Manifest.MediaType,
		Digest:      l.ManifestDigest,
		Size:        int64(len(l.ManifestBytes)),
		Platform:    &p,
		Annotations: map[string]string{refNameAnnotation: version},
	}}}
	if idx.Manifests[0].MediaType == "" {
		idx.Manifests[0].MediaType = mediaOCIManifest
	}
	index, err := json.Marshal(idx)
	if err != nil {
		return err
	}
	digests := []string{l.ManifestDigest, l.Manifest.Config.Digest}
	for _, d := range l.Manifest.Layers {
		digests = append(digests, d.Digest)
	}
	sort.Strings(digests)
	tw := tar.NewWriter(w)
	epoch := time.Unix(0, 0).UTC()
	dir := func(name string) error {
		return tw.WriteHeader(&tar.Header{Name: name, Typeflag: tar.TypeDir, Mode: 0o755, ModTime: epoch, Format: tar.FormatUSTAR})
	}
	file := func(name string, size int64, body io.Reader) error {
		if err := tw.WriteHeader(&tar.Header{Name: name, Typeflag: tar.TypeReg, Mode: 0o444, Size: size, ModTime: epoch, Format: tar.FormatUSTAR}); err != nil {
			return err
		}
		_, err := io.Copy(tw, body)
		return err
	}
	layout := []byte(`{"imageLayoutVersion":"1.0.0"}`)
	if err := file("oci-layout", int64(len(layout)), strings.NewReader(string(layout))); err != nil {
		return err
	}
	if err := file("index.json", int64(len(index)), strings.NewReader(string(index))); err != nil {
		return err
	}
	if err := dir("blobs/"); err != nil {
		return err
	}
	if err := dir("blobs/sha256/"); err != nil {
		return err
	}
	seen := map[string]bool{}
	for _, d := range digests {
		if seen[d] {
			continue
		}
		seen[d] = true
		f, err := os.Open(l.BlobPath(d))
		if err != nil {
			return err
		}
		st, err := f.Stat()
		if err != nil {
			f.Close()
			return err
		}
		err = file("blobs/sha256/"+strings.TrimPrefix(d, "sha256:"), st.Size(), f)
		f.Close()
		if err != nil {
			return err
		}
	}
	return tw.Close()
}

// FileDigest is the sha256 digest and size of a file.
func FileDigest(path string) (string, int64, error) {
	f, err := os.Open(path)
	if err != nil {
		return "", 0, err
	}
	defer f.Close()
	h := sha256.New()
	n, err := io.Copy(h, f)
	if err != nil {
		return "", 0, err
	}
	return "sha256:" + hex.EncodeToString(h.Sum(nil)), n, nil
}
