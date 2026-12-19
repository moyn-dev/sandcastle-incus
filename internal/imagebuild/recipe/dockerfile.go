package recipe

import (
	"bytes"
	"fmt"
	"sort"
	"strconv"
	"strings"

	"github.com/distribution/reference"
	"github.com/moby/buildkit/frontend/dockerfile/dfgitutil"
	"github.com/moby/buildkit/frontend/dockerfile/instructions"
	"github.com/moby/buildkit/frontend/dockerfile/parser"
	"github.com/moby/buildkit/frontend/dockerfile/shell"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// Refused is a recipe or a source the build cannot use as it stands. It is decided before anything executes;
// Reason says what to change in the Dockerfile.
type Refused struct {
	Line   int // the Dockerfile line, 0 when the refusal is about the whole recipe
	Reason string
}

func (e *Refused) Error() string {
	if e.Line > 0 {
		return fmt.Sprintf("Dockerfile line %d: %s", e.Line, e.Reason)
	}
	return e.Reason
}

func refuse(line int, format string, args ...any) error {
	return &Refused{Line: line, Reason: fmt.Sprintf(format, args...)}
}

// Use kinds: how a recipe reads an external image.
const (
	UseFrom  = "from"
	UseCopy  = "copy"
	UseMount = "mount"
)

// stage is one FROM of the recipe after ARG expansion: its parent is an earlier stage, scratch or an image.
type stage struct {
	name     string
	line     int
	parent   int    // index of the parent stage, or -1
	image    string // normalized reference of an external parent, "" otherwise
	volumeAt int    // line of a VOLUME in the stage, 0 for none
}

// recipeGraph is what the stage graph says, before any registry is asked.
type recipeGraph struct {
	stages []stage
	// uses maps each external image the solve reads to how it reads it.
	uses map[string]map[string]bool
}

// finalChain is the final stage's parent chain, final stage first, through stage aliases to an image or scratch.
func (g recipeGraph) finalChain() []stage {
	var chain []stage
	for i := len(g.stages) - 1; i >= 0; i = g.stages[i].parent {
		chain = append(chain, g.stages[i])
	}
	return chain
}

// images lists the external references in a stable order.
func (g recipeGraph) images() []string {
	out := make([]string, 0, len(g.uses))
	for ref := range g.uses {
		out = append(out, ref)
	}
	sort.Strings(out)
	return out
}

// envList is a BuildKit shell.EnvGetter over ordered pairs.
type envList struct {
	keys []string
	vals map[string]string
}

func (e *envList) Get(k string) (string, bool) { v, ok := e.vals[k]; return v, ok }
func (e *envList) Keys() []string              { return e.keys }
func (e *envList) set(k, v string) {
	if _, ok := e.vals[k]; !ok {
		e.keys = append(e.keys, k)
	}
	e.vals[k] = v
}

// platformArgs are the automatic platform ARGs. The build runs natively, so the build platform is the target.
func platformArgs(p kitchenbase.Platform, target string) *envList {
	env := &envList{vals: map[string]string{}}
	plat := p.OS + "/" + p.Architecture
	for _, kv := range [][2]string{
		{"BUILDPLATFORM", plat}, {"BUILDOS", p.OS}, {"BUILDOSVERSION", ""}, {"BUILDARCH", p.Architecture}, {"BUILDVARIANT", ""},
		{"TARGETPLATFORM", plat}, {"TARGETOS", p.OS}, {"TARGETOSVERSION", ""}, {"TARGETARCH", p.Architecture}, {"TARGETVARIANT", ""},
		{"TARGETSTAGE", target},
	} {
		env.set(kv[0], kv[1])
	}
	return env
}

// NormalizeReference is the reference as BuildKit's Dockerfile frontend names the image: the full name with
// docker.io and library/ made explicit, and :latest when neither a tag nor a digest is given.
func NormalizeReference(s string) (string, error) {
	named, err := reference.ParseNormalizedNamed(s)
	if err != nil {
		return "", err
	}
	return reference.TagNameOnly(named).String(), nil
}

// parseRecipe reads the recipe with the pinned frontend's parser and builds its stage graph. It refuses what
// the solve could not be pinned or kept inside the build for: a custom frontend, remote ADD sources, variable
// source names, host network, insecure security, devices, secret and SSH mounts, and a FROM platform other than
// the target.
func parseRecipe(recipe []byte, p kitchenbase.Platform) (recipeGraph, error) {
	g := recipeGraph{uses: map[string]map[string]bool{}}
	if syntax, _, loc, ok := parser.DetectSyntax(recipe); ok {
		line := 0
		if len(loc) > 0 {
			line = loc[0].Start.Line
		}
		return g, refuse(line, "the syntax directive %q asks for a custom frontend; remove it, Sandcastle builds with its pinned Dockerfile frontend (%s)", syntax, Frontend)
	}
	ast, err := parser.Parse(bytes.NewReader(recipe))
	if err != nil {
		return g, refuse(0, "the Dockerfile does not parse: %v", err)
	}
	stages, metaArgs, err := instructions.Parse(ast.AST, nil)
	if err != nil {
		return g, refuse(0, "the Dockerfile does not parse: %v", err)
	}
	if len(stages) == 0 {
		return g, refuse(0, "the Dockerfile has no FROM")
	}
	lex := shell.NewLex(ast.EscapeToken)
	env := platformArgs(p, stageTarget(stages))
	for _, cmd := range metaArgs {
		for _, kv := range cmd.Args {
			if kv.Value == nil {
				continue
			}
			v, _, err := lex.ProcessWord(*kv.Value, env)
			if err != nil {
				return g, refuse(lineOf(cmd.Location()), "ARG %s: %v", kv.Key, err)
			}
			env.set(kv.Key, v)
		}
	}

	byExactName := map[string]int{} // FROM matches an earlier stage's name exactly, as BuildKit's addState does
	byName := map[string]int{}      // COPY --from and mounts match any stage's name, case-insensitively
	for i, st := range stages {
		if st.Name != "" {
			byName[strings.ToLower(st.Name)] = i
		}
	}
	use := func(ref, kind string) {
		if g.uses[ref] == nil {
			g.uses[ref] = map[string]bool{}
		}
		g.uses[ref][kind] = true
	}
	// source resolves a COPY --from or mount from= value: a stage, by index or name, or an image.
	source := func(from string, line int, what string) error {
		if strings.Contains(from, "$") {
			return refuse(line, "%s %q: variables are not expanded there; define a stage FROM the image with a global ARG instead", what, from)
		}
		if n, err := strconv.Atoi(from); err == nil {
			if n < 0 || n >= len(stages) {
				return refuse(line, "%s %q names no stage", what, from)
			}
			return nil
		}
		if _, ok := byName[strings.ToLower(from)]; ok {
			return nil
		}
		ref, err := NormalizeReference(from)
		if err != nil {
			return refuse(line, "%s %q is neither a stage nor an image reference: %v", what, from, err)
		}
		kind := UseCopy
		if what != "COPY --from" {
			kind = UseMount
		}
		use(ref, kind)
		return nil
	}

	for i, st := range stages {
		line := lineOf(st.Location)
		base, _, err := lex.ProcessWord(st.BaseName, env)
		if err != nil {
			return g, refuse(line, "FROM %s: %v", st.BaseName, err)
		}
		if base == "" {
			return g, refuse(line, "FROM %s expands to nothing", st.BaseName)
		}
		s := stage{name: st.Name, line: line, parent: -1}
		if st.Platform != "" {
			plat, _, err := lex.ProcessWord(st.Platform, env)
			if err != nil {
				return g, refuse(line, "FROM --platform=%s: %v", st.Platform, err)
			}
			got, err := kitchenbase.ParsePlatform(plat)
			if err != nil || got != p {
				return g, refuse(line, "FROM --platform=%s is %s; a Machine image is built natively, for %s only", st.Platform, plat, p)
			}
		}
		if j, ok := byExactName[base]; ok {
			s.parent = j
		} else if base != "scratch" {
			ref, err := NormalizeReference(base)
			if err != nil {
				return g, refuse(line, "FROM %s is not an image reference: %v", base, err)
			}
			s.image = ref
			use(ref, UseFrom)
		}
		for _, cmd := range st.Commands {
			cl := commandLine(cmd, line)
			switch c := cmd.(type) {
			case *instructions.CopyCommand:
				if c.From != "" {
					if err := source(c.From, cl, "COPY --from"); err != nil {
						return g, err
					}
				}
			case *instructions.AddCommand:
				for _, src := range c.SourcePaths {
					if strings.Contains(src, "$") {
						return g, refuse(cl, "ADD %s: a source with a variable could name a remote URL; use COPY for build files", src)
					}
					if remote(src) {
						return g, refuse(cl, "ADD %s fetches a remote source, which cannot be pinned; add the file to [image] files and COPY it", src)
					}
				}
			case *instructions.RunCommand:
				// Mount options other than from= are parsed only when expanded. The global ARGs suffice to
				// read type and from; a value still holding a variable is refused below.
				lex.SkipUnsetEnv = true
				err := c.Expand(func(word string) (string, error) {
					v, _, err := lex.ProcessWord(word, env)
					return v, err
				})
				lex.SkipUnsetEnv = false
				if err != nil {
					return g, refuse(cl, "RUN --mount: %v", err)
				}
				if err := checkRun(c, cl, source); err != nil {
					return g, err
				}
			case *instructions.VolumeCommand:
				if s.volumeAt == 0 {
					s.volumeAt = cl
				}
			}
		}
		g.stages = append(g.stages, s)
		if st.Name != "" {
			byExactName[strings.ToLower(st.Name)] = i
		}
	}
	return g, nil
}

func checkRun(c *instructions.RunCommand, line int, source func(string, int, string) error) error {
	if n := string(instructions.GetNetwork(c)); n == string(instructions.NetworkHost) || strings.Contains(n, "$") {
		return refuse(line, "RUN --network=%s needs an entitlement the build does not grant", n)
	}
	if s := instructions.GetSecurity(c); s == instructions.SecurityInsecure || strings.Contains(s, "$") {
		return refuse(line, "RUN --security=%s needs an entitlement the build does not grant", s)
	}
	if len(instructions.GetDevices(c)) > 0 {
		return refuse(line, "RUN --device needs an entitlement the build does not grant")
	}
	for _, m := range instructions.GetMounts(c) {
		switch m.Type {
		case instructions.MountTypeSecret, instructions.MountTypeSSH:
			return refuse(line, "RUN --mount=type=%s: a build gets no secrets and no SSH agent", m.Type)
		}
		if strings.Contains(string(m.Type), "$") {
			return refuse(line, "RUN --mount type %q: variables are not supported there", m.Type)
		}
		if m.From != "" {
			if err := source(m.From, line, "RUN --mount from="); err != nil {
				return err
			}
		}
	}
	return nil
}

// remote is BuildKit's test for an ADD source it would fetch: a Git reference or an HTTP(S) URL.
func remote(src string) bool {
	if strings.HasPrefix(src, "http://") || strings.HasPrefix(src, "https://") {
		return true
	}
	ref, isGit, err := dfgitutil.ParseGitRef(src)
	if isGit {
		return true
	}
	return err == nil && !ref.IndistinguishableFromLocal
}

func stageTarget(stages []instructions.Stage) string {
	if name := stages[len(stages)-1].Name; name != "" {
		return name
	}
	return "default"
}

func lineOf(loc []parser.Range) int {
	if len(loc) == 0 {
		return 0
	}
	return loc[0].Start.Line
}

func commandLine(cmd instructions.Command, fallback int) int {
	if l, ok := cmd.(interface{ Location() []parser.Range }); ok {
		if n := lineOf(l.Location()); n > 0 {
			return n
		}
	}
	return fallback
}
