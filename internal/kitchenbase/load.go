package kitchenbase

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// LoadOptions are the loader's inputs: the signed approval list (Approvals, with Approvals+".sig"), the signers it
// must be signed by, the directory of release artifacts, the version to load (empty for the newest approved) and
// the registry.
type LoadOptions struct {
	Approvals      string
	AllowedSigners string
	Artifacts      string
	Version        string
	Registry       RegistryConfig
	// Repository overrides the registry repository, for tests. Empty is Repository.
	Repository string
}

// LoadedPlatform is one platform's image in the registry.
type LoadedPlatform struct {
	Platform       string `json:"platform"`
	ManifestDigest string `json:"manifest_digest"`
	BlobsUploaded  int    `json:"blobs_uploaded"`
	BlobsPresent   int    `json:"blobs_present"`
}

// LoadResult is what the registry holds after a load: the version's index under its tag, each platform's image by
// digest, and whether the moving tag now names this version.
type LoadResult struct {
	Registry        string           `json:"registry"`
	Repository      string           `json:"repository"`
	Version         string           `json:"version"`
	Reference       string           `json:"reference"`
	IndexDigest     string           `json:"index_digest"`
	ApprovalsSerial int              `json:"approvals_serial"`
	ContractVersion int              `json:"contract_version"`
	Platforms       []LoadedPlatform `json:"platforms"`
	TagCreated      bool             `json:"tag_created"`
	MovingTag       string           `json:"moving_tag,omitempty"`
	MovingTagMoved  bool             `json:"moving_tag_moved"`
}

// Load verifies the approval list's signature, each artifact's digest and content, and pushes the version to the
// registry by digest: every blob, every platform's manifest, then the version's index under <version>. A tag that
// already names another digest is refused, never moved. The moving tag follows when this version is the newest
// the registry has. A second run uploads nothing.
func Load(ctx context.Context, o LoadOptions) (LoadResult, error) {
	res := LoadResult{Registry: o.Registry.Address, Repository: o.Repository, ContractVersion: machineimage.ContractVersion}
	if res.Repository == "" {
		res.Repository = Repository
	}
	if err := VerifySignature(o.Approvals, o.AllowedSigners); err != nil {
		return res, err
	}
	list, err := ReadApprovals(o.Approvals)
	if err != nil {
		return res, err
	}
	res.ApprovalsSerial = list.Serial
	version, releases, err := list.Version(o.Version)
	if err != nil {
		return res, err
	}
	res.Version = version
	reg, err := newRegistry(o.Registry)
	if err != nil {
		return res, err
	}

	layouts := make([]Layout, len(releases))
	tmp, err := os.MkdirTemp("", "kitchen-base-load.")
	if err != nil {
		return res, err
	}
	defer os.RemoveAll(tmp)
	for i, r := range releases {
		if r.ContractVersion != machineimage.ContractVersion {
			return res, fmt.Errorf("%s is for contract %d; this sc-adm packs contract %d", r.Name(), r.ContractVersion, machineimage.ContractVersion)
		}
		if layouts[i], err = openArtifact(filepath.Join(o.Artifacts, r.Artifact), filepath.Join(tmp, r.Name()), r); err != nil {
			return res, err
		}
	}
	index, err := VersionIndex(version, releases)
	if err != nil {
		return res, err
	}
	res.IndexDigest = digestOf(index)
	res.Reference = res.Repository + "@" + res.IndexDigest

	// The version's tag first: a tag naming other bytes stops the load before anything is pushed.
	_, have, found, err := reg.manifest(ctx, res.Repository, version)
	if err != nil {
		return res, err
	}
	if found && have != res.IndexDigest {
		return res, fmt.Errorf("%s:%s names %s already, not %s: a version's tag is never moved", res.Repository, version, have, res.IndexDigest)
	}

	for i, l := range layouts {
		lp := LoadedPlatform{Platform: releases[i].Platform.String(), ManifestDigest: l.ManifestDigest}
		seen := map[string]bool{}
		for _, d := range append([]Descriptor{l.Manifest.Config}, l.Manifest.Layers...) {
			if seen[d.Digest] {
				continue
			}
			seen[d.Digest] = true
			ok, err := reg.hasBlob(ctx, res.Repository, d.Digest)
			if err != nil {
				return res, err
			}
			if ok {
				lp.BlobsPresent++
				continue
			}
			if err := reg.pushBlob(ctx, res.Repository, d.Digest, d.Size, l.BlobPath(d.Digest)); err != nil {
				return res, err
			}
			lp.BlobsUploaded++
		}
		if err := reg.putManifest(ctx, res.Repository, l.ManifestDigest, manifestType(l), l.ManifestBytes); err != nil {
			return res, err
		}
		res.Platforms = append(res.Platforms, lp)
	}
	if !found {
		if err := reg.putManifest(ctx, res.Repository, version, mediaOCIIndex, index); err != nil {
			return res, err
		}
		res.TagCreated = true
	}

	res.MovingTag = MovingTag
	moving, movingDigest, ok, err := reg.manifest(ctx, res.Repository, MovingTag)
	if err != nil {
		return res, err
	}
	if !ok || (movingDigest != res.IndexDigest && !versionLess(version, indexVersion(moving))) {
		if err := reg.putManifest(ctx, res.Repository, MovingTag, mediaOCIIndex, index); err != nil {
			return res, err
		}
		res.MovingTagMoved = true
	}
	return res, nil
}

// openArtifact checks an artifact against its approved entry and extracts it.
func openArtifact(path, dir string, r Release) (Layout, error) {
	digest, size, err := FileDigest(path)
	if err != nil {
		return Layout{}, err
	}
	if digest != r.ArtifactSHA256 || size != r.ArtifactSize {
		return Layout{}, fmt.Errorf("%s is %s (%d bytes), the approval list has %s (%d bytes)", path, digest, size, r.ArtifactSHA256, r.ArtifactSize)
	}
	f, err := os.Open(path)
	if err != nil {
		return Layout{}, err
	}
	defer f.Close()
	p := r.Platform
	l, err := ExtractLayout(f, dir, &p)
	if err != nil {
		return l, fmt.Errorf("%s: %w", path, err)
	}
	if l.ManifestDigest != r.ManifestDigest || l.Manifest.Config.Digest != r.ConfigDigest {
		return l, fmt.Errorf("%s holds %s, the approval list has %s", path, l.ManifestDigest, r.ManifestDigest)
	}
	if got := l.Platform(); got.String() != p.String() {
		return l, fmt.Errorf("%s is for %s, approved for %s", path, got, p)
	}
	return l, nil
}

func manifestType(l Layout) string {
	if l.Manifest.MediaType != "" {
		return l.Manifest.MediaType
	}
	return mediaOCIManifest
}

// VersionIndex is the multi-platform index a version's tag names. It is made from the approved entries alone, so
// every load of a version gives the same bytes, whichever approval list it came from.
func VersionIndex(version string, releases []Release) ([]byte, error) {
	idx := Index{SchemaVersion: 2, MediaType: mediaOCIIndex, Annotations: map[string]string{
		versionAnnotation: version,
		ContractLabel:     fmt.Sprint(machineimage.ContractVersion),
	}}
	rs := append([]Release(nil), releases...)
	sortReleases(rs)
	for _, r := range rs {
		if r.Version != version {
			return nil, fmt.Errorf("%s is not version %s", r.Name(), version)
		}
		p := r.Platform
		idx.Manifests = append(idx.Manifests, Descriptor{MediaType: r.ManifestMediaType, Digest: r.ManifestDigest, Size: r.ManifestSize, Platform: &p})
	}
	return json.Marshal(idx)
}

func indexVersion(body []byte) string {
	var idx Index
	if json.Unmarshal(body, &idx) != nil {
		return ""
	}
	return idx.Annotations[versionAnnotation]
}

func digestOf(b []byte) string {
	h := sha256.Sum256(b)
	return "sha256:" + hex.EncodeToString(h[:])
}
