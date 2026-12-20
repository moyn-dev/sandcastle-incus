// Package boxtest runs the shell tests of the Kitchen's Box image (images/box, scripts/box-image.sh and
// scripts/box-tools.sh) under go test, so CI runs them with the rest. Nothing here is imported by the module.
package boxtest

import (
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/agentskill"
)

// readInputs reads every file the scripts test. go test caches a result by the files the test opened, and a
// script run through bash opens nothing in this process, so without this an edited box.sh reuses a stale pass.
func readInputs(t *testing.T, script string) {
	t.Helper()
	paths := []string{script, "../../scripts/box-image.sh", "../../scripts/box-tools.sh", "../../kitchen-setup.toml"}
	err := filepath.WalkDir("../box", func(path string, d fs.DirEntry, err error) error {
		if err == nil && !d.IsDir() {
			paths = append(paths, path)
		}
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range paths {
		if _, err := os.ReadFile(path); err != nil {
			t.Fatal(err)
		}
	}
}

func runScript(t *testing.T, script string) {
	t.Helper()
	for _, tool := range []string{"bash", "python3", "git", "tar", "flock", "jq"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("%s not found on PATH; %s needs it", tool, script)
		}
	}
	readInputs(t, script)
	cmd := exec.Command("bash", script)
	// tools.sh checks the marker box.sh writes against the version sc computes for the same skill.
	cmd.Env = append(os.Environ(), "SC_SKILL_VERSION="+agentskill.Version())
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("%s failed: %v\n%s", script, err, out)
	}
	t.Logf("%s\n%s", script, out)
}

func TestBoxScripts(t *testing.T) { runScript(t, "tools.sh") }

func TestBoxImageTasks(t *testing.T) { runScript(t, "image.sh") }

// TestKitchenBaseRelease runs scripts/kitchen-base.sh against a Docker stand-in. The script builds the Go half of
// the release from internal/kitchenbase, so those sources are inputs of the result too.
func TestKitchenBaseRelease(t *testing.T) {
	for _, dir := range []string{"../kitchen-base", "../../internal/kitchenbase", "../../internal/machineimage"} {
		err := filepath.WalkDir(dir, func(path string, d fs.DirEntry, err error) error {
			if err == nil && !d.IsDir() {
				_, err = os.ReadFile(path)
			}
			return err
		})
		if err != nil {
			t.Fatal(err)
		}
	}
	if _, err := os.ReadFile("../../scripts/kitchen-base.sh"); err != nil {
		t.Fatal(err)
	}
	runScript(t, "kitchenbase.sh")
}

// TestToolBundle runs scripts/box-tools.sh against a fake mise and gh: lock completeness, the manifest and its
// signature, refused payload paths and immutable publication.
func TestToolBundle(t *testing.T) { runScript(t, "bundle.sh") }

// TestToolInstall runs images/box/install-bundle.sh against payloads built in the test: received, verified,
// switched and repaired offline for a login user made for the test.
func TestToolInstall(t *testing.T) { runScript(t, "install.sh") }
