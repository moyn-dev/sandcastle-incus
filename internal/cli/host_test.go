package cli

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func TestParseHostReference(t *testing.T) {
	for _, tc := range []struct {
		input string
		want  hostReference
		err   string
	}{
		{input: "web", want: hostReference{kind: hostByMachine, machine: "web"}},
		{input: "proj:web", want: hostReference{kind: hostByMachine, machine: "proj:web"}},
		{input: "gute:proj:web", want: hostReference{kind: hostByMachine, machine: "gute:proj:web"}},
		{input: "gute.moyn.dev:proj:web", want: hostReference{kind: hostByMachine, machine: "gute.moyn.dev:proj:web"}},
		{input: "/gute.moyn.dev/thies/proj/web", want: hostReference{kind: hostByMachine, machine: "/gute.moyn.dev/thies/proj/web"}},
		{input: "Web.D.Example.", want: hostReference{kind: hostByName, name: "web.d.example"}},
		{input: "8123-web.d.example", want: hostReference{kind: hostByName, name: "8123-web.d.example"}},
		{input: "https://Web.d.example:8123/path?q=1", want: hostReference{kind: hostByName, name: "web.d.example", port: 8123, url: "https://Web.d.example:8123/path?q=1"}},
		{input: "http://admin-web.d.example/", want: hostReference{kind: hostByName, name: "admin-web.d.example", url: "http://admin-web.d.example/"}},
		{input: "", err: "required"},
		{input: "ftp://web.d.example", err: "only http and https"},
		{input: "https://web.d.example:0/", err: "invalid port"},
		{input: "https://:8123/", err: "has no host"},
	} {
		got, err := parseHostReference(tc.input)
		if tc.err != "" {
			if err == nil || !strings.Contains(err.Error(), tc.err) {
				t.Errorf("parseHostReference(%q) error = %v, want %q", tc.input, err, tc.err)
			}
			continue
		}
		if err != nil || got != tc.want {
			t.Errorf("parseHostReference(%q) = %+v, %v; want %+v", tc.input, got, err, tc.want)
		}
	}
}

func hostTestSummary() tenant.Summary {
	return tenant.Summary{Tenant: "thies", DNSSuffix: "thies", UnixUser: "thies", InfraProject: "sc2-thies",
		Projects: []meta.Project{{Name: "default", Domain: "d.example"}, {Name: "api"}}}
}

func hostTestMachines() []meta.Machine {
	return []meta.Machine{
		{Project: "default", Name: "web", PrivateIP: "10.131.0.17", Running: true, DefaultPort: 9000,
			PublicHostnames: []string{"admin-web.d.example", "web.d.example"}},
		{Project: "api", Name: "app", PrivateIP: "10.131.0.18", Running: true,
			PublicHostnames: []string{"9000-app.tc42.uk"}},
	}
}

// Each row is a defect the matcher could have: port names accepted on an
// alias, a port outside 1-65535 accepted, an explicit name that merely looks
// like a port name misread as one, the private name not recognised.
func TestMatchHostName(t *testing.T) {
	summary, machines := hostTestSummary(), hostTestMachines()
	for _, tc := range []struct {
		name    string
		machine string
		port    int
		ok      bool
	}{
		{"web.d.example", "web", 0, true},
		{"admin-web.d.example", "web", 0, true},
		{"web.default.thies", "web", 0, true},
		{"8123-web.d.example", "web", 8123, true},
		{"8123-admin-web.d.example", "", 0, false},
		{"70000-web.d.example", "", 0, false},
		{"9000-app.tc42.uk", "app", 0, true},
		{"app.api.thies", "app", 0, true},
		{"nope.d.example", "", 0, false},
	} {
		got, ok := matchHostName(summary, machines, tc.name)
		if ok != tc.ok || got.machine.Name != tc.machine || got.port != tc.port {
			t.Errorf("matchHostName(%q) = %s port %d ok %v; want %s port %d ok %v", tc.name, got.machine.Name, got.port, ok, tc.machine, tc.port, tc.ok)
		}
	}
}

// A port name means the same to sc host as to the sidecar's proxy
// (sidecarroute.Routes.Decide): a port of 1 to 5 digits without a leading
// zero, 1 to 65535, and a first label of at most 63 characters. Each row runs
// through both.
func TestPortNameRuleMatchesTheProxy(t *testing.T) {
	summary := hostTestSummary()
	long := strings.Repeat("a", 59)
	machines := []meta.Machine{{Project: "default", Name: "web", Running: true}, {Project: "default", Name: long, Running: true}}
	routes := sidecarroute.NewRoutes(sidecarroute.Table{Routes: []sidecarroute.Route{
		{Name: "web.d.example", Machine: "web", Address: "10.0.0.10", Port: 3000, Derived: true},
		{Name: long + ".d.example", Machine: long, Address: "10.0.0.11", Port: 3000, Derived: true},
	}})
	for _, tc := range []struct {
		name string
		port int
	}{
		{"8123-web.d.example", 8123},
		{"1-web.d.example", 1},
		{"65535-web.d.example", 65535},
		{"08123-web.d.example", 0},
		{"0-web.d.example", 0},
		{"65536-web.d.example", 0},
		{"123456-web.d.example", 0},
		{"80-" + long + ".d.example", 80},
		{"8080-" + long + ".d.example", 0},
	} {
		got, ok := matchHostName(summary, machines, tc.name)
		if ok != (tc.port != 0) || got.port != tc.port {
			t.Errorf("matchHostName(%q) = port %d ok %v; want port %d", tc.name, got.port, ok, tc.port)
		}
		decision, reason := routes.Decide(tc.name)
		if (reason == "") != (tc.port != 0) || decision.Port != tc.port {
			t.Errorf("Decide(%q) = port %d reason %q; want port %d", tc.name, decision.Port, reason, tc.port)
		}
	}
}

func hostCacheConfig(t *testing.T) (commandConfig, *fakeResourceClient, *bytes.Buffer, string) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("HOME", home)
	var stdout bytes.Buffer
	fake := &fakeResourceClient{result: authapp.ResourceListResult{Tenant: hostTestSummary(), Machines: hostTestMachines()}}
	return commandConfig{
		adminConfig:   scconfig.Admin{Tenant: "thies", Project: "default"},
		authResources: fake,
		stdout:        &stdout,
		stderr:        &bytes.Buffer{},
	}, fake, &stdout, home
}

// The ADR-0038 sample, read from the cache: the alias resolves to its machine,
// every public name lists the machine's default port, and the lookup creates
// no SSH key (sc connect's key preparation would).
func TestHostByAliasPrintsWhereTheMachineIs(t *testing.T) {
	config, fake, stdout, home := hostCacheConfig(t)
	command := newHostCommand(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"admin-web.d.example"})
	if err := command.Execute(); err != nil {
		t.Fatal(err)
	}
	key := filepath.Join(home, ".ssh", "sandcastle_ed25519")
	want := "machine  default:web (running)\n" +
		"address  10.131.0.17\n" +
		"connect  sc connect default:web\n" +
		"ssh      ssh -i " + key + " thies@10.131.0.17 (HostKeyAlias web.default.thies)\n" +
		"https    https://admin-web.d.example -> port 9000\n" +
		"         https://web.d.example -> port 9000\n"
	if stdout.String() != want {
		t.Fatalf("output:\n%s\nwant:\n%s", stdout.String(), want)
	}
	if fake.lastRequest.Project != "" || fake.lastRequest.Machine != "" {
		t.Fatalf("a name lookup must list the whole tenant, got %+v", fake.lastRequest)
	}
	if _, err := os.Stat(key); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("sc host created an SSH key: %v", err)
	}
}

// A port in the input (port name or URL port) is what the URL reaches, not
// the default port.
func TestHostShowsThePortTheInputNamed(t *testing.T) {
	for input, want := range map[string]string{
		"8123-web.d.example":                 "url      https://8123-web.d.example -> port 8123\n",
		"https://web.d.example:4000/api?x=1": "url      https://web.d.example:4000/api?x=1 -> port 4000\n",
		"https://web.d.example/":             "url      https://web.d.example/ -> port 9000\n",
	} {
		config, _, stdout, _ := hostCacheConfig(t)
		command := newHostCommand(config, &rootOptions{output: outputText})
		command.SetArgs([]string{input})
		if err := command.Execute(); err != nil {
			t.Fatalf("%s: %v", input, err)
		}
		if !strings.Contains(stdout.String(), want) {
			t.Errorf("%s: output\n%s\nmissing %q", input, stdout.String(), want)
		}
	}
}

func TestHostIPAndJSON(t *testing.T) {
	config, fake, stdout, _ := hostCacheConfig(t)
	command := newHostCommand(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"web", "--ip"})
	if err := command.Execute(); err != nil {
		t.Fatal(err)
	}
	if stdout.String() != "10.131.0.17\n" {
		t.Fatalf("--ip = %q", stdout.String())
	}
	if fake.lastRequest.Project != "" || fake.lastRequest.Machine != "web" {
		t.Fatalf("a bare machine name must be looked up tenant-wide, got %+v", fake.lastRequest)
	}

	stdout.Reset()
	command = newHostCommand(config, &rootOptions{output: outputJSON})
	command.SetArgs([]string{"api:app"})
	if err := command.Execute(); err != nil {
		t.Fatal(err)
	}
	var got map[string]any
	if err := json.Unmarshal(stdout.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	for field, want := range map[string]any{
		"machine": "api:app", "project": "api", "name": "app", "state": "running", "address": "10.131.0.18",
		"privateHostname": "app.api.thies", "connect": "sc connect api:app", "defaultPort": float64(3000), "source": "cache",
	} {
		if got[field] != want {
			t.Errorf("json %s = %v, want %v", field, got[field], want)
		}
	}
	if got["openPorts"] != nil {
		t.Errorf("openPorts must be null without --ports, got %v", got["openPorts"])
	}
	https, _ := got["https"].([]any)
	if len(https) != 1 || https[0].(map[string]any)["name"] != "9000-app.tc42.uk" || https[0].(map[string]any)["port"] != float64(3000) {
		t.Errorf("json https = %v", got["https"])
	}
	if ssh, _ := got["ssh"].(map[string]any); ssh["hostKeyAlias"] != "app.api.thies" || ssh["user"] != "thies" {
		t.Errorf("json ssh = %v", got["ssh"])
	}
}

// A stopped machine has no address: --ip must fail instead of printing an
// empty line a script would dial.
func TestHostIPRefusesAStoppedMachine(t *testing.T) {
	config, fake, _, _ := hostCacheConfig(t)
	fake.result.Machines[0].Running, fake.result.Machines[0].PrivateIP = false, ""
	command := newHostCommand(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"default:web", "--ip"})
	if err := command.Execute(); err == nil || !strings.Contains(err.Error(), "no address") {
		t.Fatalf("err = %v", err)
	}
}

// A stopped machine whose cached address is stale (the cache still holds the
// last lease) has no address either: --ip refuses it and the output leaves
// the address blank, so nothing dials an address another Machine may hold.
func TestHostStoppedMachineWithAStaleAddress(t *testing.T) {
	config, fake, stdout, _ := hostCacheConfig(t)
	fake.result.Machines[0].Running = false
	command := newHostCommand(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"default:web", "--ip"})
	if err := command.Execute(); err == nil || !strings.Contains(err.Error(), "no address") {
		t.Fatalf("--ip on a stopped machine: err = %v, stdout %q", err, stdout.String())
	}
	stdout.Reset()
	command = newHostCommand(config, &rootOptions{output: outputJSON})
	command.SetArgs([]string{"default:web"})
	if err := command.Execute(); err != nil {
		t.Fatal(err)
	}
	var got map[string]any
	if err := json.Unmarshal(stdout.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if got["state"] != "stopped" || got["address"] != nil || got["ssh"] != nil {
		t.Fatalf("stopped machine: state %v address %v ssh %v", got["state"], got["address"], got["ssh"])
	}
}

// A bare name held by two other projects is a question, not a guess.
func TestHostBareNameInTwoProjectsIsAmbiguous(t *testing.T) {
	config, fake, _, _ := hostCacheConfig(t)
	fake.result.Machines = []meta.Machine{{Project: "a", Name: "db"}, {Project: "b", Name: "db"}}
	command := newHostCommand(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"db"})
	if err := command.Execute(); err == nil || !strings.Contains(err.Error(), "a:db, b:db") {
		t.Fatalf("err = %v", err)
	}
}

// When the Auth App cannot answer, the live Incus lookup does.
func TestHostFallsBackToTheLiveLookup(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, stdout := hostnameTestConfig(t, stub)
	config.authResources = &fakeResourceClient{err: errors.New("resource cache is not available")}
	command := newHostCommand(config, &rootOptions{output: outputJSON})
	command.SetArgs([]string{"zp:web"})
	if err := command.Execute(); err != nil {
		t.Fatal(err)
	}
	var got hostInfo
	if err := json.Unmarshal(stdout.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if got.Machine != "zp:web" || got.Source != "live" || got.State != "stopped" {
		t.Fatalf("live lookup = %+v", got)
	}
}

// `sc host` replaced the `host` alias of `sc hostname`: the hostname verbs
// must still dispatch to the hostname implementation under it, and anything
// else is a lookup.
func TestHostDispatchesHostnameVerbsAndLooksUpEverythingElse(t *testing.T) {
	stub := &stubAuthHostnames{derived: "baum.hase.de"}
	config, stdout := hostnameTestConfig(t, stub)
	config.authResources = &fakeResourceClient{err: errors.New("unavailable")}
	// A set remote keeps NewRootCommand from loading the developer's own config.
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	config.adminConfig.Remote = "hosttest"
	run := func(args ...string) error {
		root := NewRootCommand(config)
		root.SetArgs(args)
		return root.Execute()
	}
	for _, args := range [][]string{
		{"host", "add", "zp:web", "web12.tc42.uk"},
		{"host", "list", "zp:web"},
		{"host", "ls", "zp:web"},
		{"host", "remove", "zp:web", "web12.tc42.uk", "--dry-run"},
		{"host", "rm", "zp:web", "web12.tc42.uk"},
	} {
		if err := run(args...); err != nil {
			t.Fatalf("%v: %v", args, err)
		}
	}
	want := "add demo zp:web web12.tc42.uk dry=false before=false,list demo zp:web,list demo zp:web," +
		"remove demo zp:web web12.tc42.uk dry=true,remove demo zp:web web12.tc42.uk dry=false"
	if got := strings.Join(stub.calls, ","); got != want {
		t.Fatalf("calls = %s\nwant    %s", got, want)
	}

	stub.calls = nil
	stdout.Reset()
	if err := run("host", "zp:web"); err != nil {
		t.Fatal(err)
	}
	if len(stub.calls) != 0 || !strings.HasPrefix(stdout.String(), "machine  zp:web (stopped)\n") {
		t.Fatalf("lookup: calls=%v stdout=%q", stub.calls, stdout.String())
	}
}

// A machine named like a hostname verb is shadowed by the verb, so the help
// says to qualify it as project:name, and the qualified form is a lookup.
func TestHostHelpNamesTheVerbShadowing(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, _ := hostnameTestConfig(t, stub)
	command := newHostCommand(config, &rootOptions{output: outputText})
	for _, want := range []string{"add, list, remove, rm or ls", "project:name"} {
		if !strings.Contains(command.Long, want) {
			t.Fatalf("help lacks %q:\n%s", want, command.Long)
		}
	}
	config.authResources = &fakeResourceClient{err: errors.New("unavailable")}
	command = newHostCommand(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"zp:ls"})
	_ = command.Execute()
	if len(stub.calls) != 0 {
		t.Fatalf("zp:ls reached the hostname verbs: %v", stub.calls)
	}
}
