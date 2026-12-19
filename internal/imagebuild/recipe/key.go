package recipe

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"sort"
	"strconv"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

const (
	// KeyFormat versions the build key's encoding. A change to the encoding is a new format.
	KeyFormat = "sandcastle.image-build-key/v1"
	// ContextFormat versions the context digest's encoding.
	ContextFormat = "sandcastle.image-build-context/v1"
	// Frontend is the Dockerfile frontend the recipe is parsed with and the worker solves with: BuildKit's
	// built-in one at the version go.mod pins. A frontend change changes every key.
	Frontend = "dockerfile.v0@github.com/moby/buildkit@v0.30.0"
)

// ContextEntry is one file of the effective context as the key sees it: no bytes, their digest.
type ContextEntry struct {
	Path   string `json:"path"`
	Mode   string `json:"mode"`
	Size   int64  `json:"size"`
	SHA256 string `json:"sha256"`
}

// KeyInput is everything the build key covers. Commit, branch, request, repository, Launcher, tool bundle and
// checkout target are not in it: the key names what is built, never why or for whom.
type KeyInput struct {
	RecipePath          string               `json:"recipe_path"`
	RecipeSHA256        string               `json:"recipe_sha256"`
	RecipeVisibleToCopy bool                 `json:"recipe_visible_to_copy"`
	Context             []ContextEntry       `json:"context"`
	Sources             []Source             `json:"sources"`
	Platform            kitchenbase.Platform `json:"platform"`
	ContractVersion     int                  `json:"contract_version"`
	Frontend            string               `json:"frontend"`
}

// encoder writes length-delimited fields: each name and value is an 8-byte big-endian length and its bytes.
type encoder struct{ b []byte }

func (e *encoder) bytes(v []byte) {
	e.b = binary.BigEndian.AppendUint64(e.b, uint64(len(v)))
	e.b = append(e.b, v...)
}

func (e *encoder) field(name, value string) {
	e.bytes([]byte(name))
	e.bytes([]byte(value))
}

func sortedContext(entries []ContextEntry) []ContextEntry {
	out := append([]ContextEntry(nil), entries...)
	sort.Slice(out, func(i, j int) bool { return out[i].Path < out[j].Path })
	return out
}

func sortedSources(sources []Source) []Source {
	out := append([]Source(nil), sources...)
	sort.Slice(out, func(i, j int) bool { return out[i].Ref < out[j].Ref })
	return out
}

func (e *encoder) context(entries []ContextEntry) {
	e.field("context-files", strconv.Itoa(len(entries)))
	for _, c := range sortedContext(entries) {
		e.field("path", c.Path)
		e.field("mode", c.Mode)
		e.field("size", strconv.FormatInt(c.Size, 10))
		e.field("sha256", c.SHA256)
	}
}

// EncodeKey is the canonical encoding the build key hashes.
func EncodeKey(in KeyInput) []byte {
	var e encoder
	e.bytes([]byte(KeyFormat))
	e.field("recipe-path", in.RecipePath)
	e.field("recipe-sha256", in.RecipeSHA256)
	e.field("recipe-visible-to-copy", strconv.FormatBool(in.RecipeVisibleToCopy))
	e.context(in.Context)
	sources := sortedSources(in.Sources)
	e.field("sources", strconv.Itoa(len(sources)))
	for _, s := range sources {
		e.field("ref", s.Ref)
		e.field("digest", s.Digest)
	}
	e.field("os", in.Platform.OS)
	e.field("architecture", in.Platform.Architecture)
	e.field("variant", in.Platform.Variant)
	e.field("contract", strconv.Itoa(in.ContractVersion))
	e.field("frontend", in.Frontend)
	return e.b
}

// BuildKey is the SHA-256 of EncodeKey, as sha256:<hex>.
func BuildKey(in KeyInput) string { return digestHex(EncodeKey(in)) }

// ContextDigest identifies the effective context alone.
func ContextDigest(entries []ContextEntry) string {
	var e encoder
	e.bytes([]byte(ContextFormat))
	e.context(entries)
	return digestHex(e.b)
}

func digestHex(b []byte) string {
	h := sha256.Sum256(b)
	return "sha256:" + hex.EncodeToString(h[:])
}
