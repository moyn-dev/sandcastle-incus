package cli

import (
	"context"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// portDefaultConfig is portTestConfig whose fake Incus stores the default
// port key: config get prints it, config set and unset change it, exec
// prints openList.
func portDefaultConfig(t *testing.T, stored, openList string) (commandConfig, *fakeResourceClient, *[]portCall, *string, *strings.Builder) {
	t.Helper()
	config, fake, calls, _ := portTestConfig(t, "")
	key := stored
	stdout := &strings.Builder{}
	config.stdout = stdout
	config.incusRunner = func(_ context.Context, args []string, env []string, _ io.Reader, out io.Writer, _ io.Writer) error {
		*calls = append(*calls, portCall{args: append([]string(nil), args...), env: env})
		switch args[0] + " " + args[1] {
		case "config get":
			_, _ = io.WriteString(out, key+"\n")
		case "config set":
			key = strings.TrimPrefix(args[3], meta.KeyV2DefaultPort+"=")
		case "config unset":
			key = ""
		default:
			_, _ = io.WriteString(out, openList)
		}
		return nil
	}
	return config, fake, calls, &key, stdout
}

func callVerbs(calls []portCall) []string {
	var verbs []string
	for _, c := range calls {
		verbs = append(verbs, strings.Join(c.args[:2], " "))
	}
	return verbs
}

func TestPortDefaultPrintsTheStoredPort(t *testing.T) {
	for _, tc := range []struct{ stored, want string }{
		{"3773", "default:web: default port 3773\n"},
		{"", "default:web: default port 3000 (Sandcastle's default)\n"},
	} {
		config, fake, calls, _, stdout := portDefaultConfig(t, tc.stored, "")
		fake.result.Machines[0].Running = false
		if err := runPortCommand(config, outputText, "default", "default:web"); err != nil {
			t.Fatal(err)
		}
		if stdout.String() != tc.want {
			t.Fatalf("stored %q: stdout = %q", tc.stored, stdout.String())
		}
		if !slices.Equal(callVerbs(*calls), []string{"config get"}) {
			t.Fatalf("stored %q: a read changed something: %v", tc.stored, callVerbs(*calls))
		}
	}
}

// The old Box's update: the port is opened on the Machine before the key
// moves the sidecar's route to it, the file follows the key, and a second run
// stores nothing again.
func TestPortDefaultOpensThePortThenStoresIt(t *testing.T) {
	config, _, calls, key, stdout := portDefaultConfig(t, "", "3000\n3773\n")
	if err := runPortCommand(config, outputText, "default", "default:web", "3773"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(callVerbs(*calls), []string{"config get", "exec web", "config set", "exec web"}) {
		t.Fatalf("calls = %v", callVerbs(*calls))
	}
	if want := []string{"exec", "web", "--", "sh", "-ceu", portOpenScript, "sh", "3773"}; !slices.Equal((*calls)[1].args, want) {
		t.Fatalf("open argv = %q", (*calls)[1].args)
	}
	if want := []string{"exec", "web", "--", "sh", "-ceu", portDefaultFileScript, "sh", "3773"}; !slices.Equal((*calls)[3].args, want) {
		t.Fatalf("file argv = %q", (*calls)[3].args)
	}
	if *key != "3773" || !slices.Contains((*calls)[2].env, "INCUS_PROJECT=sc2-thies-default") {
		t.Fatalf("key = %q, the set ran outside the machine's project", *key)
	}
	if want := "default:web: default port 3773\ndefault:web: open ports 3000 3773\n"; stdout.String() != want {
		t.Fatalf("stdout = %q", stdout.String())
	}
	*calls = nil
	if err := runPortCommand(config, outputText, "default", "default:web", "3773"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(callVerbs(*calls), []string{"config get", "exec web", "exec web"}) {
		t.Fatalf("second run: calls = %v", callVerbs(*calls))
	}
}

// box.sh removes the router when the file names T3's port and the key is
// missing, so a failed open or a failed key write must leave no file behind.
func TestPortDefaultWritesNoFileWhenOpenOrStoreFails(t *testing.T) {
	for _, failing := range []string{"exec web", "config set"} {
		config, _, calls, key, _ := portDefaultConfig(t, "", "3000\n")
		inner := config.incusRunner
		config.incusRunner = func(ctx context.Context, args []string, env []string, in io.Reader, out io.Writer, errw io.Writer) error {
			if strings.Join(args[:2], " ") == failing {
				*calls = append(*calls, portCall{args: append([]string(nil), args...), env: env})
				return errors.New("boom")
			}
			return inner(ctx, args, env, in, out, errw)
		}
		if err := runPortCommand(config, outputText, "default", "default:web", "3773"); err == nil {
			t.Fatalf("%s failed but the command succeeded", failing)
		}
		for _, c := range *calls {
			if slices.Contains(c.args, portDefaultFileScript) {
				t.Fatalf("%s failed but the file was written: %v", failing, callVerbs(*calls))
			}
		}
		if failing == "exec web" && *key != "" {
			t.Fatalf("the open failed but the key was stored: %q", *key)
		}
	}
}

func TestPortDefaultResetGoesBackToSandcastlesDefault(t *testing.T) {
	config, _, calls, key, stdout := portDefaultConfig(t, "3773", "3000\n3773\n")
	if err := runPortCommand(config, outputJSON, "default", "default:web", "default"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(callVerbs(*calls), []string{"config get", "exec web", "exec web", "config unset"}) || *key != "" {
		t.Fatalf("calls = %v, key = %q", callVerbs(*calls), *key)
	}
	if got := (*calls)[1].args[5:]; !slices.Equal(got, []string{portDefaultFileScript, "sh", "-"}) {
		t.Fatalf("first exec = %q: the file goes before the key", got)
	}
	if got := (*calls)[2].args[5:]; !slices.Equal(got, []string{portOpenScript, "sh", "3000"}) {
		t.Fatalf("second exec = %q: 3000 opens", got)
	}
	want := "{\n  \"machine\": \"default:web\",\n  \"defaultPort\": 3000,\n  \"stamped\": false,\n  \"openPorts\": [\n    3000,\n    3773\n  ]\n}\n"
	if stdout.String() != want {
		t.Fatalf("json = %q", stdout.String())
	}
	*calls = nil
	if err := runPortCommand(config, outputText, "default", "default:web", "default"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(callVerbs(*calls), []string{"config get", "exec web", "exec web"}) {
		t.Fatalf("second reset: calls = %v", callVerbs(*calls))
	}
}

func TestPortDefaultRefusesBadPortsAndStoppedMachinesBeforeTouchingTheMachine(t *testing.T) {
	for _, args := range [][]string{
		{"default", "default:web", "0"},
		{"default", "default:web", "http"},
		{"default", "default:web", "3773", "8000"},
	} {
		config, _, calls, _, _ := portDefaultConfig(t, "", "")
		if err := runPortCommand(config, outputText, args...); err == nil || len(*calls) != 0 {
			t.Fatalf("%v: err = %v, calls = %v", args, err, callVerbs(*calls))
		}
	}
	config, fake, calls, _, _ := portDefaultConfig(t, "", "")
	fake.result.Machines[0].Running = false
	err := runPortCommand(config, outputText, "default", "default:web", "3773")
	if err == nil || !strings.Contains(err.Error(), "is stopped; start it with: sc start default:web") || len(*calls) != 0 {
		t.Fatalf("stopped: err = %v, calls = %v", err, callVerbs(*calls))
	}
}

// The script for real: it writes the fallback forwarder-setup reads, opens the
// port beside the ones open already, and "-" removes the file.
func TestPortDefaultScriptAgainstARealDirectory(t *testing.T) {
	if _, err := exec.LookPath("sh"); err != nil {
		t.Skip("no sh")
	}
	root := t.TempDir()
	dir := filepath.Join(root, "ports.d")
	file := filepath.Join(root, "sandcastle", "default-port")
	unit := filepath.Join(root, tenant.ForwarderUnitName)
	if err := os.WriteFile(unit, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "3000"), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	open := strings.NewReplacer(sidecarroute.PortsDir, dir, forwarderUnitPath, unit).Replace(portOpenScript)
	write := strings.NewReplacer(tenant.DefaultPortPath, file).Replace(portDefaultFileScript)
	run := func(script string, args ...string) string {
		t.Helper()
		out, err := exec.Command("sh", append([]string{"-ceu", script, "sh"}, args...)...).CombinedOutput()
		if err != nil {
			t.Fatalf("script %v failed: %v\n%s", args, err, out)
		}
		return string(out)
	}
	for range 2 {
		if got := run(open, "3773"); got != "3000\n3773\n" {
			t.Fatalf("open = %q", got)
		}
		run(write, "3773")
		if got, _ := os.ReadFile(file); string(got) != "3773\n" {
			t.Fatalf("default-port = %q", got)
		}
	}
	run(write, "-")
	if _, err := os.Stat(file); !os.IsNotExist(err) {
		t.Fatalf("reset left %s: %v", file, err)
	}
}

// Moving an existing default removes the file before the key changes, so a
// failure in between never leaves the file naming the old port.
func TestPortDefaultChangingThePortRemovesTheOldFileFirst(t *testing.T) {
	config, _, calls, key, _ := portDefaultConfig(t, "3773", "3000\n3773\n")
	if err := runPortCommand(config, outputText, "default", "default:web", "3000"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(callVerbs(*calls), []string{"config get", "exec web", "exec web", "config set", "exec web"}) || *key != "3000" {
		t.Fatalf("calls = %v, key = %q", callVerbs(*calls), *key)
	}
	if got := (*calls)[2].args[5:]; !slices.Equal(got, []string{portDefaultFileScript, "sh", "-"}) {
		t.Fatalf("before the key: %q, want the old file removed", got)
	}
}

// A stored value that is not a port is still unset by a reset.
func TestPortDefaultResetUnsetsAValueThatIsNotAPort(t *testing.T) {
	config, _, calls, key, _ := portDefaultConfig(t, "junk", "3000\n")
	if err := runPortCommand(config, outputText, "default", "default:web", "default"); err != nil {
		t.Fatal(err)
	}
	if !slices.Contains(callVerbs(*calls), "config unset") || *key != "" {
		t.Fatalf("calls = %v, key = %q", callVerbs(*calls), *key)
	}
}
