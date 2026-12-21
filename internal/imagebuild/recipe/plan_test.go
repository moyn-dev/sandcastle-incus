package recipe

import (
	"archive/tar"
	"bytes"
	"errors"
	"io"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

const simple = "FROM sandcastle/kitchen-base:1\nCOPY packages.txt /tmp/\nRUN true\n"

func TestRecipeSHAIsSeparateFromTheKey(t *testing.T) {
	w := newWorld()
	p := w.plan(t, spec(simple, file("packages.txt", ModeRegular, "hello\n")))
	if p.RecipeSHA256 != RecipeSHA256([]byte(simple)) {
		t.Fatalf("recipe sha %s", p.RecipeSHA256)
	}
	if strings.TrimPrefix(p.Key, "sha256:") == p.RecipeSHA256 {
		t.Fatal("the key is the recipe's hash")
	}
	if p.Base.Digest != fakeDigest("base-1 linux/amd64") || p.Base.Version != "1" || p.Base.ApprovalsSerial != 3 {
		t.Fatalf("base %+v", p.Base)
	}
}

func TestStageAliasOfTheBasePasses(t *testing.T) {
	w := newWorld()
	recipe := "ARG V=1\nFROM sandcastle/kitchen-base:${V} AS kb\nRUN a\nFROM kb AS tools\nRUN b\nFROM tools\nRUN c\n"
	p := w.plan(t, spec(recipe))
	if got := strings.Join(p.Base.Chain, ","); got != "line 6,tools,kb" {
		t.Fatalf("chain %s", got)
	}
	if p.Base.Ref != baseRef {
		t.Fatalf("base ref %s", p.Base.Ref)
	}
}

func TestUnrelatedFinalStageFailsEvenWithACopyFromTheBase(t *testing.T) {
	w := newWorld()
	w.resolver.add("docker.io/library/ubuntu:24.04", "ubuntu", amd64)
	for name, recipe := range map[string]string{
		"copy from base": "FROM sandcastle/kitchen-base:1 AS kb\nFROM ubuntu:24.04\nCOPY --from=kb / /\n",
		"copy image":     "FROM ubuntu:24.04\nCOPY --from=sandcastle/kitchen-base:1 / /\n",
		"scratch":        "FROM sandcastle/kitchen-base:1 AS kb\nFROM scratch\nCOPY --from=kb / /\n",
		"other repo":     "FROM evil/kitchen-base:1\n",
	} {
		t.Run(name, func(t *testing.T) {
			before := w.resolver.total()
			r := w.refusal(t, spec(recipe))
			if !strings.Contains(r.Reason, "approved Kitchen base") {
				t.Fatalf("reason %q", r.Reason)
			}
			if w.resolver.total() != before {
				t.Fatal("a refused graph asked a registry")
			}
		})
	}
}

func TestBaseMustBeApprovedForThePlatformAndContract(t *testing.T) {
	w := newWorld()
	w.resolver.add("docker.io/sandcastle/kitchen-base:2", "base-2-unapproved", amd64)
	r := w.refusal(t, spec("FROM sandcastle/kitchen-base:2\n"))
	if !strings.Contains(r.Reason, "does not approve") {
		t.Fatalf("reason %q", r.Reason)
	}
	// An approved digest of another platform does not count.
	w.resolver.set(baseRef, amd64, func(r *Resolved) { r.Digest = fakeDigest("base-1 linux/arm64/v8") })
	if r := w.refusal(t, spec(simple, file("packages.txt", ModeRegular, "x"))); !strings.Contains(r.Reason, "does not approve") {
		t.Fatalf("reason %q", r.Reason)
	}
}

func TestARGsResolveSourcesAndPlatform(t *testing.T) {
	w := newWorld()
	w.resolver.add("docker.io/library/golang:1.25", "golang-amd64", amd64)
	w.resolver.add("docker.io/library/golang:1.25", "golang-arm64", arm64)
	recipe := "ARG GO=1.25\nFROM golang:${GO} AS build\nRUN echo $TARGETARCH\nFROM sandcastle/kitchen-base:1\nCOPY --from=build /go/bin /usr/local/bin\n"
	pa := w.plan(t, spec(recipe))
	s := spec(recipe)
	s.Platform = "linux/arm64"
	pb := w.plan(t, s)
	if pa.Key == pb.Key {
		t.Fatal("the architecture is not in the key")
	}
	if len(pa.Sources) != 2 || pa.Sources[0].Ref != "docker.io/library/golang:1.25" || pa.Sources[0].Digest != fakeDigest("golang-amd64 linux/amd64") {
		t.Fatalf("sources %+v", pa.Sources)
	}
	if pb.Platform != "linux/arm64/v8" {
		t.Fatalf("platform %s", pb.Platform)
	}
}

func TestOneResolutionPerSource(t *testing.T) {
	w := newWorld()
	w.resolver.add("docker.io/library/alpine:3", "alpine", amd64)
	recipe := "FROM alpine:3 AS a\nFROM alpine:3 AS b\nFROM sandcastle/kitchen-base:1\nCOPY --from=alpine:3 /etc/os-release /a\nRUN --mount=from=alpine:3,target=/m true\nRUN --mount=type=cache,target=/c true\n"
	p := w.plan(t, spec(recipe))
	for k, n := range w.resolver.queries {
		if n != 1 {
			t.Fatalf("%s resolved %d times", k, n)
		}
	}
	if got := strings.Join(p.Sources[0].Uses, ","); p.Sources[0].Ref != "docker.io/library/alpine:3" || got != "from,copy,mount" {
		t.Fatalf("alpine uses %s in %+v", got, p.Sources)
	}
}

func TestMountSourcesAreResolvedAndPinned(t *testing.T) {
	w := newWorld()
	w.resolver.add("docker.io/library/busybox:1", "busybox", amd64)
	p := w.plan(t, spec("FROM sandcastle/kitchen-base:1\nRUN --mount=type=bind,from=busybox:1,target=/bb /bb/true\n"))
	pol := p.SourcePolicy()
	var converted bool
	for _, r := range pol.Rules {
		if r.Action == "CONVERT" && r.Selector.Identifier == "docker-image://docker.io/library/busybox:1" &&
			r.Updates.Identifier == "docker-image://docker.io/library/busybox:1@"+fakeDigest("busybox linux/amd64") {
			converted = true
		}
	}
	if !converted {
		t.Fatalf("policy does not pin the mount source: %+v", pol)
	}
	if pol.Rules[0].Action != "DENY" || pol.Rules[0].Selector.Identifier != "*" {
		t.Fatalf("policy does not deny by default: %+v", pol.Rules[0])
	}
}

func TestVolumesAreRefused(t *testing.T) {
	w := newWorld()
	r := w.refusal(t, spec("FROM sandcastle/kitchen-base:1 AS kb\nVOLUME /data\nFROM kb\nRUN true\n"))
	if r.Line != 2 || !strings.Contains(r.Reason, "VOLUME") {
		t.Fatalf("inherited stage volume: %+v", r)
	}
	// A VOLUME in a stage the final image does not derive from is harmless.
	w.resolver.add("docker.io/library/alpine:3", "alpine", amd64)
	w.plan(t, spec("FROM alpine:3 AS side\nVOLUME /x\nFROM sandcastle/kitchen-base:1\nCOPY --from=side /etc/hostname /h\n"))
	// A base image's own VOLUME is inherited.
	w.resolver.set(baseRef, amd64, func(r *Resolved) { r.Config.Volumes = []string{"/var/lib/docker"} })
	if r := w.refusal(t, spec("FROM sandcastle/kitchen-base:1\n")); !strings.Contains(r.Reason, "VOLUME /var/lib/docker") {
		t.Fatalf("inherited image volume: %+v", r)
	}
}

func TestUnpinnableInputsAreRefused(t *testing.T) {
	w := newWorld()
	for name, recipe := range map[string]string{
		"syntax":        "# syntax=docker/dockerfile:1\nFROM sandcastle/kitchen-base:1\n",
		"add url":       "FROM sandcastle/kitchen-base:1\nADD https://example.com/x /x\n",
		"add git":       "FROM sandcastle/kitchen-base:1\nADD git@github.com:a/b.git /x\n",
		"add variable":  "FROM sandcastle/kitchen-base:1\nARG U\nADD $U /x\n",
		"copy variable": "ARG S=kb\nFROM sandcastle/kitchen-base:1 AS kb\nFROM kb\nCOPY --from=$S / /\n",
		"secret":        "FROM sandcastle/kitchen-base:1\nRUN --mount=type=secret,id=t cat /run/secrets/t\n",
		"ssh":           "FROM sandcastle/kitchen-base:1\nRUN --mount=type=ssh true\n",
		"host network":  "FROM sandcastle/kitchen-base:1\nRUN --network=host true\n",
		"insecure":      "FROM sandcastle/kitchen-base:1\nRUN --security=insecure true\n",
		"platform":      "FROM --platform=linux/arm64 sandcastle/kitchen-base:1\n",
		"empty from":    "ARG X\nFROM ${X}\n",
	} {
		t.Run(name, func(t *testing.T) {
			w.refusal(t, spec(recipe))
		})
	}
	w.resolver.set(baseRef, amd64, func(r *Resolved) { r.Config.OnBuild = []string{"RUN curl evil"} })
	if r := w.refusal(t, spec("FROM sandcastle/kitchen-base:1\n")); !strings.Contains(r.Reason, "ONBUILD") {
		t.Fatalf("onbuild: %+v", r)
	}
}

func TestUnresolvableSourceIsRefused(t *testing.T) {
	w := newWorld()
	r := w.refusal(t, spec("FROM nowhere/missing:1 AS x\nFROM sandcastle/kitchen-base:1\n"))
	if !strings.Contains(r.Reason, "cannot resolve docker.io/nowhere/missing:1") {
		t.Fatalf("reason %q", r.Reason)
	}
}

// keyOf plans s in a fresh world after change, and returns the key.
func keyOf(t *testing.T, s Spec, change func(*world)) string {
	w := newWorld()
	w.resolver.add("docker.io/library/alpine:3", "alpine", amd64, arm64)
	if change != nil {
		change(w)
	}
	return w.plan(t, s).Key
}

func TestKeyCoversWhatIsBuiltAndNothingElse(t *testing.T) {
	recipe := "FROM alpine:3 AS a\nFROM sandcastle/kitchen-base:1\nCOPY . /src/\n"
	base := func() Spec {
		return spec(recipe, file("packages.txt", ModeRegular, "hello\n"), file("bin/setup", ModeExecutable, "#!/bin/sh\n"))
	}
	want := keyOf(t, base(), nil)

	same := map[string]func() Spec{
		"other commit, request, repository and checkout": func() Spec {
			s := base()
			s.Commit, s.RequestID, s.RepositoryID = "2222222222222222222222222222222222222222", "req-9", 7
			return s
		},
		"files in another order": func() Spec {
			s := base()
			s.Files[0], s.Files[1] = s.Files[1], s.Files[0]
			return s
		},
	}
	for name, mk := range same {
		if got := keyOf(t, mk(), nil); got != want {
			t.Errorf("%s changed the key", name)
		}
	}
	if got := keyOf(t, base(), func(w *world) { w.approvals.Serial = 9 }); got != want {
		t.Error("a new approval list serial changed the key")
	}

	differ := map[string]func() Spec{
		"recipe": func() Spec { s := base(); s.Recipe = []byte(recipe + "RUN true\n"); return s },
		"copied bytes": func() Spec {
			s := base()
			s.Files[0] = file("packages.txt", ModeRegular, "hello world\n")
			return s
		},
		"executable bit": func() Spec { s := base(); s.Files[1].Mode = ModeRegular; return s },
		"rename": func() Spec {
			s := base()
			s.Files[0].Path = "pkgs.txt"
			return s
		},
		"recipe path":  func() Spec { s := base(); s.DockerfilePath = "Dockerfile"; return s },
		"architecture": func() Spec { s := base(); s.Platform = "linux/arm64"; return s },
		"recipe visible to copy": func() Spec {
			s := base()
			s.RecipeVisibleToCopy = true
			s.Files = append(s.Files, file("Dockerfile", ModeRegular, recipe))
			return s
		},
	}
	seen := map[string]string{want: "base"}
	for name, mk := range differ {
		got := keyOf(t, mk(), nil)
		if prev, ok := seen[got]; ok {
			t.Errorf("%s has the key of %s", name, prev)
		}
		seen[got] = name
	}

	moved := keyOf(t, base(), func(w *world) { w.resolver.add("docker.io/library/alpine:3", "alpine-next", amd64) })
	if moved == want {
		t.Error("a moved tag of a source left the key unchanged")
	}
	rebased := keyOf(t, base(), func(w *world) {
		w.resolver.add(baseRef, "base-1b", amd64)
		w.approve("1b", "base-1b", amd64)
	})
	if rebased == want {
		t.Error("a new base digest left the key unchanged")
	}
}

// specFrom is Kitchen's path: filter the selected names, then read only the kept bodies from repo.
func specFrom(t *testing.T, repo map[string]string, selected []string, rules string) Spec {
	t.Helper()
	f, err := Filter(FilterInput{Recipe: "Dockerfile", Paths: selected, Rules: rules})
	if err != nil {
		t.Fatal(err)
	}
	s := spec(repo["Dockerfile"])
	s.DockerfilePath = "Dockerfile"
	s.RecipeVisibleToCopy = f.RecipeVisibleToCopy
	for _, p := range f.Kept {
		s.Files = append(s.Files, file(p, ModeRegular, repo[p]))
	}
	return s
}

func TestIgnoredEditsLeaveTheKey(t *testing.T) {
	recipe := "FROM sandcastle/kitchen-base:1\nCOPY . /src/\n"
	selected := []string{"Dockerfile", "packages.txt", "secret.txt", "notes/a.md"}
	rules := "secret.txt\nnotes/\n"
	repo := func(edit func(map[string]string)) map[string]string {
		r := map[string]string{"Dockerfile": recipe, "packages.txt": "hello\n", "secret.txt": "s1", "notes/a.md": "n1", "README.md": "r1"}
		if edit != nil {
			edit(r)
		}
		return r
	}
	want := keyOf(t, specFrom(t, repo(nil), selected, rules), nil)
	for name, edit := range map[string]func(map[string]string){
		"ignored file":    func(r map[string]string) { r["secret.txt"] = "s2" },
		"ignored dir":     func(r map[string]string) { r["notes/a.md"] = "n2" },
		"unselected file": func(r map[string]string) { r["README.md"] = "r2" },
	} {
		if got := keyOf(t, specFrom(t, repo(edit), selected, rules), nil); got != want {
			t.Errorf("an edit to the %s changed the key", name)
		}
	}
	if got := keyOf(t, specFrom(t, repo(func(r map[string]string) { r["packages.txt"] = "bye\n" }), selected, rules), nil); got == want {
		t.Error("an edit to a kept file left the key")
	}
	if got := keyOf(t, specFrom(t, repo(nil), selected, rules+"Dockerfile\n"), nil); got == want {
		t.Error("ignoring the recipe for COPY left the key")
	}
}

func TestContractAndFrontendAreInTheKey(t *testing.T) {
	in := KeyInput{RecipePath: "Dockerfile", RecipeSHA256: RecipeSHA256([]byte(simple)), Context: []ContextEntry{}, Platform: amd64, ContractVersion: 1, Frontend: Frontend}
	k := BuildKey(in)
	in.ContractVersion = 2
	if BuildKey(in) == k {
		t.Error("packaging revision is not in the key")
	}
	in.ContractVersion = 1
	in.Frontend = "dockerfile.v0@other"
	if BuildKey(in) == k {
		t.Error("frontend is not in the key")
	}
}

func TestSpecIsCheckedAtTheBoundary(t *testing.T) {
	w := newWorld()
	cases := map[string]func(*Spec){
		"traversal":          func(s *Spec) { s.Files = []File{file("../x", ModeRegular, "")} },
		"absolute":           func(s *Spec) { s.Files = []File{file("/etc/passwd", ModeRegular, "")} },
		"git":                func(s *Spec) { s.Files = []File{file("a/.git/config", ModeRegular, "")} },
		"url":                func(s *Spec) { s.Files = []File{file("https://x/y", ModeRegular, "")} },
		"glob":               func(s *Spec) { s.Files = []File{file("*.txt", ModeRegular, "")} },
		"symlink mode":       func(s *Spec) { s.Files = []File{file("l", "120000", "x")} },
		"size mismatch":      func(s *Spec) { s.Files = []File{{Path: "a", Mode: ModeRegular, Size: 9, Bytes: []byte("a")}} },
		"duplicate":          func(s *Spec) { s.Files = []File{file("a", ModeRegular, ""), file("a", ModeRegular, "")} },
		"recipe path":        func(s *Spec) { s.DockerfilePath = "../Dockerfile" },
		"platform":           func(s *Spec) { s.Platform = "linux/riscv64" },
		"visible but absent": func(s *Spec) { s.RecipeVisibleToCopy = true },
		"recipe bytes differ": func(s *Spec) {
			s.RecipeVisibleToCopy = true
			s.Files = []File{file("Dockerfile", ModeRegular, "FROM other\n")}
		},
	}
	for name, change := range cases {
		t.Run(name, func(t *testing.T) {
			s := spec(simple)
			change(&s)
			_, err := MakePlan(t.Context(), s, w.env())
			var inv *InvalidSpec
			if !errors.As(err, &inv) {
				t.Fatalf("err = %v, want *InvalidSpec", err)
			}
		})
	}
	if w.resolver.total() != 0 {
		t.Fatal("an invalid spec asked a registry")
	}
}

func TestCheckRefusesAPlanForOtherInputs(t *testing.T) {
	w := newWorld()
	s := spec(simple, file("packages.txt", ModeRegular, "hello\n"))
	p := w.plan(t, s)
	other := spec(simple, file("packages.txt", ModeRegular, "changed\n"))
	if err := p.Check(other); err == nil {
		t.Fatal("a plan passed for other bytes")
	}
	forged := p
	forged.Sources = append([]Source(nil), p.Sources...)
	forged.Sources[0].Digest = fakeDigest("forged")
	if err := forged.Check(s); err == nil {
		t.Fatal("a plan with a changed digest passed")
	}
	stale := p
	stale.Frontend = "dockerfile.v0@old"
	if err := stale.Check(s); err == nil {
		t.Fatal("a plan from another frontend passed")
	}
}

func TestWriteContextHoldsOnlyTheFiles(t *testing.T) {
	var buf bytes.Buffer
	files := []File{file("z/b", ModeExecutable, "b"), file("a", ModeRegular, "a"), file("z/a", ModeRegular, "za")}
	if err := WriteContext(&buf, files); err != nil {
		t.Fatal(err)
	}
	var got []string
	tr := tar.NewReader(&buf)
	for {
		h, err := tr.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatal(err)
		}
		got = append(got, h.Name+" "+map[bool]string{true: "x", false: "-"}[h.Mode&0o111 != 0])
		if h.ModTime.Unix() != 0 || h.Uid != 0 {
			t.Fatalf("%s: time %v uid %d", h.Name, h.ModTime, h.Uid)
		}
	}
	if s := strings.Join(got, ","); s != "a -,z/ x,z/a -,z/b x" {
		t.Fatalf("tar entries %s", s)
	}
	var first, again bytes.Buffer
	_ = WriteContext(&first, files)
	if err := WriteContext(&again, []File{files[2], files[0], files[1]}); err != nil || !bytes.Equal(again.Bytes(), first.Bytes()) {
		t.Fatalf("the context tar depends on the input order (%v)", err)
	}
}

func TestPlatformArgsMatchTheTarget(t *testing.T) {
	if _, err := kitchenbase.ParsePlatform("linux/arm64"); err != nil {
		t.Fatal(err)
	}
	w := newWorld()
	w.resolver.add("docker.io/library/tool:arm64", "tool", arm64)
	s := spec("ARG A=$TARGETARCH\nFROM tool:${A} AS t\nFROM sandcastle/kitchen-base:1\n")
	s.Platform = "linux/arm64"
	w.plan(t, s)
}
