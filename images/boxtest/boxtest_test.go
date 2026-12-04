// Package boxtest runs the shell tests of the Kitchen's Box image (images/box and scripts/box-image.sh) under
// go test, so CI runs them with the rest. Nothing here is imported by the module.
package boxtest

import (
	"os/exec"
	"testing"
)

func runScript(t *testing.T, script string) {
	t.Helper()
	for _, tool := range []string{"bash", "python3", "git", "tar", "flock"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("%s not found on PATH; %s needs it", tool, script)
		}
	}
	out, err := exec.Command("bash", script).CombinedOutput()
	if err != nil {
		t.Fatalf("%s failed: %v\n%s", script, err, out)
	}
	t.Logf("%s\n%s", script, out)
}

func TestBoxScripts(t *testing.T) { runScript(t, "tools.sh") }

func TestBoxImageTasks(t *testing.T) { runScript(t, "image.sh") }
