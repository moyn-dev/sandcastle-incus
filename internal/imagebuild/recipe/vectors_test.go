package recipe

import (
	"encoding/hex"
	"encoding/json"
	"flag"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

var update = flag.Bool("update", false, "rewrite the golden vectors under internal/imagebuild/testdata")

const vectorDir = "../testdata"

type keyVector struct {
	Name     string   `json:"name"`
	Input    KeyInput `json:"input"`
	Encoding string   `json:"encoding_hex"`
	Key      string   `json:"key"`
}

type filterVector struct {
	Name   string       `json:"name"`
	Input  FilterInput  `json:"input"`
	Result FilterResult `json:"result"`
}

func keyVectorInputs() []keyVector {
	one := KeyInput{
		RecipePath: ".kitchen/Dockerfile", RecipeSHA256: RecipeSHA256([]byte(simple)),
		Context:  []ContextEntry{{Path: "packages.txt", Mode: ModeRegular, Size: 6, SHA256: RecipeSHA256([]byte("hello\n"))}},
		Sources:  []Source{{Ref: baseRef, Digest: fakeDigest("base-1 linux/amd64")}},
		Platform: amd64, ContractVersion: 1, Frontend: Frontend,
	}
	empty := KeyInput{RecipePath: "Dockerfile", RecipeSHA256: RecipeSHA256([]byte("FROM sandcastle/kitchen-base:1\n")), Context: []ContextEntry{},
		Sources: []Source{{Ref: baseRef, Digest: fakeDigest("base-1 linux/arm64/v8")}}, Platform: arm64, ContractVersion: 1, Frontend: Frontend}
	visible := one
	visible.RecipeVisibleToCopy = true
	visible.Context = append([]ContextEntry{{Path: "Dockerfile", Mode: ModeRegular, Size: int64(len(simple)), SHA256: RecipeSHA256([]byte(simple))}}, one.Context...)
	multi := one
	multi.Sources = append([]Source{{Ref: "docker.io/library/golang:1.25", Digest: fakeDigest("golang")}}, one.Sources...)
	multi.Context = append(multi.Context, ContextEntry{Path: "bin/setup", Mode: ModeExecutable, Size: 10, SHA256: RecipeSHA256([]byte("#!/bin/sh\n"))})
	return []keyVector{
		{Name: "one file amd64", Input: one},
		{Name: "recipe only arm64", Input: empty},
		{Name: "recipe visible to copy", Input: visible},
		{Name: "two sources executable file", Input: multi},
	}
}

func filterVectorInputs() []filterVector {
	paths := []string{"Dockerfile", "packages.txt", "bin/setup", "notes/a.md", "notes/keep.md", "secret.env"}
	return []filterVector{
		{Name: "no rules", Input: FilterInput{Recipe: "Dockerfile", Paths: paths}},
		{Name: "file, dir and glob", Input: FilterInput{Recipe: "Dockerfile", Paths: paths, Rules: "notes\n*.env\n"}},
		{Name: "negation after exclusion keeps", Input: FilterInput{Recipe: "Dockerfile", Paths: paths, Rules: "notes\n!notes/keep.md\n"}},
		{Name: "exclusion after negation wins", Input: FilterInput{Recipe: "Dockerfile", Paths: paths, Rules: "!notes/keep.md\nnotes\n"}},
		{Name: "negation cannot add", Input: FilterInput{Recipe: "Dockerfile", Paths: []string{"Dockerfile"}, Rules: "*\n!Dockerfile\n!packages.txt\n"}},
		{Name: "recipe ignored for copy", Input: FilterInput{Recipe: "Dockerfile", Paths: paths, Rules: "Dockerfile\n# a comment\n\n"}},
		{Name: "everything ignored", Input: FilterInput{Recipe: "Dockerfile", Paths: paths, Rules: "*\n"}},
		{Name: "double star", Input: FilterInput{Recipe: "Dockerfile", Paths: paths, Rules: "**/*.md\n"}},
		{Name: "leading slash and dot", Input: FilterInput{Recipe: "Dockerfile", Paths: paths, Rules: "/bin\n./secret.env\n"}},
	}
}

func readVectors(t *testing.T, name string, v any) {
	t.Helper()
	body, err := os.ReadFile(filepath.Join(vectorDir, name))
	if err != nil {
		t.Fatalf("%v (run go test ./internal/imagebuild/recipe -update)", err)
	}
	if err := json.Unmarshal(body, v); err != nil {
		t.Fatal(err)
	}
}

func writeVectors(t *testing.T, name string, v any) {
	t.Helper()
	body, _ := json.MarshalIndent(v, "", "  ")
	if err := os.WriteFile(filepath.Join(vectorDir, name), append(body, '\n'), 0o644); err != nil {
		t.Fatal(err)
	}
}

// The key's encoding is a promise: a stored key must name the same inputs after any refactor. A change here is
// a new KeyFormat, never an edited vector.
func TestKeyGoldenVectors(t *testing.T) {
	want := keyVectorInputs()
	for i := range want {
		want[i].Encoding = hex.EncodeToString(EncodeKey(want[i].Input))
		want[i].Key = BuildKey(want[i].Input)
	}
	if *update {
		writeVectors(t, "build-key-vectors.json", want)
	}
	var got []keyVector
	readVectors(t, "build-key-vectors.json", &got)
	if len(got) != len(want) {
		t.Fatalf("%d vectors, want %d", len(got), len(want))
	}
	for i, v := range got {
		enc := hex.EncodeToString(EncodeKey(v.Input))
		if enc != v.Encoding || BuildKey(v.Input) != v.Key {
			t.Errorf("%s: encoding or key changed: key %s, want %s", v.Name, BuildKey(v.Input), v.Key)
		}
		if v.Key != want[i].Key {
			t.Errorf("%s: vector file differs from the code's inputs", v.Name)
		}
	}
}

func TestFilterGoldenVectors(t *testing.T) {
	want := filterVectorInputs()
	for i := range want {
		r, err := Filter(want[i].Input)
		if err != nil {
			t.Fatalf("%s: %v", want[i].Name, err)
		}
		want[i].Result = r
	}
	if *update {
		writeVectors(t, "filter-vectors.json", want)
	}
	var got []filterVector
	readVectors(t, "filter-vectors.json", &got)
	for _, v := range got {
		r, err := Filter(v.Input)
		if err != nil || !reflect.DeepEqual(r, v.Result) {
			t.Errorf("%s: got %+v, %v; want %+v", v.Name, r, err, v.Result)
		}
	}
}
