package e2e

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// The e2e target guard (#497, scripts/e2e-target.sh). A stub sc stands in for
// a client whose default remote is the production install "thies": it lists
// that remote as current unless SANDCASTLE_REMOTE pins another, and records
// the remote every call ran against.

const stubScListing = `case "$1" in
  remote)
    current="${SANDCASTLE_REMOTE:-thies}"
    echo "/"
    echo "selected by config.yml"
    echo "   REMOTE  PROJECT  AUTH HOSTNAME"
    for row in "thies default auth.gutemine.example" ` + `${STUB_ENROLLED:+"kitchen-e2e default auth.e2e.example"}; do
      set -- $row
      if [ "$1" = "$current" ]; then echo "*  $row"; else echo "   $row"; fi
    done
    ;;
  *) exit 1 ;;
esac`

type guardedScript struct {
	name   string
	script string
	env    []string
}

var guardedScripts = []guardedScript{
	{"pdz", "e2e-pdz.sh", nil},
	{"publications", "e2e-machine-publications.sh", []string{"SANDCASTLE_E2E_MACHINE_PUBLICATIONS=1", "SANDCASTLE_E2E_SIMULATED_GITHUB=1"}},
	{"kitchen-hostnames", "e2e-kitchen-hostnames.sh", []string{"KITCHEN_E2E_LAUNCH_DOMAIN=boxes.example.test"}},
}

// runGuarded runs a guarded script with the stub sc, the gate variables set
// and every SANDCASTLE_* variable of the caller removed, then the extra env.
func runGuarded(t *testing.T, script guardedScript, extra ...string) (output string, exitCode int, calls []string) {
	t.Helper()
	for _, tool := range []string{"bash", "awk"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("%s is not on PATH", tool)
		}
	}
	dir := t.TempDir()
	log := filepath.Join(dir, "calls")
	stub := "#!/usr/bin/env bash\necho \"remote=${SANDCASTLE_REMOTE:-} args=$*\" >> " + log + "\n" + stubScListing + "\n"
	if err := os.WriteFile(filepath.Join(dir, "sc"), []byte(stub), 0o755); err != nil {
		t.Fatal(err)
	}
	for _, tool := range []string{"dig", "openssl", "curl", "jq", "sha256sum", "timeout"} {
		if _, err := exec.LookPath(tool); err != nil {
			if err := os.WriteFile(filepath.Join(dir, tool), []byte("#!/bin/sh\nexit 1\n"), 0o755); err != nil {
				t.Fatal(err)
			}
		}
	}
	var env []string
	for _, kv := range os.Environ() {
		if !strings.HasPrefix(kv, "SANDCASTLE_") && !strings.HasPrefix(kv, "PATH=") {
			env = append(env, kv)
		}
	}
	env = append(env,
		"PATH="+dir+string(os.PathListSeparator)+os.Getenv("PATH"),
		"HOME="+dir,
		"SANDCASTLE_E2E=1",
		"SANDCASTLE_E2E_CLOUDFLARE_TOKEN=token",
		"SANDCASTLE_E2E_PUBLIC_DNS_ZONE=example.test",
		"SANDCASTLE_E2E_SANDCASTLE_BIN="+filepath.Join(dir, "sc"),
	)
	env = append(append(env, script.env...), extra...)
	command := exec.Command("bash", filepath.Join("..", "..", "scripts", script.script))
	command.Env = env
	out, err := command.CombinedOutput()
	exitCode = 0
	if exitErr, ok := err.(*exec.ExitError); ok {
		exitCode = exitErr.ExitCode()
	} else if err != nil {
		t.Fatal(err)
	}
	if recorded, err := os.ReadFile(log); err == nil {
		calls = strings.Split(strings.TrimSpace(string(recorded)), "\n")
	}
	return string(out), exitCode, calls
}

func TestE2ETargetGuardRefusesTheDefaultRemote(t *testing.T) {
	for _, script := range guardedScripts {
		t.Run(script.name, func(t *testing.T) {
			out, code, calls := runGuarded(t, script)
			if code != 2 || !strings.Contains(out, "Set SANDCASTLE_E2E_REMOTE") {
				t.Fatalf("exit %d, want 2 and a refusal naming SANDCASTLE_E2E_REMOTE:\n%s", code, out)
			}
			if len(calls) != 0 {
				t.Fatalf("sc ran before the refusal: %q", calls)
			}
		})
	}
}

func TestE2ETargetGuardRefusesAProductionLookingRemote(t *testing.T) {
	for _, script := range guardedScripts {
		t.Run(script.name, func(t *testing.T) {
			out, code, calls := runGuarded(t, script, "SANDCASTLE_E2E_REMOTE=thies")
			if code != 2 || !strings.Contains(out, "does not carry the e2e mark") {
				t.Fatalf("exit %d, want 2 and the e2e-mark refusal:\n%s", code, out)
			}
			if len(calls) != 0 {
				t.Fatalf("sc ran before the refusal: %q", calls)
			}
		})
	}
}

func TestE2ETargetGuardRefusesAnUnenrolledTestRemote(t *testing.T) {
	out, code, calls := runGuarded(t, guardedScripts[0], "SANDCASTLE_E2E_REMOTE=kitchen-e2e")
	if code != 2 || !strings.Contains(out, "enrolled install with an Auth Hostname") {
		t.Fatalf("exit %d, want 2 and the enrolment refusal:\n%s", code, out)
	}
	if len(calls) != 1 || !strings.Contains(calls[0], "args=remote list --long") {
		t.Fatalf("sc calls = %q, want only the offline remote list", calls)
	}
}

func TestE2ETargetGuardPinsEveryScCallToTheTestRemote(t *testing.T) {
	for _, script := range guardedScripts {
		t.Run(script.name, func(t *testing.T) {
			out, _, calls := runGuarded(t, script, "SANDCASTLE_E2E_REMOTE=kitchen-e2e", "SANDCASTLE_REMOTE=thies", "STUB_ENROLLED=1")
			if !strings.Contains(out, "e2e target: sc remote kitchen-e2e, Auth App auth.e2e.example") {
				t.Fatalf("the guard did not accept the enrolled test remote:\n%s", out)
			}
			if len(calls) < 2 {
				t.Fatalf("the script ran no sc command past the guard: %q\n%s", calls, out)
			}
			for _, call := range calls {
				if !strings.HasPrefix(call, "remote=kitchen-e2e ") {
					t.Fatalf("an sc call ran against another remote: %q", call)
				}
			}
		})
	}
}

func TestE2ETierPdzRefusesBeforeBuildingAnything(t *testing.T) {
	if _, err := exec.LookPath("bash"); err != nil {
		t.Skip("bash is not on PATH")
	}
	var env []string
	for _, kv := range os.Environ() {
		if !strings.HasPrefix(kv, "SANDCASTLE_") {
			env = append(env, kv)
		}
	}
	env = append(env,
		"SANDCASTLE_E2E=1",
		"SANDCASTLE_E2E_ENV_FILE="+filepath.Join(t.TempDir(), "absent"),
		"SANDCASTLE_E2E_CLOUDFLARE_TOKEN=token",
		"SANDCASTLE_E2E_PUBLIC_DNS_ZONE=example.test",
	)
	command := exec.Command("bash", filepath.Join("..", "..", "scripts", "e2e.sh"), "pdz")
	command.Env = env
	out, err := command.CombinedOutput()
	exitErr, ok := err.(*exec.ExitError)
	if !ok || exitErr.ExitCode() != 2 || !strings.Contains(string(out), "Set SANDCASTLE_E2E_REMOTE") {
		t.Fatalf("e2e.sh pdz = %v, want exit 2 naming SANDCASTLE_E2E_REMOTE:\n%s", err, out)
	}
	if strings.Contains(string(out), "go test") {
		t.Fatalf("the pdz tier started go test before refusing:\n%s", out)
	}
}
