package cli

import (
	"bytes"
	"context"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
)

type portCall struct {
	args []string
	env  []string
}

func portTestConfig(t *testing.T, output string) (commandConfig, *fakeResourceClient, *[]portCall, *bytes.Buffer) {
	t.Helper()
	config, fake, stdout, _ := hostCacheConfig(t)
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	remote := "port-test"
	incusDir := scconfig.RemoteIncusDir(remote)
	if err := os.MkdirAll(incusDir, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(incusDir, "config.yml"), []byte("remotes: {}\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	config.adminConfig.Remote = remote
	calls := &[]portCall{}
	config.incusRunner = func(_ context.Context, args []string, env []string, _ io.Reader, out io.Writer, _ io.Writer) error {
		*calls = append(*calls, portCall{args: append([]string(nil), args...), env: env})
		_, _ = io.WriteString(out, output)
		return nil
	}
	return config, fake, calls, stdout
}

func runPortCommand(config commandConfig, output outputFormat, args ...string) error {
	command := newPortCommand(config, &rootOptions{output: output})
	command.SetArgs(args)
	return command.Execute()
}

// The exact argv is the contract with the machine: ports validated, sorted and
// deduplicated before they reach the shell, in the machine's Incus project.
func TestPortVerbsRunTheirScriptOnTheMachine(t *testing.T) {
	for _, tc := range []struct {
		args   []string
		script string
		ports  []string
	}{
		{[]string{"open", "default:web", "8123", "3000", "8123"}, portOpenScript, []string{"3000", "8123"}},
		{[]string{"close", "default:web", "8123"}, portCloseScript, []string{"8123"}},
		{[]string{"list", "default:web"}, portListScript, nil},
	} {
		config, _, calls, stdout := portTestConfig(t, "8123\n3000\n")
		if err := runPortCommand(config, outputText, tc.args...); err != nil {
			t.Fatalf("%v: %v", tc.args, err)
		}
		if len(*calls) != 1 {
			t.Fatalf("%v: calls = %v", tc.args, *calls)
		}
		want := append([]string{"exec", "web", "--", "sh", "-ceu", tc.script, "sh"}, tc.ports...)
		if !slices.Equal((*calls)[0].args, want) {
			t.Fatalf("%v: argv = %q\nwant %q", tc.args, (*calls)[0].args, want)
		}
		for _, env := range []string{"INCUS_PROJECT=sc2-thies-default", "INCUS_REMOTE=port-test", "INCUS_CONF=" + scconfig.RemoteIncusDir("port-test")} {
			if !slices.Contains((*calls)[0].env, env) {
				t.Fatalf("%v: env lacks %s", tc.args, env)
			}
		}
		if stdout.String() != "default:web: open ports 3000 8123\n" {
			t.Fatalf("%v: stdout = %q", tc.args, stdout.String())
		}
	}
}

func TestPortRefusesBadPortsAndStoppedMachinesBeforeTouchingTheMachine(t *testing.T) {
	for _, args := range [][]string{
		{"open", "default:web", "0"},
		{"open", "default:web", "65536"},
		{"close", "default:web", "http"},
		{"open", "default:web"},
	} {
		config, _, calls, _ := portTestConfig(t, "")
		if err := runPortCommand(config, outputText, args...); err == nil || len(*calls) != 0 {
			t.Fatalf("%v: err = %v, calls = %v", args, err, *calls)
		}
	}
	config, fake, calls, _ := portTestConfig(t, "")
	fake.result.Machines[0].Running = false
	err := runPortCommand(config, outputText, "open", "default:web", "8123")
	if err == nil || !strings.Contains(err.Error(), "is stopped; start it with: sc start default:web") || len(*calls) != 0 {
		t.Fatalf("stopped: err = %v, calls = %v", err, *calls)
	}
}

func TestPortListJSONAndEmptyList(t *testing.T) {
	config, _, _, stdout := portTestConfig(t, "")
	if err := runPortCommand(config, outputJSON, "ls", "default:web"); err != nil {
		t.Fatal(err)
	}
	if got := stdout.String(); got != "{\n  \"machine\": \"default:web\",\n  \"openPorts\": []\n}\n" {
		t.Fatalf("json = %q", got)
	}
}

// Numeric order, not ls order; files that are not a port open nothing.
func TestParseOpenList(t *testing.T) {
	got := parseOpenList("10000\n9000\nREADME\n08080\n443\n\n70000\n")
	if !slices.Equal(got, []int{443, 9000, 10000}) {
		t.Fatalf("parseOpenList = %v", got)
	}
}

// The scripts run for real against a scratch directory: open is idempotent and
// gives the file the directory's owner, close of an unopened port succeeds,
// and each prints the list it leaves.
func TestPortScriptsAgainstARealDirectory(t *testing.T) {
	if _, err := exec.LookPath("sh"); err != nil {
		t.Skip("no sh")
	}
	dir := filepath.Join(t.TempDir(), "ports.d")
	run := func(script string, ports ...string) string {
		t.Helper()
		script = strings.ReplaceAll(script, sidecarroute.PortsDir, dir)
		out, err := exec.Command("sh", append([]string{"-ceu", script, "sh"}, ports...)...).CombinedOutput()
		if err != nil {
			t.Fatalf("script failed: %v\n%s", err, out)
		}
		return string(out)
	}
	if got := run(portListScript); got != "" {
		t.Fatalf("list of a missing directory = %q", got)
	}
	if got := run(portCloseScript, "3000"); got != "" {
		t.Fatalf("close on a missing directory = %q", got)
	}
	if got := run(portOpenScript, "3000", "8123"); got != "3000\n8123\n" {
		t.Fatalf("open = %q", got)
	}
	if got := run(portOpenScript, "8123"); got != "3000\n8123\n" {
		t.Fatalf("open again = %q", got)
	}
	if got := run(portCloseScript, "3000", "4000"); got != "8123\n" {
		t.Fatalf("close = %q", got)
	}
	if got := run(portListScript); got != "8123\n" {
		t.Fatalf("list = %q", got)
	}
}
