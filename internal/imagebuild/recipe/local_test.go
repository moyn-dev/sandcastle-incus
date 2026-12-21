package recipe

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func writeTree(t *testing.T, files map[string]string) string {
	dir := t.TempDir()
	for p, body := range files {
		full := filepath.Join(dir, p)
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		mode := os.FileMode(0o644)
		if strings.HasSuffix(p, ".sh") {
			mode = 0o755
		}
		if err := os.WriteFile(full, []byte(body), mode); err != nil {
			t.Fatal(err)
		}
	}
	return dir
}

func TestLocalSpecReadsOnlyKeptSelectedFiles(t *testing.T) {
	dir := writeTree(t, map[string]string{
		".kitchen/Dockerfile":              simple,
		".kitchen/Dockerfile.dockerignore": "ignored.txt\n",
		".kitchen/.dockerignore":           "packages.txt\n", // shadowed by the Dockerfile's own ignore file
		".kitchen/packages.txt":            "hello\n",
		".kitchen/setup.sh":                "#!/bin/sh\n",
		".kitchen/ignored.txt":             "no",
		".kitchen/sentinel":                "never selected",
	})
	s, fr, err := LocalSpec(dir, ".kitchen/Dockerfile", []string{"packages.txt", "setup.sh", "ignored.txt"}, "linux/amd64")
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, f := range s.Files {
		got = append(got, f.Path+":"+f.Mode)
	}
	if strings.Join(got, ",") != "Dockerfile:100644,packages.txt:100644,setup.sh:100755" || !s.RecipeVisibleToCopy {
		t.Fatalf("files %v, visible %v", got, s.RecipeVisibleToCopy)
	}
	if strings.Join(fr.Ignored, ",") != "ignored.txt" {
		t.Fatalf("ignored %v", fr.Ignored)
	}
	if _, err := s.Validate(); err != nil {
		t.Fatal(err)
	}
}

func TestLocalSpecRefusesSymlinks(t *testing.T) {
	dir := writeTree(t, map[string]string{"Dockerfile": simple, "real/packages.txt": "x"})
	if err := os.Symlink(filepath.Join(dir, "real"), filepath.Join(dir, "link")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("/etc/passwd", filepath.Join(dir, "passwd")); err != nil {
		t.Fatal(err)
	}
	for _, f := range []string{"link/packages.txt", "passwd", "real"} {
		_, _, err := LocalSpec(dir, "Dockerfile", []string{f}, "linux/amd64")
		var inv *InvalidSpec
		if !errors.As(err, &inv) {
			t.Errorf("%s: err = %v, want *InvalidSpec", f, err)
		}
	}
}
