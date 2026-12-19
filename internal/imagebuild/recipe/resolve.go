package recipe

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"github.com/distribution/reference"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// ImageConfig is what the planner reads from a resolved image's configuration.
type ImageConfig struct {
	OS           string
	Architecture string
	Variant      string
	Volumes      []string
	OnBuild      []string
}

// Resolved is an external image pinned for one platform: its platform manifest digest and configuration.
type Resolved struct {
	Digest string
	Config ImageConfig
	// At is the registry that answered, which a mirror can make another host than the reference's.
	At string
}

// Resolver pins a normalized reference to the manifest digest of one platform. The planner asks it once per
// distinct reference within a plan.
type Resolver interface {
	Resolve(ctx context.Context, ref string, p kitchenbase.Platform) (Resolved, error)
}

// RegistryResolver resolves references over the OCI distribution API, as BuildKit with the same registry mirrors
// would pull them. A domain in Mirrors is asked at its mirror first and at the domain itself only when the
// mirror has no such manifest. The Kitchen base is the exception: sandcastle/kitchen-base resolves at the
// docker.io mirror, the install's registry, or not at all, so a name squatted on Docker Hub is never asked.
// The Dockerfile's text stays as written either way. Other domains are asked directly, anonymously.
type RegistryResolver struct {
	Mirrors map[string]kitchenbase.RegistryConfig
}

const (
	mediaIndex      = "application/vnd.oci.image.index.v1+json"
	mediaDockerList = "application/vnd.docker.distribution.manifest.list.v2+json"
	maxConfigBytes  = 1 << 20
)

type manifestDoc struct {
	MediaType string `json:"mediaType"`
	Manifests []struct {
		MediaType string                `json:"mediaType"`
		Digest    string                `json:"digest"`
		Platform  *kitchenbase.Platform `json:"platform"`
	} `json:"manifests"`
	Config *struct {
		Digest string `json:"digest"`
	} `json:"config"`
}

// errNoManifest is a registry's proven absence of the reference, the one answer a mirror falls back on.
var errNoManifest = errors.New("no such manifest")

// hosts are the registries to ask for a domain, in order.
func (r RegistryResolver) hosts(domain string, base bool) []kitchenbase.RegistryConfig {
	origin := kitchenbase.RegistryConfig{Address: domain}
	if domain == "docker.io" {
		origin.Address = "registry-1.docker.io"
	}
	m, ok := r.Mirrors[domain]
	switch {
	case base:
		if !ok {
			return nil
		}
		return []kitchenbase.RegistryConfig{m}
	case ok:
		return []kitchenbase.RegistryConfig{m, origin}
	}
	return []kitchenbase.RegistryConfig{origin}
}

func (r RegistryResolver) Resolve(ctx context.Context, ref string, p kitchenbase.Platform) (Resolved, error) {
	named, err := reference.ParseNormalizedNamed(ref)
	if err != nil {
		return Resolved{}, err
	}
	hosts := r.hosts(reference.Domain(named), isKitchenBase(ref))
	if len(hosts) == 0 {
		return Resolved{}, fmt.Errorf("%s resolves at the install's registry only, and no docker.io mirror is configured", ref)
	}
	var tried []string
	for _, cfg := range hosts {
		res, err := resolveAt(ctx, cfg, named, p)
		if errors.Is(err, errNoManifest) {
			tried = append(tried, cfg.Address)
			continue
		}
		return res, err
	}
	return Resolved{}, fmt.Errorf("%s: no manifest at %s", ref, strings.Join(tried, " or "))
}

func resolveAt(ctx context.Context, cfg kitchenbase.RegistryConfig, named reference.Named, p kitchenbase.Platform) (Resolved, error) {
	at := cfg.Address
	reg, err := kitchenbase.OpenRegistry(cfg)
	if err != nil {
		return Resolved{}, err
	}
	repo := reference.Path(named)
	want := "latest"
	if d, ok := named.(reference.Digested); ok {
		want = d.Digest().String()
	} else if t, ok := named.(reference.Tagged); ok {
		want = t.Tag()
	}
	body, digest, found, err := reg.Manifest(ctx, repo, want)
	if err != nil {
		return Resolved{}, fmt.Errorf("%s at %s: %w", named, at, err)
	}
	if !found {
		return Resolved{}, errNoManifest
	}
	var doc manifestDoc
	if err := json.Unmarshal(body, &doc); err != nil {
		return Resolved{}, fmt.Errorf("%s: manifest %s: %w", named, digest, err)
	}
	if doc.MediaType == mediaIndex || doc.MediaType == mediaDockerList || (doc.Config == nil && len(doc.Manifests) > 0) {
		chosen := ""
		for _, m := range doc.Manifests {
			if m.Platform != nil && samePlatform(*m.Platform, p) {
				chosen = m.Digest
				break
			}
		}
		if chosen == "" {
			return Resolved{}, fmt.Errorf("%s (%s at %s) has no image for %s", named, digest, at, p)
		}
		if body, digest, found, err = reg.Manifest(ctx, repo, chosen); err != nil || !found {
			return Resolved{}, fmt.Errorf("%s: platform manifest %s at %s is missing or unreadable (%v)", named, chosen, at, err)
		}
		doc = manifestDoc{}
		if err := json.Unmarshal(body, &doc); err != nil {
			return Resolved{}, fmt.Errorf("%s: manifest %s: %w", named, digest, err)
		}
	}
	if doc.Config == nil || doc.Config.Digest == "" {
		return Resolved{}, fmt.Errorf("%s: %s is not an image manifest", named, digest)
	}
	blob, err := reg.Blob(ctx, repo, doc.Config.Digest, maxConfigBytes)
	if err != nil {
		return Resolved{}, fmt.Errorf("%s: %w", named, err)
	}
	config, err := parseConfig(blob)
	if err != nil {
		return Resolved{}, fmt.Errorf("%s: config %s: %w", named, doc.Config.Digest, err)
	}
	return Resolved{Digest: digest, Config: config, At: at}, nil
}

func parseConfig(blob []byte) (ImageConfig, error) {
	var raw struct {
		OS           string `json:"os"`
		Architecture string `json:"architecture"`
		Variant      string `json:"variant"`
		Config       struct {
			Volumes map[string]struct{} `json:"Volumes"`
			OnBuild []string            `json:"OnBuild"`
		} `json:"config"`
	}
	if err := json.Unmarshal(blob, &raw); err != nil {
		return ImageConfig{}, err
	}
	c := ImageConfig{OS: raw.OS, Architecture: raw.Architecture, Variant: raw.Variant, OnBuild: raw.Config.OnBuild}
	for v := range raw.Config.Volumes {
		c.Volumes = append(c.Volumes, v)
	}
	return c, nil
}

// samePlatform matches an image's platform to a target; arm64's v8 variant may be left out.
func samePlatform(got, want kitchenbase.Platform) bool {
	if got.OS != want.OS || got.Architecture != want.Architecture {
		return false
	}
	if got.Variant == want.Variant {
		return true
	}
	return want.Architecture == "arm64" && strings.TrimPrefix(got.Variant, "v8") == "" && strings.TrimPrefix(want.Variant, "v8") == ""
}
