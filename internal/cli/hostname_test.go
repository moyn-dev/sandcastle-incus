package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	tenant "github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// stubAuthHostnames is the test authMachineHostnameClient: it records every
// call and can refuse a given hostname with a server-shaped error.
type stubAuthHostnames struct {
	calls   []string
	refuse  map[string]error
	held    map[string][]string // "project:machine" → explicit names
	ports   map[string]int      // explicit name → port
	derived string
}

func (s *stubAuthHostnames) result(project, machine string) authapp.MachineHostnamesResult {
	result := authapp.MachineHostnamesResult{Tenant: "demo", Project: project, Machine: machine}
	if s.derived != "" {
		result.Hostnames = append(result.Hostnames, authapp.MachineHostnameView{Hostname: machine + "." + s.derived, Derived: true, Zone: "hase.de"})
	}
	for _, name := range s.held[project+":"+machine] {
		result.Hostnames = append(result.Hostnames, authapp.MachineHostnameView{Hostname: name, Zone: "tc42.uk", Port: s.ports[name]})
	}
	return result
}

func (s *stubAuthHostnames) ListMachineHostnames(_ context.Context, tenantName, project, machine string) (authapp.MachineHostnamesResult, error) {
	s.calls = append(s.calls, "list "+tenantName+" "+project+":"+machine)
	if err := s.refuse["list"]; err != nil {
		return authapp.MachineHostnamesResult{}, err
	}
	return s.result(project, machine), nil
}

func (s *stubAuthHostnames) AddMachineHostname(_ context.Context, request authapp.MachineHostnameRequest, project, machine string) (authapp.MachineHostnamesResult, error) {
	call := "add " + request.Tenant + " " + project + ":" + machine + " " + request.Hostname + " dry=" + boolString(request.DryRun) + " before=" + boolString(request.BeforeCreate)
	if request.Port != nil {
		call += fmt.Sprintf(" port=%d", *request.Port)
	}
	s.calls = append(s.calls, call)
	if err := s.refuse[request.Hostname]; err != nil {
		return authapp.MachineHostnamesResult{}, err
	}
	if !request.DryRun {
		if s.held == nil {
			s.held = map[string][]string{}
		}
		s.held[project+":"+machine] = append(s.held[project+":"+machine], request.Hostname)
		if s.ports == nil {
			s.ports = map[string]int{}
		}
		if request.Port != nil {
			s.ports[request.Hostname] = *request.Port
		}
	}
	result := s.result(project, machine)
	result.Hostname, result.Zone, result.DryRun = request.Hostname, "tc42.uk", request.DryRun
	result.Certificate = &authapp.MachineCertificateView{Hostname: request.Hostname, State: "pending"}
	if request.DryRun {
		result.Hostnames = append(result.Hostnames, authapp.MachineHostnameView{Hostname: request.Hostname, Zone: "tc42.uk"})
	}
	return result, nil
}

func (s *stubAuthHostnames) RemoveMachineHostname(_ context.Context, tenantName, project, machine, hostname string, dryRun bool) (authapp.MachineHostnamesResult, error) {
	s.calls = append(s.calls, "remove "+tenantName+" "+project+":"+machine+" "+hostname+" dry="+boolString(dryRun))
	if err := s.refuse["remove:"+hostname]; err != nil {
		return authapp.MachineHostnamesResult{}, err
	}
	if !dryRun && s.held != nil {
		var kept []string
		for _, name := range s.held[project+":"+machine] {
			if name != hostname {
				kept = append(kept, name)
			}
		}
		s.held[project+":"+machine] = kept
	}
	result := s.result(project, machine)
	result.Hostname, result.Released, result.Zone, result.DryRun = hostname, hostname, "tc42.uk", dryRun
	return result, nil
}

// hostnameTestConfig wires a tenant with one project and one machine so the
// verbs resolve "zp:web" without touching Incus.
func hostnameTestConfig(t *testing.T, stub *stubAuthHostnames) (commandConfig, *bytes.Buffer) {
	t.Helper()
	t.Setenv("HOME", t.TempDir())
	t.Setenv("PATH", "")
	t.Setenv(connectCacheEnv, "0")
	var stdout bytes.Buffer
	return commandConfig{
		adminConfig:          scconfig.Admin{AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo", Project: "zp"},
		authMachineHostnames: stub,
		tenantStore:          tenant.MemoryStore{Projects: listV2Projects("demo", "zp", "default")},
		machineStore:         fakeInstallMachineStore{byInfraProject: map[string][]meta.Machine{"sc2-demo": {{Tenant: "demo", Project: "zp", Name: "web"}}}},
		stdout:               &stdout,
		stderr:               &bytes.Buffer{},
	}, &stdout
}

func TestHostnameAddRemoveListRideTheAuthApp(t *testing.T) {
	stub := &stubAuthHostnames{derived: "baum.hase.de"}
	config, stdout := hostnameTestConfig(t, stub)
	opts := &rootOptions{output: outputText}

	add := newHostnameCommand(config, opts)
	add.SetArgs([]string{"add", "zp:web", "Web12.TC42.uk."})
	if err := add.Execute(); err != nil {
		t.Fatalf("add: %v", err)
	}
	if strings.Join(stub.calls, ",") != "add demo zp:web web12.tc42.uk dry=false before=false" {
		t.Fatalf("calls = %v", stub.calls)
	}
	want := "Public name: web12.tc42.uk (certificate pending)\n" +
		"PUBLIC NAME       KIND      ZONE     PORT\n" +
		"web.baum.hase.de  derived   hase.de  default\n" +
		"web12.tc42.uk     explicit  tc42.uk  default\n"
	if stdout.String() != want {
		t.Fatalf("add output:\n%s\nwant:\n%s", stdout.String(), want)
	}

	stdout.Reset()
	stub.calls = nil
	list := newHostnameCommand(config, opts)
	list.SetArgs([]string{"list", "zp:web"})
	if err := list.Execute(); err != nil {
		t.Fatalf("list: %v", err)
	}
	if strings.Join(stub.calls, ",") != "list demo zp:web" || !strings.Contains(stdout.String(), "web12.tc42.uk     explicit  tc42.uk  default") {
		t.Fatalf("list: calls=%v stdout=%q", stub.calls, stdout.String())
	}

	stdout.Reset()
	stub.calls = nil
	remove := newHostnameCommand(config, opts)
	remove.SetArgs([]string{"remove", "zp:web", "web12.tc42.uk", "--dry-run"})
	if err := remove.Execute(); err != nil {
		t.Fatalf("remove dry run: %v", err)
	}
	if strings.Join(stub.calls, ",") != "remove demo zp:web web12.tc42.uk dry=true" || !strings.HasPrefix(stdout.String(), "[dry-run] would have: released web12.tc42.uk from machine zp:web; project certificate unchanged, per-name certificate retained\n") {
		t.Fatalf("remove dry run: calls=%v stdout=%q", stub.calls, stdout.String())
	}
	stdout.Reset()
	remove = newHostnameCommand(config, opts)
	remove.SetArgs([]string{"rm", "zp:web", "web12.tc42.uk"})
	if err := remove.Execute(); err != nil {
		t.Fatalf("remove: %v", err)
	}
	want = "Released web12.tc42.uk from machine zp:web.\n" +
		"PUBLIC NAME       KIND     ZONE     PORT\n" +
		"web.baum.hase.de  derived  hase.de  default\n"
	if stdout.String() != want {
		t.Fatalf("remove output:\n%s\nwant:\n%s", stdout.String(), want)
	}

	// JSON carries the full set.
	stdout.Reset()
	list = newHostnameCommand(config, &rootOptions{output: outputJSON})
	list.SetArgs([]string{"list", "zp:web"})
	if err := list.Execute(); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(stdout.String(), `"hostname": "web.baum.hase.de",
      "derived": true,
      "zone": "hase.de"`) {
		t.Fatalf("json = %s", stdout.String())
	}
}

func TestHostnameVerbsRefuseMalformedLocallyAndPrintServerErrorsVerbatim(t *testing.T) {
	stub := &stubAuthHostnames{refuse: map[string]error{"web12.tc42.uk": errors.New(`machine hostname "web12.tc42.uk" overlaps a name already claimed on this install; choose another`)}}
	config, _ := hostnameTestConfig(t, stub)
	opts := &rootOptions{output: outputText}
	for _, hostname := range []string{"_x.tc42.uk", "*.*.tc42.uk", "bad name"} {
		add := newHostnameCommand(config, opts)
		add.SetArgs([]string{"add", "zp:web", hostname})
		if err := add.Execute(); err == nil || !strings.HasPrefix(err.Error(), "invalid machine hostname") {
			t.Fatalf("%s: err = %v", hostname, err)
		}
	}
	if len(stub.calls) != 0 {
		t.Fatalf("malformed hostnames reached the server: %v", stub.calls)
	}
	add := newHostnameCommand(config, opts)
	add.SetArgs([]string{"add", "zp:web", "web12.tc42.uk"})
	err := add.Execute()
	if err == nil || err.Error() != `machine hostname "web12.tc42.uk" overlaps a name already claimed on this install; choose another` {
		t.Fatalf("server refusal: %v", err)
	}
	// Without a login the verbs print the one unavailable sentence.
	config.authMachineHostnames = nil
	config.adminConfig.AuthToken = ""
	list := newHostnameCommand(config, opts)
	list.SetArgs([]string{"list", "zp:web"})
	if err := list.Execute(); err == nil || err.Error() != hostnameVerbsUnavailable {
		t.Fatalf("no login: %v", err)
	}
}

// `sc create --hostname`: every name is claimed BEFORE the instance exists
// (beforeCreate), a refusal releases what was already claimed and creates
// nothing, and a failed create releases every claim.
func TestCreateHostnamesClaimBeforeCreateAndReleaseOnFailure(t *testing.T) {
	ctx := context.Background()
	stub := &stubAuthHostnames{refuse: map[string]error{"taken.tc42.uk": errors.New(`machine hostname "taken.tc42.uk" is reserved by this install`)}}
	names, err := normalizeHostnameFlags([]string{" Web12.TC42.uk. ", "web12.tc42.uk", "", "api.tc42.uk"})
	if err != nil || strings.Join(names, ",") != "api.tc42.uk,web12.tc42.uk" {
		t.Fatalf("normalize: %v, %v", names, err)
	}
	if _, err := normalizeHostnameFlags([]string{"_x.tc42.uk"}); err == nil {
		t.Fatal("malformed --hostname accepted")
	}

	claimed, err := claimMachineHostnamesBeforeCreate(ctx, stub, "demo", "zp", "web", []string{"api.tc42.uk", "taken.tc42.uk", "web12.tc42.uk"}, false)
	if err == nil || err.Error() != `machine hostname "taken.tc42.uk" is reserved by this install` || claimed != nil {
		t.Fatalf("refusal: %v, %v", claimed, err)
	}
	if strings.Join(stub.calls, "|") != "add demo zp:web api.tc42.uk dry=false before=true|add demo zp:web taken.tc42.uk dry=false before=true|remove demo zp:web api.tc42.uk dry=false" {
		t.Fatalf("calls = %v", stub.calls)
	}

	stub.calls = nil
	claimed, err = claimMachineHostnamesBeforeCreate(ctx, stub, "demo", "zp", "web", []string{"api.tc42.uk", "web12.tc42.uk"}, false)
	if err != nil || len(claimed) != 2 || claimed[0].Hostname != "api.tc42.uk" || claimed[1].Outcome.State != "pending" {
		t.Fatalf("claims: %+v, %v", claimed, err)
	}
	if errs := releaseMachineHostnames(ctx, stub, "demo", "zp", "web", claimed); len(errs) != 0 {
		t.Fatalf("release: %v", errs)
	}
	if strings.Join(stub.calls, "|") != "add demo zp:web api.tc42.uk dry=false before=true|add demo zp:web web12.tc42.uk dry=false before=true|remove demo zp:web api.tc42.uk dry=false|remove demo zp:web web12.tc42.uk dry=false" {
		t.Fatalf("calls = %v", stub.calls)
	}

	// A dry run validates server-side and releases nothing.
	stub.calls = nil
	if _, err := claimMachineHostnamesBeforeCreate(ctx, stub, "demo", "zp", "web", []string{"api.tc42.uk", "taken.tc42.uk"}, true); err == nil {
		t.Fatal("dry run must surface the refusal")
	}
	if strings.Join(stub.calls, "|") != "add demo zp:web api.tc42.uk dry=true before=true|add demo zp:web taken.tc42.uk dry=true before=true" {
		t.Fatalf("dry-run calls = %v", stub.calls)
	}
}

// `sc create --hostname` / `--fqdn` are one repeatable list, and the flags
// are refused without a login before anything is created.
func TestCreateHostnameFlagsAreOneListAndNeedALogin(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, _ := hostnameTestConfig(t, stub)
	config.authMachineHostnames = nil
	config.adminConfig.AuthToken = ""
	command := newCreateCommand(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"zp:web", "--hostname", "web12.tc42.uk", "--fqdn", "api.tc42.uk", "--dry-run"})
	err := command.Execute()
	if err == nil || err.Error() != hostnameVerbsUnavailable {
		t.Fatalf("create without login: %v", err)
	}
	flag := command.Flags().Lookup("hostname")
	if flag == nil || flag.Value.String() != "[web12.tc42.uk api.tc42.uk]" {
		t.Fatalf("--hostname/--fqdn list = %v", flag)
	}
}

func TestCreateAliasesDryRunAndValidation(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, stdout := hostnameTestConfig(t, stub)
	summary := tenant.Summary{Tenant: "demo", Projects: []meta.Project{{Name: "zp", Domain: "baum.hase.de"}}}
	opts := &rootOptions{output: outputText}
	err := runCreateMachineV2(context.Background(), config, opts, summary, "zp:new", createV2Options{DryRun: true, Aliases: []string{"admin-new", "console-new"}})
	if err != nil {
		t.Fatal(err)
	}
	if len(stub.calls) != 2 || !strings.Contains(stub.calls[0], "admin-new.baum.hase.de dry=true before=true") || !strings.Contains(stub.calls[1], "console-new.baum.hase.de dry=true before=true") {
		t.Fatalf("claims: %v", stub.calls)
	}
	if !strings.Contains(stdout.String(), "served by project certificate") {
		t.Fatalf("plan: %s", stdout.String())
	}
	for _, label := range []string{"a.b", "*", ""} {
		if err := runCreateMachineV2(context.Background(), config, opts, summary, "zp:new", createV2Options{DryRun: true, Aliases: []string{label}}); err == nil {
			t.Fatalf("invalid alias accepted: %q", label)
		}
	}
	summary.Projects[0].Domain = ""
	if err := runCreateMachineV2(context.Background(), config, opts, summary, "zp:new", createV2Options{DryRun: true, Aliases: []string{"admin"}}); err == nil {
		t.Fatal("alias without domain accepted")
	}
}

func TestHostnameAddPortReachesTheAuthAppAndTheListing(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, stdout := hostnameTestConfig(t, stub)
	opts := &rootOptions{output: outputText}
	add := newHostnameCommand(config, opts)
	add.SetArgs([]string{"add", "zp:web", "api.tc42.uk", "--port", "9000"})
	if err := add.Execute(); err != nil {
		t.Fatal(err)
	}
	if strings.Join(stub.calls, ",") != "add demo zp:web api.tc42.uk dry=false before=false port=9000" {
		t.Fatalf("calls = %v", stub.calls)
	}
	if !strings.Contains(stdout.String(), "api.tc42.uk  explicit  tc42.uk  9000") {
		t.Fatalf("add output = %q", stdout.String())
	}
	for _, port := range []string{"0", "65536", "-1", "web"} {
		stub.calls = nil
		add := newHostnameCommand(config, opts)
		add.SetArgs([]string{"add", "zp:web", "api.tc42.uk", "--port", port})
		if err := add.Execute(); err == nil || err.Error() != fmt.Sprintf(`--port %q is not a port (1-65535) or "default"`, port) {
			t.Fatalf("--port %s: err = %v", port, err)
		}
		if len(stub.calls) != 0 {
			t.Fatalf("--port %s reached the server: %v", port, stub.calls)
		}
	}
}

func TestCreateAliasRefusesPortNamesBeforeClaiming(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, _ := hostnameTestConfig(t, stub)
	summary := tenant.Summary{Tenant: "demo", Projects: []meta.Project{{Name: "zp", Domain: "baum.hase.de"}}}
	err := runCreateMachineV2(context.Background(), config, &rootOptions{output: outputText}, summary, "zp:new", createV2Options{DryRun: true, Aliases: []string{"3000-api"}})
	if err == nil || err.Error() != `machine hostname "3000-api.baum.hase.de": an alias may not look like a port name` {
		t.Fatalf("err = %v", err)
	}
	if len(stub.calls) != 0 {
		t.Fatalf("a port-name alias reached the server: %v", stub.calls)
	}
}

func TestCreatePortIsTheMachinesDefaultPort(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, stdout := hostnameTestConfig(t, stub)
	summary := tenant.Summary{Tenant: "demo", Projects: []meta.Project{{Name: "zp"}}}
	err := runCreateMachineV2(context.Background(), config, &rootOptions{output: outputJSON}, summary, "zp:new", createV2Options{DryRun: true, Port: 9000, PortSet: true})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(stdout.String(), `"defaultPort": 9000`) {
		t.Fatalf("plan = %s", stdout.String())
	}
	for _, port := range []int{0, 65536} {
		err := runCreateMachineV2(context.Background(), config, &rootOptions{output: outputJSON}, summary, "zp:new", createV2Options{DryRun: true, Port: port, PortSet: true})
		if err == nil || !strings.Contains(err.Error(), "outside 1-65535") {
			t.Fatalf("--port %d: err = %v", port, err)
		}
	}
}

// Without --port the request carries no port, so a held name keeps its port;
// --port default sends an explicit 0, which resets it to the default port.
func TestHostnameAddPortAbsentOrDefault(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, _ := hostnameTestConfig(t, stub)
	opts := &rootOptions{output: outputText}
	for _, args := range [][]string{
		{"add", "zp:web", "api.tc42.uk"},
		{"add", "zp:web", "api.tc42.uk", "--port", "default"},
	} {
		add := newHostnameCommand(config, opts)
		add.SetArgs(args)
		if err := add.Execute(); err != nil {
			t.Fatalf("%v: %v", args, err)
		}
	}
	want := "add demo zp:web api.tc42.uk dry=false before=false,add demo zp:web api.tc42.uk dry=false before=false port=0"
	if strings.Join(stub.calls, ",") != want {
		t.Fatalf("calls = %v", stub.calls)
	}
}

func TestFormatHostnameResultReportsAPortChange(t *testing.T) {
	result := authapp.MachineHostnamesResult{Project: "zp", Machine: "web", Hostname: "api.tc42.uk", AlreadyHeld: true, PortChanged: true,
		Hostnames: []authapp.MachineHostnameView{{Hostname: "api.tc42.uk", Zone: "tc42.uk", Port: 8080}}}
	if got := formatHostnameResult("add", result); !strings.HasPrefix(got, `machine hostname "api.tc42.uk" already held by this machine; port changed to 8080`+"\n") {
		t.Fatalf("output = %q", got)
	}
	result.Hostnames[0].Port = 0
	if got := formatHostnameResult("add", result); !strings.HasPrefix(got, `machine hostname "api.tc42.uk" already held by this machine; port changed to default`+"\n") {
		t.Fatalf("output = %q", got)
	}
}

// hostnamePortConfig is hostnameTestConfig with an Incus runner that records
// every exec on the Machine and answers with the open list it would print.
func hostnamePortConfig(t *testing.T, stub *stubAuthHostnames, running bool) (commandConfig, *bytes.Buffer, *[]portCall) {
	t.Helper()
	config, stdout := hostnameTestConfig(t, stub)
	config.machineStore = fakeInstallMachineStore{byInfraProject: map[string][]meta.Machine{"sc2-demo": {{Tenant: "demo", Project: "zp", Name: "web", Running: running}}}}
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	config.adminConfig.Remote = "port-test"
	incusDir := scconfig.RemoteIncusDir("port-test")
	if err := os.MkdirAll(incusDir, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(incusDir, "config.yml"), []byte("remotes: {}\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	calls := &[]portCall{}
	config.incusRunner = func(_ context.Context, args []string, env []string, _ io.Reader, out io.Writer, _ io.Writer) error {
		*calls = append(*calls, portCall{args: append([]string(nil), args...), env: env})
		_, _ = io.WriteString(out, "3000\n9000\n")
		return nil
	}
	return config, stdout, calls
}

// ADR-0037 decision 5: claiming a name with a port opens that port, through
// the same script sc port open runs.
func TestHostnameAddWithPortOpensIt(t *testing.T) {
	config, stdout, calls := hostnamePortConfig(t, &stubAuthHostnames{}, true)
	add := newHostnameCommand(config, &rootOptions{output: outputText})
	add.SetArgs([]string{"add", "zp:web", "api.tc42.uk", "--port", "9000"})
	if err := add.Execute(); err != nil {
		t.Fatal(err)
	}
	want := []string{"exec", "web", "--", "sh", "-ceu", portOpenScript, "sh", "9000"}
	if len(*calls) != 1 || !slices.Equal((*calls)[0].args, want) {
		t.Fatalf("incus calls = %v", *calls)
	}
	if !strings.Contains(stdout.String(), "Opened port 9000 on machine zp:web; open ports 3000 9000\n") {
		t.Fatalf("stdout = %q", stdout.String())
	}
}

func TestHostnameAddWithPortOnAStoppedMachineKeepsTheClaim(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, stdout, calls := hostnamePortConfig(t, stub, false)
	add := newHostnameCommand(config, &rootOptions{output: outputText})
	add.SetArgs([]string{"add", "zp:web", "api.tc42.uk", "--port", "9000"})
	if err := add.Execute(); err != nil {
		t.Fatal(err)
	}
	if len(*calls) != 0 || len(stub.held["zp:web"]) != 1 {
		t.Fatalf("incus calls = %v, held = %v", *calls, stub.held)
	}
	if !strings.Contains(stdout.String(), "Port 9000 is not open: machine zp:web is stopped. Once it runs, open it with: sc port open zp:web 9000") {
		t.Fatalf("stdout = %q", stdout.String())
	}
}

func TestHostnameAddOpensNothingForDefaultNoPortOrDryRun(t *testing.T) {
	for _, args := range [][]string{
		{"add", "zp:web", "api.tc42.uk", "--port", "default"},
		{"add", "zp:web", "api.tc42.uk"},
		{"add", "zp:web", "api.tc42.uk", "--port", "9000", "--dry-run"},
	} {
		config, stdout, calls := hostnamePortConfig(t, &stubAuthHostnames{}, true)
		add := newHostnameCommand(config, &rootOptions{output: outputText})
		add.SetArgs(args)
		if err := add.Execute(); err != nil {
			t.Fatalf("%v: %v", args, err)
		}
		if len(*calls) != 0 || strings.Contains(stdout.String(), "port 9000") {
			t.Fatalf("%v: incus calls = %v, stdout = %q", args, *calls, stdout.String())
		}
	}
}

func TestHostnameAddWithPortJSONReportsTheOpenList(t *testing.T) {
	config, stdout, _ := hostnamePortConfig(t, &stubAuthHostnames{}, true)
	add := newHostnameCommand(config, &rootOptions{output: outputJSON})
	add.SetArgs([]string{"add", "zp:web", "api.tc42.uk", "--port", "9000"})
	if err := add.Execute(); err != nil {
		t.Fatal(err)
	}
	var got struct {
		Hostname string `json:"hostname"`
		PortOpen struct {
			Port      int   `json:"port"`
			Opened    bool  `json:"opened"`
			OpenPorts []int `json:"openPorts"`
		} `json:"portOpen"`
	}
	if err := json.Unmarshal(stdout.Bytes(), &got); err != nil {
		t.Fatalf("%v: %s", err, stdout.String())
	}
	if got.Hostname != "api.tc42.uk" || got.PortOpen.Port != 9000 || !got.PortOpen.Opened || !slices.Equal(got.PortOpen.OpenPorts, []int{3000, 9000}) {
		t.Fatalf("json = %s", stdout.String())
	}
}

// A failed open keeps the claim, prints it, and exits non-zero with the retry.
func TestHostnameAddWithPortFailingToOpenReportsTheRetry(t *testing.T) {
	stub := &stubAuthHostnames{}
	config, stdout, _ := hostnamePortConfig(t, stub, true)
	config.incusRunner = func(context.Context, []string, []string, io.Reader, io.Writer, io.Writer) error {
		return errors.New("exec refused")
	}
	add := newHostnameCommand(config, &rootOptions{output: outputText})
	add.SetArgs([]string{"add", "zp:web", "api.tc42.uk", "--port", "9000"})
	err := add.Execute()
	if err == nil || !strings.Contains(err.Error(), "claimed the name, but opening port 9000 failed") || len(stub.held["zp:web"]) != 1 {
		t.Fatalf("err = %v, held = %v", err, stub.held)
	}
	if !strings.Contains(stdout.String(), "Port 9000 is not open. Open it with: sc port open zp:web 9000") {
		t.Fatalf("stdout = %q", stdout.String())
	}
}
