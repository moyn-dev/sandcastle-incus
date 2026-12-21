// Package kitchenbase is the released Kitchen base (#472): the Docker-compatible root filesystem a repository's
// Dockerfile starts FROM. A release is one OCI image layout per platform, packed deterministically, and a signed,
// versioned approval list of the base digests. sc-adm loads an approved release into an install's registry by
// digest, under the stable name sandcastle/kitchen-base:<version>, which every install shares.
package kitchenbase

import (
	"encoding/json"
	"fmt"
	"os"
	"regexp"
	"sort"
	"strconv"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

const (
	// Repository is the name a repository's Dockerfile uses, the same on every install: FROM
	// sandcastle/kitchen-base:<version>. A registry mirror maps it to the install's registry.
	Repository = "sandcastle/kitchen-base"
	// MovingTag follows the newest loaded version, for recipes that accept a moving base.
	MovingTag = "stable"

	ReleaseSchema   = "sandcastle.kitchen-base-release/v1"
	ApprovalsSchema = "sandcastle.kitchen-base-approvals/v1"
	// SignatureNamespace and SignerIdentity are ssh-keygen -Y's -n and -I, as scripts/box-tools.sh uses them for
	// the tool bundle, with a namespace of their own so neither signature passes for the other.
	SignatureNamespace = "sandcastle-kitchen-base"
	SignerIdentity     = "kitchen-base@sandcastle"
)

var (
	versionPattern = regexp.MustCompile(`^[1-9][0-9]{0,8}$`)
	digestPattern  = regexp.MustCompile(`^sha256:[0-9a-f]{64}$`)
	// The upstream is pinned by the platform's own manifest digest, never a tag or an index alone.
	upstreamPattern = regexp.MustCompile(`^[a-z0-9./-]+(:[A-Za-z0-9._-]+)?@sha256:[0-9a-f]{64}$`)
)

// Platform is an OCI platform. A Kitchen Box runs on linux/amd64 or linux/arm64/v8.
type Platform struct {
	OS           string `json:"os"`
	Architecture string `json:"architecture"`
	Variant      string `json:"variant,omitempty"`
}

func (p Platform) String() string {
	s := p.OS + "/" + p.Architecture
	if p.Variant != "" {
		s += "/" + p.Variant
	}
	return s
}

// ParsePlatform accepts the two platforms of a Kitchen Box, as Docker names them: linux/amd64 and linux/arm64
// (with or without the v8 variant, which it always records).
func ParsePlatform(s string) (Platform, error) {
	switch s {
	case "linux/amd64":
		return Platform{OS: "linux", Architecture: "amd64"}, nil
	case "linux/arm64", "linux/arm64/v8":
		return Platform{OS: "linux", Architecture: "arm64", Variant: "v8"}, nil
	}
	return Platform{}, fmt.Errorf("unsupported platform %q: a Kitchen base is linux/amd64 or linux/arm64", s)
}

// Arch is the Incus architecture a Machine from this platform runs on.
func (p Platform) Arch() (machineimage.Arch, error) {
	return machineimage.ArchFromDocker(p.Architecture)
}

// Release is one platform of one version: what scripts/kitchen-base.sh build writes beside the artifact as
// <Name>.json, and the entry of the approval list.
type Release struct {
	Schema          string   `json:"schema"`
	Version         string   `json:"version"`
	Platform        Platform `json:"platform"`
	ContractVersion int      `json:"contract_version"`
	// InputKey identifies what the base is built from: images/kitchen-base, the pinned upstream and the
	// contract. The same key is the same release: a second build is skipped, not compared.
	InputKey string `json:"input_key"`
	Upstream string `json:"upstream"`
	// ManifestDigest is the image: the content address a registry serves it under.
	ManifestDigest    string `json:"manifest_digest"`
	ManifestMediaType string `json:"manifest_media_type"`
	ManifestSize      int64  `json:"manifest_size"`
	ConfigDigest      string `json:"config_digest"`
	Artifact          string `json:"artifact"`
	ArtifactSize      int64  `json:"artifact_size"`
	ArtifactSHA256    string `json:"artifact_sha256"`
}

// Name is the artifact's file name without extension: kitchen-base-<version>-linux-<arch>.
func (r Release) Name() string { return ReleaseName(r.Version, r.Platform) }

// ReleaseName is the name of a version's artifact for a platform.
func ReleaseName(version string, p Platform) string {
	return "kitchen-base-" + version + "-" + p.OS + "-" + p.Architecture
}

// Validate checks a Release read from a file: the fields a loader trusts must be well formed.
func (r Release) Validate() error {
	if r.Schema != ReleaseSchema {
		return fmt.Errorf("release schema %q, want %q", r.Schema, ReleaseSchema)
	}
	if !versionPattern.MatchString(r.Version) {
		return fmt.Errorf("release version %q is not a positive integer", r.Version)
	}
	if _, err := ParsePlatform(r.Platform.String()); err != nil {
		return err
	}
	if r.ContractVersion < 1 {
		return fmt.Errorf("release %s: contract version %d", r.Name(), r.ContractVersion)
	}
	for name, d := range map[string]string{"input_key": r.InputKey, "manifest_digest": r.ManifestDigest, "config_digest": r.ConfigDigest, "artifact_sha256": r.ArtifactSHA256} {
		if !digestPattern.MatchString(d) {
			return fmt.Errorf("release %s: %s %q is not sha256:<64 hex>", r.Name(), name, d)
		}
	}
	if !upstreamPattern.MatchString(r.Upstream) {
		return fmt.Errorf("release %s: upstream %q is not pinned by digest", r.Name(), r.Upstream)
	}
	if r.Artifact != r.Name()+".oci.tar" {
		return fmt.Errorf("release %s: artifact %q, want %s.oci.tar", r.Name(), r.Artifact, r.Name())
	}
	if r.ManifestMediaType != mediaOCIManifest && r.ManifestMediaType != mediaDockerManif {
		return fmt.Errorf("release %s: manifest media type %q", r.Name(), r.ManifestMediaType)
	}
	if r.ManifestSize <= 0 {
		return fmt.Errorf("release %s: manifest size %d", r.Name(), r.ManifestSize)
	}
	if r.ArtifactSize <= 0 {
		return fmt.Errorf("release %s: artifact size %d", r.Name(), r.ArtifactSize)
	}
	return nil
}

// Approvals is the signed list of approved base digests. Serial grows by one with every list; a list never drops
// or changes an entry of the one before it.
type Approvals struct {
	Schema          string    `json:"schema"`
	Serial          int       `json:"serial"`
	ContractVersion int       `json:"contract_version"`
	Repository      string    `json:"repository"`
	Releases        []Release `json:"releases"`
}

// ReadApprovals parses and validates an approval list. Its signature is checked apart, by VerifySignature.
func ReadApprovals(path string) (Approvals, error) {
	var a Approvals
	body, err := os.ReadFile(path)
	if err != nil {
		return a, err
	}
	if err := json.Unmarshal(body, &a); err != nil {
		return a, fmt.Errorf("%s: %w", path, err)
	}
	return a, a.Validate()
}

func (a Approvals) Validate() error {
	if a.Schema != ApprovalsSchema {
		return fmt.Errorf("approval list schema %q, want %q", a.Schema, ApprovalsSchema)
	}
	if a.Serial < 1 {
		return fmt.Errorf("approval list serial %d", a.Serial)
	}
	if a.Repository != Repository {
		return fmt.Errorf("approval list repository %q, want %q", a.Repository, Repository)
	}
	seen := map[string]bool{}
	for _, r := range a.Releases {
		if err := r.Validate(); err != nil {
			return err
		}
		if seen[r.Name()] {
			return fmt.Errorf("approval list names %s twice", r.Name())
		}
		seen[r.Name()] = true
	}
	return nil
}

// Approve returns the list after prev with the given releases added: the next serial, the current contract
// version, sorted entries. An entry already approved is kept when it is the same release and refused otherwise:
// a version's digest never changes once approved.
func Approve(prev *Approvals, add []Release) (Approvals, error) {
	next := Approvals{Schema: ApprovalsSchema, Serial: 1, ContractVersion: machineimage.ContractVersion, Repository: Repository}
	byName := map[string]Release{}
	if prev != nil {
		if err := prev.Validate(); err != nil {
			return next, err
		}
		next.Serial = prev.Serial + 1
		for _, r := range prev.Releases {
			byName[r.Name()] = r
		}
	}
	changed := false
	for _, r := range add {
		if err := r.Validate(); err != nil {
			return next, err
		}
		if r.ContractVersion != machineimage.ContractVersion {
			return next, fmt.Errorf("%s has contract version %d; this Sandcastle packs contract %d", r.Name(), r.ContractVersion, machineimage.ContractVersion)
		}
		if old, ok := byName[r.Name()]; ok {
			if old != r {
				return next, fmt.Errorf("%s is approved already with %s; an approved version is never replaced", r.Name(), old.ManifestDigest)
			}
			continue
		}
		byName[r.Name()] = r
		changed = true
	}
	if !changed && prev != nil {
		return *prev, nil
	}
	for _, r := range byName {
		next.Releases = append(next.Releases, r)
	}
	sortReleases(next.Releases)
	return next, nil
}

func sortReleases(rs []Release) {
	sort.Slice(rs, func(i, j int) bool {
		vi, _ := strconv.Atoi(rs[i].Version)
		vj, _ := strconv.Atoi(rs[j].Version)
		if vi != vj {
			return vi < vj
		}
		return rs[i].Platform.String() < rs[j].Platform.String()
	})
}

// Version returns the approved releases of one version, sorted by platform. An empty version is the newest.
func (a Approvals) Version(version string) (string, []Release, error) {
	if version == "" {
		version = a.Newest()
	}
	var out []Release
	for _, r := range a.Releases {
		if r.Version == version {
			out = append(out, r)
		}
	}
	if len(out) == 0 {
		return version, nil, fmt.Errorf("version %q is not in approval list %d (approved: %s)", version, a.Serial, strings.Join(a.Versions(), ", "))
	}
	return version, out, nil
}

// Newest is the highest approved version.
func (a Approvals) Newest() string {
	vs := a.Versions()
	if len(vs) == 0 {
		return ""
	}
	return vs[len(vs)-1]
}

// Versions lists the approved versions in ascending order.
func (a Approvals) Versions() []string {
	seen := map[string]bool{}
	var out []string
	for _, r := range a.Releases {
		if !seen[r.Version] {
			seen[r.Version] = true
			out = append(out, r.Version)
		}
	}
	sort.Slice(out, func(i, j int) bool { return versionLess(out[i], out[j]) })
	return out
}

func versionLess(a, b string) bool {
	x, _ := strconv.Atoi(a)
	y, _ := strconv.Atoi(b)
	return x < y
}
