package recipe

import (
	"archive/tar"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"path"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/distribution/reference"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// PlanFormat versions the Plan's JSON.
const PlanFormat = "sandcastle.image-build-plan/v1"

// Source is one external image the solve reads, pinned to the target platform's manifest digest.
type Source struct {
	Ref    string   `json:"ref"`
	Digest string   `json:"digest"`
	Uses   []string `json:"uses,omitempty"`
	// ResolvedAt is the registry that answered; a mirror makes it the install's registry. Not in the key.
	ResolvedAt string `json:"resolved_at,omitempty"`
}

// Pinned is the reference with the platform digest in place of any digest it was written with.
func (s Source) Pinned() string {
	name := s.Ref
	if i := strings.Index(name, "@"); i >= 0 {
		name = name[:i]
	}
	return name + "@" + s.Digest
}

// Base is the approved Kitchen base the final stage derives from.
type Base struct {
	Ref             string `json:"ref"`
	Digest          string `json:"digest"`
	Version         string `json:"version"`
	ApprovalsSerial int    `json:"approvals_serial"`
	// Chain is the final stage's parents, final stage first, as the Dockerfile names them.
	Chain []string `json:"chain"`
}

// Plan is the exact input of one build: what the key covers, plus what the worker needs to hold the solve to it.
type Plan struct {
	Format              string         `json:"format"`
	RecipePath          string         `json:"recipe_path"`
	RecipeSHA256        string         `json:"recipe_sha256"`
	RecipeVisibleToCopy bool           `json:"recipe_visible_to_copy"`
	Context             []ContextEntry `json:"context_manifest"`
	ContextDigest       string         `json:"context_digest"`
	Sources             []Source       `json:"sources"`
	Base                Base           `json:"base"`
	Platform            string         `json:"platform"`
	ContractVersion     int            `json:"contract_version"`
	Frontend            string         `json:"frontend"`
	Key                 string         `json:"key"`
	// Provenance, not in the key.
	Commit       string `json:"commit,omitempty"`
	RepositoryID uint64 `json:"repository_id,omitempty"`
	RequestID    string `json:"request_id,omitempty"`
}

// Env is what planning reads besides the Spec: the approval list, already checked against its signature, and
// the resolver.
type Env struct {
	Approvals kitchenbase.Approvals
	Resolver  Resolver
}

// derived is what a Spec says without asking a registry.
type derived struct {
	platform kitchenbase.Platform
	graph    recipeGraph
	chain    []stage
	baseRef  string
	context  []ContextEntry
}

func derive(spec Spec) (derived, error) {
	var d derived
	var err error
	if d.platform, err = spec.Validate(); err != nil {
		return d, err
	}
	if d.graph, err = parseRecipe(spec.Recipe, d.platform); err != nil {
		return d, err
	}
	d.chain = d.graph.finalChain()
	for _, s := range d.chain {
		if s.volumeAt > 0 {
			return d, refuse(s.volumeAt, "VOLUME in a stage the final image derives from: a Machine's storage is its root disk and the project's mounts, a Dockerfile cannot add a volume; write to a directory instead, or use the shared /workspace")
		}
	}
	terminal := d.chain[len(d.chain)-1]
	if terminal.image == "" {
		return d, refuse(terminal.line, "the final stage derives from scratch; it must derive FROM %s:<version>, the approved Kitchen base", kitchenbase.Repository)
	}
	if !isKitchenBase(terminal.image) {
		return d, refuse(terminal.line, "the final stage derives from %s; it must derive FROM %s:<version>, the approved Kitchen base (copying from the base does not count)", terminal.image, kitchenbase.Repository)
	}
	d.baseRef = terminal.image
	for _, f := range spec.Files {
		sum := sha256.Sum256(f.Bytes)
		d.context = append(d.context, ContextEntry{Path: f.Path, Mode: f.Mode, Size: f.Size, SHA256: hex.EncodeToString(sum[:])})
	}
	d.context = sortedContext(d.context)
	if d.context == nil {
		d.context = []ContextEntry{}
	}
	return d, nil
}

func isKitchenBase(ref string) bool {
	named, err := reference.ParseNormalizedNamed(ref)
	return err == nil && reference.Domain(named) == "docker.io" && reference.Path(named) == kitchenbase.Repository
}

func (d derived) chainNames() []string {
	names := make([]string, len(d.chain))
	for i, s := range d.chain {
		names[i] = s.name
		if names[i] == "" {
			names[i] = fmt.Sprintf("line %d", s.line)
		}
	}
	return names
}

// MakePlan checks a Spec, resolves every external image of its recipe once for the target platform, traces the
// final stage to an approved Kitchen base and returns the pinned Plan with its build key. Nothing is built,
// pulled or exported: the registries are asked for manifests and image configurations only.
func MakePlan(ctx context.Context, spec Spec, env Env) (Plan, error) {
	d, err := derive(spec)
	if err != nil {
		return Plan{}, err
	}
	resolved := map[string]Resolved{}
	for _, ref := range d.graph.images() {
		r, err := env.Resolver.Resolve(ctx, ref, d.platform)
		if err != nil {
			return Plan{}, refuse(0, "cannot resolve %s for %s: %v", ref, d.platform, err)
		}
		if !samePlatform(kitchenbase.Platform{OS: r.Config.OS, Architecture: r.Config.Architecture, Variant: r.Config.Variant}, d.platform) {
			return Plan{}, refuse(0, "%s resolved to %s, an image for %s/%s, not %s", ref, r.Digest, r.Config.OS, r.Config.Architecture, d.platform)
		}
		if d.graph.uses[ref][UseFrom] && len(r.Config.OnBuild) > 0 {
			return Plan{}, refuse(0, "%s has ONBUILD triggers, which would run in this build unseen; start from an image without them", ref)
		}
		resolved[ref] = r
	}

	base := resolved[d.baseRef]
	release, ok := approved(env.Approvals, base.Digest, d.platform)
	if !ok {
		return Plan{}, refuse(d.chain[len(d.chain)-1].line, "%s is %s for %s, which approval list %d does not approve for packaging contract %d", d.baseRef, base.Digest, d.platform, env.Approvals.Serial, machineimage.ContractVersion)
	}
	if len(base.Config.Volumes) > 0 {
		vs := slices.Clone(base.Config.Volumes)
		sort.Strings(vs)
		return Plan{}, refuse(0, "%s declares VOLUME %s, which a Machine image cannot inherit", d.baseRef, strings.Join(vs, ", "))
	}

	p := Plan{
		Format:              PlanFormat,
		RecipePath:          spec.DockerfilePath,
		RecipeSHA256:        RecipeSHA256(spec.Recipe),
		RecipeVisibleToCopy: spec.RecipeVisibleToCopy,
		Context:             d.context,
		ContextDigest:       ContextDigest(d.context),
		Base:                Base{Ref: d.baseRef, Digest: base.Digest, Version: release.Version, ApprovalsSerial: env.Approvals.Serial, Chain: d.chainNames()},
		Platform:            d.platform.String(),
		ContractVersion:     machineimage.ContractVersion,
		Frontend:            Frontend,
		Commit:              spec.Commit,
		RepositoryID:        spec.RepositoryID,
		RequestID:           spec.RequestID,
	}
	for _, ref := range d.graph.images() {
		var uses []string
		for _, u := range []string{UseFrom, UseCopy, UseMount} {
			if d.graph.uses[ref][u] {
				uses = append(uses, u)
			}
		}
		p.Sources = append(p.Sources, Source{Ref: ref, Digest: resolved[ref].Digest, Uses: uses, ResolvedAt: resolved[ref].At})
	}
	p.Key = BuildKey(p.keyInput(d.platform))
	return p, nil
}

func (p Plan) keyInput(platform kitchenbase.Platform) KeyInput {
	return KeyInput{
		RecipePath:          p.RecipePath,
		RecipeSHA256:        p.RecipeSHA256,
		RecipeVisibleToCopy: p.RecipeVisibleToCopy,
		Context:             p.Context,
		Sources:             p.Sources,
		Platform:            platform,
		ContractVersion:     p.ContractVersion,
		Frontend:            p.Frontend,
	}
}

func approved(a kitchenbase.Approvals, digest string, p kitchenbase.Platform) (kitchenbase.Release, bool) {
	for _, r := range a.Releases {
		if r.ManifestDigest == digest && r.Platform == p && r.ContractVersion == machineimage.ContractVersion {
			return r, true
		}
	}
	return kitchenbase.Release{}, false
}

// Check is the worker's validation of a pinned plan against the Spec it is given to build, with no registry:
// the spec passes the same checks, its recipe and files are the ones planned, it reads the same images from the
// same base, and the key recomputes. A plan from another Sandcastle (frontend or contract) is refused.
func (p Plan) Check(spec Spec) error {
	if p.Format != PlanFormat || p.Frontend != Frontend || p.ContractVersion != machineimage.ContractVersion {
		return fmt.Errorf("plan %s for %s, contract %d; this worker runs %s, %s, contract %d", p.Format, p.Frontend, p.ContractVersion, PlanFormat, Frontend, machineimage.ContractVersion)
	}
	d, err := derive(spec)
	if err != nil {
		return err
	}
	if d.platform.String() != p.Platform {
		return fmt.Errorf("the spec is for %s, the plan for %s", d.platform, p.Platform)
	}
	if spec.DockerfilePath != p.RecipePath || RecipeSHA256(spec.Recipe) != p.RecipeSHA256 || spec.RecipeVisibleToCopy != p.RecipeVisibleToCopy {
		return fmt.Errorf("the spec's recipe is not the planned %s (%s)", p.RecipePath, p.RecipeSHA256)
	}
	if ContextDigest(d.context) != p.ContextDigest || ContextDigest(p.Context) != p.ContextDigest {
		return fmt.Errorf("the spec's files are not the planned context %s", p.ContextDigest)
	}
	refs := d.graph.images()
	if len(refs) != len(p.Sources) {
		return fmt.Errorf("the recipe reads %d images, the plan pins %d", len(refs), len(p.Sources))
	}
	for i, s := range sortedSources(p.Sources) {
		if s.Ref != refs[i] || !digestPattern(s.Digest) {
			return fmt.Errorf("the plan does not pin %s", refs[i])
		}
	}
	if d.baseRef != p.Base.Ref {
		return fmt.Errorf("the final stage derives from %s, the plan from %s", d.baseRef, p.Base.Ref)
	}
	if BuildKey(p.keyInput(d.platform)) != p.Key {
		return fmt.Errorf("the plan's key %s does not recompute", p.Key)
	}
	return nil
}

func digestPattern(s string) bool {
	h, ok := strings.CutPrefix(s, "sha256:")
	if !ok || len(h) != 64 {
		return false
	}
	_, err := hex.DecodeString(h)
	return err == nil && strings.ToLower(h) == h
}

// RecipeSHA256 is the raw Dockerfile's digest, the recipe revision a Launch shows. It is not the build key.
func RecipeSHA256(recipe []byte) string {
	sum := sha256.Sum256(recipe)
	return hex.EncodeToString(sum[:])
}

// Policy is a BuildKit source policy, as buildctl --source-policy-file and the solve request take it.
type Policy struct {
	Rules []PolicyRule `json:"rules"`
}

type PolicyRule struct {
	Action   string          `json:"action"`
	Selector PolicySelector  `json:"selector"`
	Updates  *PolicySelector `json:"updates,omitempty"`
}

type PolicySelector struct {
	Identifier string `json:"identifier"`
	MatchType  string `json:"matchType,omitempty"`
}

// Contexts the Dockerfile frontend reads: the build context and the recipe, given to it apart.
const (
	LocalContext    = "context"
	LocalDockerfile = "dockerfile"
)

// SourcePolicy holds the solve to the plan: every image the recipe names becomes its pinned digest, the two
// local inputs are allowed, and every other source is denied. Rules are BuildKit's: the last match of ALLOW or
// DENY decides, and a CONVERT is evaluated again under its new identifier.
func (p Plan) SourcePolicy() Policy {
	pol := Policy{Rules: []PolicyRule{
		{Action: "DENY", Selector: PolicySelector{Identifier: "*"}},
		{Action: "ALLOW", Selector: PolicySelector{Identifier: "local://" + LocalContext, MatchType: "EXACT"}},
		{Action: "ALLOW", Selector: PolicySelector{Identifier: "local://" + LocalDockerfile, MatchType: "EXACT"}},
	}}
	for _, s := range sortedSources(p.Sources) {
		pinned := "docker-image://" + s.Pinned()
		if s.Ref != s.Pinned() {
			pol.Rules = append(pol.Rules, PolicyRule{
				Action:   "CONVERT",
				Selector: PolicySelector{Identifier: "docker-image://" + s.Ref, MatchType: "EXACT"},
				Updates:  &PolicySelector{Identifier: pinned},
			})
		}
		pol.Rules = append(pol.Rules, PolicyRule{Action: "ALLOW", Selector: PolicySelector{Identifier: pinned, MatchType: "EXACT"}})
	}
	return pol
}

// WriteContext writes the effective context as a tar in a fixed form: files in path order after the
// directories that hold them, owner 0, the Unix epoch as time, 0644 or 0755 from the Git mode. Nothing else
// enters it: no ignored file, no .git, no other part of the repository.
func WriteContext(w io.Writer, files []File) error {
	tw := tar.NewWriter(w)
	sorted := slices.Clone(files)
	sort.Slice(sorted, func(i, j int) bool { return sorted[i].Path < sorted[j].Path })
	epoch := time.Unix(0, 0).UTC()
	dirs := map[string]bool{}
	for _, f := range sorted {
		if fault := PathFault(f.Path); fault != "" {
			return invalid("build file %q %s", f.Path, fault)
		}
		var parents []string
		for dir := path.Dir(f.Path); dir != "."; dir = path.Dir(dir) {
			parents = append(parents, dir)
		}
		for i := len(parents) - 1; i >= 0; i-- {
			if dirs[parents[i]] {
				continue
			}
			dirs[parents[i]] = true
			if err := tw.WriteHeader(&tar.Header{Typeflag: tar.TypeDir, Name: parents[i] + "/", Mode: 0o755, ModTime: epoch, Format: tar.FormatPAX}); err != nil {
				return err
			}
		}
		mode := int64(0o644)
		if f.Mode == ModeExecutable {
			mode = 0o755
		}
		if err := tw.WriteHeader(&tar.Header{Typeflag: tar.TypeReg, Name: f.Path, Mode: mode, Size: int64(len(f.Bytes)), ModTime: epoch, Format: tar.FormatPAX}); err != nil {
			return err
		}
		if _, err := tw.Write(f.Bytes); err != nil {
			return err
		}
	}
	return tw.Close()
}
