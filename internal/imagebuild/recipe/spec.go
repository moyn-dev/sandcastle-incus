// Package recipe turns a repository's Dockerfile and its selected build files into the exact inputs of one
// Machine image build (#472, plan PR 06): the effective build context, every external image resolved to a
// platform manifest digest, the approved Kitchen base the final stage derives from, a BuildKit source policy
// that pins the solve to those digests, and the versioned build key. Kitchen's `sc image build filter`, the
// build controller's planning and the worker's check of a pinned plan all use this package.
package recipe

import (
	"fmt"
	"path"
	"strings"
	"unicode"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// Git's two modes of a tracked regular file; nothing else can enter a build context.
const (
	ModeRegular    = "100644"
	ModeExecutable = "100755"
)

// The bounds Kitchen's snapshot applies (kitchen/src/actions/launch/image_snapshot.rs), checked again here.
const (
	MaxRecipeBytes  = 1 << 20
	MaxContextFiles = 256 // with the Dockerfile
	MaxContextBytes = 64 << 20
)

// File is one file of the effective build context: its path from the Dockerfile's directory, its Git mode and
// its bytes. Size is what Kitchen read from the tree and must match the bytes.
type File struct {
	Path  string `json:"path"`
	Mode  string `json:"mode"`
	Size  int64  `json:"size"`
	Bytes []byte `json:"bytes"`
}

// Spec is what Kitchen submits for one build: the recipe and the files that survived its ignore rules, all from
// one commit of the repository's default branch. Commit and RequestID are provenance only: neither enters the
// build key.
type Spec struct {
	RequestID      string `json:"request_id,omitempty"`
	RepositoryID   uint64 `json:"repository_id,omitempty"`
	Commit         string `json:"commit,omitempty"`
	DockerfilePath string `json:"dockerfile_path"`
	Recipe         []byte `json:"recipe_bytes"`
	// RecipeVisibleToCopy says the ignore rules keep the Dockerfile itself, so `COPY . .` copies it; Files
	// then holds it at its name with the recipe's bytes. The frontend always gets the recipe, apart.
	RecipeVisibleToCopy bool   `json:"recipe_visible_to_copy"`
	Files               []File `json:"filtered_files"`
	Platform            string `json:"target_platform"`
}

// RecipeName is the Dockerfile's path from its own directory, which is the build context.
func (s Spec) RecipeName() string { return path.Base(s.DockerfilePath) }

// PathFault says why a repository or context path is refused, in the order kitchen_setup.rs path_fault checks,
// or "" for a safe path.
func PathFault(p string) string {
	parts := strings.Split(p, "/")
	switch {
	case p == "":
		return "is empty"
	case strings.IndexFunc(p, unicode.IsControl) >= 0:
		return "has a control character"
	case strings.Contains(p, `\`):
		return "has a backslash"
	case strings.HasPrefix(p, "/"):
		return "is absolute"
	case strings.HasSuffix(p, "/"):
		return "ends with /, which names a directory"
	case strings.Contains(parts[0], ":"):
		return "names a drive or a URL"
	}
	for _, part := range parts {
		if part == "" {
			return "has an empty component"
		}
	}
	for _, part := range parts {
		if part == "." || part == ".." {
			return "has a . or .. component"
		}
	}
	for _, part := range parts {
		if strings.EqualFold(part, ".git") {
			return "has a .git component"
		}
	}
	if strings.ContainsAny(p, "*?[]") {
		return "has a glob character"
	}
	return ""
}

// InvalidSpec is a submission the service refuses before any resolution or build.
type InvalidSpec struct{ Reason string }

func (e *InvalidSpec) Error() string { return "invalid build spec: " + e.Reason }

func invalid(format string, args ...any) error {
	return &InvalidSpec{Reason: fmt.Sprintf(format, args...)}
}

// Validate checks a Spec at the service boundary: Kitchen checked the same, and nothing behind this trusts it.
// It returns the target platform.
func (s Spec) Validate() (kitchenbase.Platform, error) {
	platform, err := kitchenbase.ParsePlatform(s.Platform)
	if err != nil {
		return platform, invalid("%v", err)
	}
	if fault := PathFault(s.DockerfilePath); fault != "" {
		return platform, invalid("dockerfile_path %q %s", s.DockerfilePath, fault)
	}
	if len(s.Recipe) == 0 {
		return platform, invalid("the recipe %s is empty", s.DockerfilePath)
	}
	if len(s.Recipe) > MaxRecipeBytes {
		return platform, invalid("the recipe is %d bytes; at most %d are allowed", len(s.Recipe), MaxRecipeBytes)
	}
	if len(s.Files)+1 > MaxContextFiles {
		return platform, invalid("%d build files with the Dockerfile; at most %d are allowed", len(s.Files)+1, MaxContextFiles)
	}
	seen := make(map[string]bool, len(s.Files))
	var total int64
	recipeSeen := false
	for _, f := range s.Files {
		if fault := PathFault(f.Path); fault != "" {
			return platform, invalid("build file %q %s", f.Path, fault)
		}
		if seen[f.Path] {
			return platform, invalid("build file %q is named twice", f.Path)
		}
		seen[f.Path] = true
		if f.Mode != ModeRegular && f.Mode != ModeExecutable {
			return platform, invalid("build file %q has mode %q; only %s and %s are allowed", f.Path, f.Mode, ModeRegular, ModeExecutable)
		}
		if f.Size != int64(len(f.Bytes)) {
			return platform, invalid("build file %q is %d bytes, not the %d its entry says", f.Path, len(f.Bytes), f.Size)
		}
		total += f.Size
		if total > MaxContextBytes {
			return platform, invalid("the build files are more than %d bytes together", MaxContextBytes)
		}
		if f.Path == s.RecipeName() {
			recipeSeen = true
			if string(f.Bytes) != string(s.Recipe) {
				return platform, invalid("build file %q is not the recipe's bytes", f.Path)
			}
		}
	}
	if recipeSeen != s.RecipeVisibleToCopy {
		if s.RecipeVisibleToCopy {
			return platform, invalid("recipe_visible_to_copy is set but the files do not hold %s", s.RecipeName())
		}
		return platform, invalid("the files hold %s but recipe_visible_to_copy is not set", s.RecipeName())
	}
	return platform, nil
}
