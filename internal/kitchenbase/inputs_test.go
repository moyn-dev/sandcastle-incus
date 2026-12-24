package kitchenbase

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// copyBase copies the real images/kitchen-base beside an images/box, as the repository lays them out.
func copyBase(t *testing.T) (base, box string) {
	t.Helper()
	root := t.TempDir()
	base, box = filepath.Join(root, "kitchen-base"), filepath.Join(root, "box")
	for _, d := range []string{base, box} {
		if err := os.MkdirAll(d, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	entries, err := os.ReadDir("../../images/kitchen-base")
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range entries {
		body, err := os.ReadFile(filepath.Join("../../images/kitchen-base", e.Name()))
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(base, e.Name()), body, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(box, "mise.toml"), []byte("[tools]\nclaude = \"latest\"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	return base, box
}

func key(t *testing.T, dir string, p Platform) string {
	t.Helper()
	k, err := InputKey(dir, p)
	if err != nil {
		t.Fatal(err)
	}
	return k
}

func appendTo(t *testing.T, path, text string) {
	t.Helper()
	f, err := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	if _, err := f.WriteString(text); err != nil {
		t.Fatal(err)
	}
}

func TestInputKeyFollowsTheBaseAlone(t *testing.T) {
	amd, _ := ParsePlatform("linux/amd64")
	arm, _ := ParsePlatform("linux/arm64")
	base, box := copyBase(t)
	amd0, arm0 := key(t, base, amd), key(t, base, arm)
	if amd0 == arm0 {
		t.Fatal("the platforms share an input key")
	}

	appendTo(t, filepath.Join(box, "mise.toml"), "codex = \"latest\"\n")
	if got := key(t, base, amd); got != amd0 {
		t.Errorf("a tool of images/box/mise.toml changed the input key: %s, was %s", got, amd0)
	}

	// The upstream pin of one platform is that platform's input alone.
	up := filepath.Join(base, UpstreamFile)
	body, _ := os.ReadFile(up)
	moved := strings.Replace(string(body), "342e1ed93443c2aa3cc044a6aea80973526c163f0944115564890a18de7d2ace", strings.Repeat("1", 64), 1)
	if moved == string(body) {
		t.Fatal("the arm64 pin is not in images/kitchen-base/upstream")
	}
	if err := os.WriteFile(up, []byte(moved), 0o644); err != nil {
		t.Fatal(err)
	}
	if got := key(t, base, amd); got != amd0 {
		t.Errorf("the arm64 pin changed the amd64 key")
	}
	if got := key(t, base, arm); got == arm0 {
		t.Errorf("the arm64 pin left the arm64 key")
	}

	appendTo(t, filepath.Join(base, "bootstrap.sh"), "# a change\n")
	if got := key(t, base, amd); got == amd0 {
		t.Errorf("a bootstrap.sh change left the input key")
	}
}

func TestUpstreamIsPinnedByPlatformDigest(t *testing.T) {
	for _, s := range []string{"linux/amd64", "linux/arm64"} {
		p, _ := ParsePlatform(s)
		ref, err := Upstream("../../images/kitchen-base", p)
		if err != nil {
			t.Fatal(err)
		}
		if !strings.HasPrefix(ref, "ubuntu:26.04@sha256:") {
			t.Errorf("%s: upstream %s", s, ref)
		}
	}
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, UpstreamFile), []byte("linux/amd64 ubuntu:26.04\n"), 0o644)
	p, _ := ParsePlatform("linux/amd64")
	if _, err := Upstream(dir, p); err == nil || !strings.Contains(err.Error(), "not pinned by digest") {
		t.Errorf("a tag alone: %v", err)
	}
}

func TestPlatformMapping(t *testing.T) {
	for in, want := range map[string]string{"linux/amd64": "x86_64", "linux/arm64": "aarch64", "linux/arm64/v8": "aarch64"} {
		p, err := ParsePlatform(in)
		if err != nil {
			t.Fatal(err)
		}
		arch, err := p.Arch()
		if err != nil || string(arch) != want {
			t.Errorf("%s: %s %v, want %s", in, arch, err, want)
		}
	}
	if p, _ := ParsePlatform("linux/arm64"); p.String() != "linux/arm64/v8" {
		t.Errorf("arm64 is recorded as %s", p)
	}
	for _, bad := range []string{"linux/arm/v7", "linux/riscv64", "windows/amd64", "amd64"} {
		if _, err := ParsePlatform(bad); err == nil {
			t.Errorf("%s was accepted", bad)
		}
	}
}

// The Dockerfile's label and the Go contract are one number.
func TestDockerfileLabelIsTheContract(t *testing.T) {
	body, err := os.ReadFile("../../images/kitchen-base/Dockerfile")
	if err != nil {
		t.Fatal(err)
	}
	want := fmt.Sprintf("%s=\"%d\"", ContractLabel, machineimage.ContractVersion)
	if !strings.Contains(string(body), want) {
		t.Errorf("the Dockerfile has no %s", want)
	}
}
