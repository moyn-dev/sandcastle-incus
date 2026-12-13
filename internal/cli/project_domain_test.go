package cli

import (
	"bytes"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// ── sc project create --domain ───────────────────────────────────────────────

func TestProjectCreateWithDomainRidesTheAuthApp(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	t.Setenv("PATH", "")
	stub := &stubAuthProjects{}
	var stdout, stderr bytes.Buffer
	command := newProjectCreateV2Command(commandConfig{
		adminConfig:  scconfig.Admin{AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
		authProjects: stub,
		stdout:       &stdout,
		stderr:       &stderr,
	}, &rootOptions{output: outputText})
	command.SetArgs([]string{"zp", "--domain", "Baum.Hase.DE."})
	if err := command.Execute(); err != nil {
		t.Fatalf("create --domain: %v (stderr: %s)", err, stderr.String())
	}
	// Normalized client-side, claimed server-side.
	if strings.Join(stub.calls, ",") != "create zp baum.hase.de false" {
		t.Fatalf("calls = %v", stub.calls)
	}
	if !strings.Contains(stdout.String(), "Project zp created") || !strings.Contains(stdout.String(), "Project domain: baum.hase.de (zone hase.de)") || !strings.Contains(stdout.String(), "\nrouting: sidecar-only") {
		t.Fatalf("stdout = %q", stdout.String())
	}
}

func TestProjectCreateDomainRejectsMalformedLocally(t *testing.T) {
	stub := &stubAuthProjects{}
	for _, domain := range []string{"_acme.hase.de", "*.hase.de", "bad domain"} {
		var stdout, stderr bytes.Buffer
		command := newProjectCreateV2Command(commandConfig{
			adminConfig:  scconfig.Admin{AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
			authProjects: stub,
			stdout:       &stdout,
			stderr:       &stderr,
		}, &rootOptions{output: outputText})
		command.SetArgs([]string{"zp", "--domain", domain})
		err := command.Execute()
		if err == nil || !strings.HasPrefix(err.Error(), "invalid project domain") {
			t.Fatalf("%s: err = %v", domain, err)
		}
	}
	if len(stub.calls) != 0 {
		t.Fatalf("malformed domain reached the server: %v", stub.calls)
	}
}

func TestProjectCreateDomainDryRunAndVerbatimRefusal(t *testing.T) {
	stub := &stubAuthProjects{}
	var stdout, stderr bytes.Buffer
	config := commandConfig{
		adminConfig:  scconfig.Admin{AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
		authProjects: stub,
		stdout:       &stdout,
		stderr:       &stderr,
	}
	command := newProjectCreateV2Command(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"zp", "--domain", "baum.hase.de", "--dry-run"})
	if err := command.Execute(); err != nil {
		t.Fatal(err)
	}
	if strings.Join(stub.calls, ",") != "create zp baum.hase.de true" || !strings.Contains(stdout.String(), "[dry-run] would have: created project zp with project domain baum.hase.de (zone hase.de)") {
		t.Fatalf("dry run: calls=%v stdout=%q", stub.calls, stdout.String())
	}

	// The server's refusal text is printed as-is, nothing prepended.
	refusal := `project domain "baum.hase.de" overlaps a domain already claimed on this install; choose another`
	stub.fail = errors.New(refusal)
	command = newProjectCreateV2Command(config, &rootOptions{output: outputText})
	command.SetArgs([]string{"zp", "--domain", "baum.hase.de"})
	err := command.Execute()
	if err == nil || err.Error() != refusal {
		t.Fatalf("refusal: %v", err)
	}
}

// Broker-only installs (no Auth App login) cannot claim a domain; the verb
// says so instead of silently creating a private project.
func TestProjectCreateDomainUnavailableWithoutAuthApp(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	var stdout, stderr bytes.Buffer
	command := newProjectCreateV2Command(commandConfig{
		adminConfig: scconfig.Admin{Broker: "https://broker.example:9443", Tenant: "demo"},
		stdout:      &stdout,
		stderr:      &stderr,
	}, &rootOptions{output: outputText})
	command.SetArgs([]string{"zp", "--domain", "baum.hase.de"})
	err := command.Execute()
	if err == nil || err.Error() != "--domain is not available on this install" {
		t.Fatalf("err = %v", err)
	}
	// --broker forces the broker path even when a login exists.
	stub := &stubAuthProjects{}
	command = newProjectCreateV2Command(commandConfig{
		adminConfig:  scconfig.Admin{AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
		authProjects: stub,
		stdout:       &stdout,
		stderr:       &stderr,
	}, &rootOptions{output: outputText})
	command.SetArgs([]string{"zp", "--domain", "baum.hase.de", "--broker", "https://broker.example:9443"})
	err = command.Execute()
	if err == nil || err.Error() != "--domain is not available on this install" || len(stub.calls) != 0 {
		t.Fatalf("--broker: err = %v, calls = %v", err, stub.calls)
	}
}

// ── set-domain / unset-domain ────────────────────────────────────────────────

func TestProjectSetDomainWiring(t *testing.T) {
	stub := &stubAuthProjects{}
	stdout, err := executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-demo", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
	}, "project", "set-domain", "zp", "Baum.hase.de")
	if err != nil {
		t.Fatal(err)
	}
	if strings.Join(stub.calls, ",") != "set-domain zp baum.hase.de false" {
		t.Fatalf("calls = %v", stub.calls)
	}
	if strings.TrimSpace(stdout) != "claimed project domain baum.hase.de (zone hase.de) for project zp — one project certificate for baum.hase.de, *.baum.hase.de" {
		t.Fatalf("stdout = %q", stdout)
	}

	// --dry-run is forwarded and rendered.
	stub.calls = nil
	stdout, err = executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-demo", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
	}, "project", "set-domain", "zp", "baum.hase.de", "--dry-run")
	if err != nil || strings.Join(stub.calls, ",") != "set-domain zp baum.hase.de true" || !strings.HasPrefix(stdout, "[dry-run] would have: claimed project domain baum.hase.de") {
		t.Fatalf("dry run: %v %v %q", err, stub.calls, stdout)
	}

	// The same-project identical re-claim is a no-op with exit 0.
	stub.alreadyClaimed = true
	stdout, err = executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-demo", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
	}, "project", "set-domain", "zp", "baum.hase.de")
	if err != nil || strings.TrimSpace(stdout) != `project domain "baum.hase.de" already claimed by this project` {
		t.Fatalf("re-claim: %v %q", err, stdout)
	}

	// Refusals come through verbatim.
	stub.fail = errors.New(`project domain "baum.hase.de" overlaps a domain already claimed on this install; choose another`)
	_, err = executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-demo", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
	}, "project", "set-domain", "zp", "baum.hase.de")
	if err == nil || err.Error() != stub.fail.Error() {
		t.Fatalf("refusal: %v", err)
	}

	// Malformed domains never leave the client.
	stub.calls = nil
	_, err = executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-demo", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
	}, "project", "set-domain", "zp", "_x.hase.de")
	if err == nil || !strings.HasPrefix(err.Error(), "invalid project domain") || len(stub.calls) != 0 {
		t.Fatalf("malformed: %v %v", err, stub.calls)
	}
}

func TestProjectUnsetDomainWiring(t *testing.T) {
	stub := &stubAuthProjects{released: "baum.hase.de"}
	stdout, err := executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-demo", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
	}, "project", "unset-domain", "zp")
	if err != nil || strings.Join(stub.calls, ",") != "unset-domain zp false" || strings.TrimSpace(stdout) != "released project domain baum.hase.de from project zp — drop project certificate" {
		t.Fatalf("unset: %v %v %q", err, stub.calls, stdout)
	}
	stub.calls, stub.released = nil, ""
	stdout, err = executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-demo", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo"},
	}, "project", "unset-domain", "zp", "--dry-run")
	if err != nil || strings.Join(stub.calls, ",") != "unset-domain zp true" || strings.TrimSpace(stdout) != "[dry-run] would have: project zp has no project domain to release" {
		t.Fatalf("dry run: %v %v %q", err, stub.calls, stdout)
	}
}

func TestProjectDomainVerbsUnavailableWithoutLogin(t *testing.T) {
	for _, args := range [][]string{{"project", "set-domain", "zp", "baum.hase.de"}, {"project", "unset-domain", "zp"}} {
		_, err := executeForTestWithConfig(t, commandConfig{name: "sandcastle"}, args...)
		if err == nil || err.Error() != "--domain is not available on this install" {
			t.Fatalf("%v: err = %v", args, err)
		}
	}
}

// ── sc project status ────────────────────────────────────────────────────────

func TestProjectStatusShowsDomainNoneForPrivateProject(t *testing.T) {
	projects := v2TenantProjects("acme", "10.248.0.0/24", "default", "website")
	stdout, err := executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		tenantStore:  tenant.MemoryStore{Projects: projects},
		machineStore: fakeMachineStatusStore{machines: []meta.Machine{{Tenant: "acme", Project: "website", Name: "codex"}}},
	}, "project", "status", "website")
	if err != nil {
		t.Fatal(err)
	}
	want := "Project: website\nTenant: acme\nMachines: 1\nDomain: (none)"
	if strings.TrimSpace(stdout) != want {
		t.Fatalf("stdout = %q, want %q", stdout, want)
	}
}

func TestProjectStatusRendersDomainAndMachineTable(t *testing.T) {
	projects := v2TenantProjects("acme", "10.248.0.0/24", "default", "zp")
	projects[2].Config[meta.KeyV2Domain] = "baum.hase.de"
	stub := &stubAuthProjects{domain: "baum.hase.de", zone: "hase.de"}
	config := commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-acme", StoragePool: "default", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "acme"},
		tenantStore:  tenant.MemoryStore{Projects: projects},
		machineStore: fakeMachineStatusStore{machines: []meta.Machine{
			// Derived + explicit (ADR-0028): one row per name, the mirror per
			// name; NOT AFTER is the machine's earliest installed expiry.
			{Tenant: "acme", Project: "zp", Name: "web", PublicHostname: "shop.tc42.uk", PublicHostnames: []string{"shop.tc42.uk", "web.baum.hase.de"},
				CertStates: map[string]string{"shop.tc42.uk": "installed", "web.baum.hase.de": "issued"}, CertState: "issued", CertNotAfter: "2026-12-11T09:14:00Z"},
			// A legacy cache payload with the single folded state still renders.
			{Tenant: "acme", Project: "zp", Name: "api", PublicHostname: "api.baum.hase.de"},
			{Tenant: "acme", Project: "zp", Name: "old"},
			{Tenant: "acme", Project: "zp", Name: "bad", PublicHostname: "bad.baum.hase.de", CertState: "failed:rate-limited"},
			{Tenant: "acme", Project: "default", Name: "shell"},
		}},
	}
	stdout, err := executeForTestWithConfig(t, config, "project", "status", "zp")
	if err != nil {
		t.Fatal(err)
	}
	want := strings.Join([]string{
		"Project: zp",
		"Tenant: acme",
		"Machines: 4",
		"Domain: baum.hase.de   (zone hase.de)",
		"MACHINE  PUBLIC NAME       CERT       NOT AFTER             DETAIL",
		"web      shop.tc42.uk      installed  2026-12-11T09:14:00Z",
		"web      web.baum.hase.de  issued     -",
		"api      api.baum.hase.de  pending    -",
		"old      -                 -          -                     private name only",
		"bad      bad.baum.hase.de  failed     -                     rate-limited",
	}, "\n")
	if strings.TrimSpace(stdout) != want {
		t.Fatalf("stdout =\n%s\nwant\n%s", stdout, want)
	}
	if strings.Join(stub.calls, ",") != "get-domain zp,get-domain zp" {
		t.Fatalf("calls = %v", stub.calls)
	}

	stdout, err = executeForTestWithConfig(t, config, "--output", "json", "project", "status", "zp")
	if err != nil {
		t.Fatal(err)
	}
	var payload projectStatusPayload
	if err := json.Unmarshal([]byte(stdout), &payload); err != nil {
		t.Fatal(err)
	}
	if payload.Domain != "baum.hase.de" || payload.Zone != "hase.de" || len(payload.Machines) != 5 || payload.Machines[0].PublicHostname != "shop.tc42.uk" || payload.Machines[0].CertState != "installed" || payload.Machines[1].CertState != "issued" || payload.Machines[4].Detail != "rate-limited" {
		t.Fatalf("payload = %#v", payload)
	}

	// A project without a domain shows the table once a machine carries an
	// explicit hostname — and only then.
	projects[1].Config[meta.KeyV2Domain] = ""
	stdout, err = executeForTestWithConfig(t, config, "project", "status", "default")
	if err != nil || !strings.HasSuffix(strings.TrimSpace(stdout), "Domain: (none)") {
		t.Fatalf("private project without hostnames: %v %q", err, stdout)
	}
	config.machineStore = fakeMachineStatusStore{machines: []meta.Machine{
		{Tenant: "acme", Project: "default", Name: "solo", PublicHostnames: []string{"solo.tc42.uk"}, CertStates: map[string]string{"solo.tc42.uk": "installed"}, CertState: "installed", CertNotAfter: "2026-12-01T00:00:00Z"},
		{Tenant: "acme", Project: "default", Name: "shell"},
	}}
	stdout, err = executeForTestWithConfig(t, config, "project", "status", "default")
	if err != nil {
		t.Fatal(err)
	}
	for _, line := range []string{
		"Domain: (none)",
		"MACHINE  PUBLIC NAME   CERT       NOT AFTER             DETAIL",
		"solo     solo.tc42.uk  installed  2026-12-01T00:00:00Z",
		"shell    -             -          -                     private name only",
	} {
		if !strings.Contains(stdout, line) {
			t.Fatalf("private project with a hostname lacks %q:\n%s", line, stdout)
		}
	}

	// Without a login the zone is simply omitted — the status never fails on it.
	stdout, err = executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		tenantStore:  tenant.MemoryStore{Projects: projects},
		machineStore: fakeMachineStatusStore{},
	}, "project", "status", "zp")
	if err != nil || !strings.Contains(stdout, "Domain: baum.hase.de\n") || strings.Contains(stdout, "zone") {
		t.Fatalf("no login: %v %q", err, stdout)
	}
}

// ── sc project delete ────────────────────────────────────────────────────────

func TestProjectDeletePrefersTheAuthAppEndpoint(t *testing.T) {
	projects := v2TenantProjects("acme", "10.248.0.0/24", "default", "website")
	// PlanDeleteProject validates the full admin config; start from the test
	// default and add the login.
	admin := testAdminConfig()
	admin.AuthHostname, admin.AuthToken = "https://idefix.example.dev", "tok"
	stub := &stubAuthProjects{released: "baum.hase.de"}
	deleter := &fakeProjectDeleter{}
	stdout, err := executeForTestWithConfig(t, commandConfig{
		name:           "sandcastle",
		authProjects:   stub,
		projectDeleter: deleter,
		adminConfig:    admin,
		tenantStore:    tenant.MemoryStore{Projects: projects},
		machineStore:   fakeMachineStatusStore{},
	}, "project", "delete", "website", "--yes")
	if err != nil {
		t.Fatal(err)
	}
	if strings.Join(stub.calls, ",") != "delete website false" || deleter.incusProject != "" {
		t.Fatalf("calls = %v, direct delete = %q", stub.calls, deleter.incusProject)
	}
	if strings.TrimSpace(stdout) != "deleted project website and released project domain baum.hase.de" {
		t.Fatalf("stdout = %q", stdout)
	}
	// A non-empty project is still refused client-side, before any call.
	stub.calls = nil
	_, err = executeForTestWithConfig(t, commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  admin,
		tenantStore:  tenant.MemoryStore{Projects: projects},
		machineStore: fakeMachineStatusStore{machines: []meta.Machine{{Tenant: "acme", Project: "website", Name: "codex"}}},
	}, "project", "delete", "website", "--yes")
	if err == nil || !strings.Contains(err.Error(), "still contains machine codex") || len(stub.calls) != 0 {
		t.Fatalf("non-empty: %v %v", err, stub.calls)
	}
	// A deployment without the endpoint falls back to the direct path.
	stub.fail = errors.New("project deletion is not available on this deployment")
	if _, err := executeForTestWithConfig(t, commandConfig{
		name:           "sandcastle",
		authProjects:   stub,
		projectDeleter: deleter,
		adminConfig:    admin,
		tenantStore:    tenant.MemoryStore{Projects: projects},
		machineStore:   fakeMachineStatusStore{},
	}, "project", "delete", "website", "--yes"); err != nil {
		t.Fatal(err)
	}
	if deleter.incusProject != "sc2-acme-website" {
		t.Fatalf("fallback did not delete directly: %q", deleter.incusProject)
	}
}

// formatProjectDomainResult covers every verb's phrasing, including dry runs.
func TestFormatProjectDomainResult(t *testing.T) {
	cases := []struct {
		verb   string
		result authapp.ProjectDomainResult
		want   string
	}{
		{"set-domain", authapp.ProjectDomainResult{Project: "zp", Domain: "baum.hase.de", Zone: "hase.de"}, "claimed project domain baum.hase.de (zone hase.de) for project zp — one project certificate for baum.hase.de, *.baum.hase.de"},
		{"set-domain", authapp.ProjectDomainResult{Project: "zp", Domain: "baum.hase.de", Zone: "hase.de", DryRun: true}, "[dry-run] would have: claimed project domain baum.hase.de (zone hase.de) for project zp — one project certificate for baum.hase.de, *.baum.hase.de"},
		{"set-domain", authapp.ProjectDomainResult{Project: "zp", Domain: "baum.hase.de", AlreadyClaimed: true}, `project domain "baum.hase.de" already claimed by this project`},
		{"set-domain", authapp.ProjectDomainResult{Project: "zp", Domain: "baum.hase.de", Zone: "hase.de", Routing: authapp.RoutingSidecarOnly}, "claimed project domain baum.hase.de (zone hase.de) for project zp — one project certificate for baum.hase.de, *.baum.hase.de\nrouting: sidecar-only"},
		{"set-domain", authapp.ProjectDomainResult{Project: "zp", Domain: "baum.hase.de", Zone: "hase.de", Routing: authapp.RoutingMachine, RoutingNote: "project zp starts on machine routing instead of sidecar-only: why"}, "claimed project domain baum.hase.de (zone hase.de) for project zp — one project certificate for baum.hase.de, *.baum.hase.de\nrouting: machine\nnote: project zp starts on machine routing instead of sidecar-only: why"},
		{"set-domain", authapp.ProjectDomainResult{Project: "zp", Domain: "baum.hase.de", AlreadyClaimed: true, Routing: authapp.RoutingSidecar}, "project domain \"baum.hase.de\" already claimed by this project\nrouting: sidecar"},
		{"unset-domain", authapp.ProjectDomainResult{Project: "zp", Released: "baum.hase.de"}, "released project domain baum.hase.de from project zp — drop project certificate"},
		{"unset-domain", authapp.ProjectDomainResult{Project: "zp", Released: "baum.hase.de", Domain: "zp.acme.sc.hase.de", Default: true}, "released project domain baum.hase.de from project zp — drop project certificate; back to the default project domain zp.acme.sc.hase.de"},
		{"delete", authapp.ProjectDomainResult{Project: "zp"}, "deleted project zp"},
		{"delete", authapp.ProjectDomainResult{Project: "zp", Released: "baum.hase.de", DryRun: true}, "[dry-run] would have: deleted project zp and released project domain baum.hase.de"},
	}
	for _, tc := range cases {
		if got := formatProjectDomainResult(tc.verb, tc.result); got != tc.want {
			t.Fatalf("%s %+v: %q, want %q", tc.verb, tc.result, got, tc.want)
		}
	}
}

// ── sc project routing ───────────────────────────────────────────────────────

func runProjectRouting(t *testing.T, stub *stubAuthProjects, args ...string) (string, error) {
	t.Helper()
	t.Setenv("HOME", t.TempDir())
	t.Setenv("PATH", "")
	var stdout, stderr bytes.Buffer
	command := newProjectRoutingCommand(commandConfig{
		adminConfig:  scconfig.Admin{AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "demo", Project: "zp"},
		authProjects: stub,
		stdout:       &stdout,
		stderr:       &stderr,
	}, &rootOptions{output: outputText})
	command.SetArgs(args)
	err := command.Execute()
	return stdout.String(), err
}

func TestProjectRoutingPrintsAndSets(t *testing.T) {
	stub := &stubAuthProjects{domain: "baum.hase.de"}
	out, err := runProjectRouting(t, stub)
	if err != nil || strings.Join(stub.calls, ",") != "get-routing zp" || out != "project zp routing: machine (project domain baum.hase.de)\n" {
		t.Fatalf("print current: calls=%v out=%q err=%v", stub.calls, out, err)
	}

	stub.calls = nil
	out, err = runProjectRouting(t, stub, "sidecar")
	if err != nil || strings.Join(stub.calls, ",") != "set-routing zp sidecar" || out != "project zp routing changed from machine to sidecar\n" {
		t.Fatalf("mode on the current project: calls=%v out=%q err=%v", stub.calls, out, err)
	}

	stub.calls = nil
	out, err = runProjectRouting(t, stub, "web", "Sidecar-Only")
	if err != nil || strings.Join(stub.calls, ",") != "set-routing web sidecar-only" || !strings.Contains(out, "from sidecar to sidecar-only") {
		t.Fatalf("project and mode: calls=%v out=%q err=%v", stub.calls, out, err)
	}

	stub.calls = nil
	out, err = runProjectRouting(t, stub, "web", "sidecar-only")
	if err != nil || out != "project web already routes sidecar-only\n" {
		t.Fatalf("unchanged: out=%q err=%v", out, err)
	}

	stub.calls = nil
	if _, err := runProjectRouting(t, stub, "web"); err != nil || strings.Join(stub.calls, ",") != "get-routing web" {
		t.Fatalf("a project name reads that project: calls=%v err=%v", stub.calls, err)
	}

	stub.calls = nil
	if _, err := runProjectRouting(t, stub, "web", "caddy"); err == nil || len(stub.calls) != 0 {
		t.Fatalf("unknown mode: calls=%v err=%v", stub.calls, err)
	}
}

// The status lists every name that has not returned to its Machine, with
// where its record is and why.
func TestProjectRoutingPrintsHeldNames(t *testing.T) {
	stub := &stubAuthProjects{domain: "baum.hase.de", held: []authapp.ProjectRoutingHold{
		{Name: "old.baum.hase.de", Machine: "old", Place: authapp.RoutingHoldAtSidecar, Reason: authapp.RoutingHoldNoMarker, Detail: "sc2-acme-zp/old has no per-name Caddy Setup Marker"},
		{Name: "new.baum.hase.de", Machine: "new", Place: authapp.RoutingHoldNoRecord, Reason: authapp.RoutingHoldNotInstalled, Detail: "sc2-acme-zp/new does not hold certificate baum.hase.de yet"},
	}}
	out, err := runProjectRouting(t, stub)
	want := `project zp routing: machine (project domain baum.hase.de)
2 names have not returned to their machine:
  old.baum.hase.de: the record stays at the sidecar: sc2-acme-zp/old has no per-name Caddy Setup Marker
  new.baum.hase.de: no record is written yet: sc2-acme-zp/new does not hold certificate baum.hase.de yet
`
	if err != nil || out != want {
		t.Fatalf("status with held names: err %v\n%s\nwant\n%s", err, out, want)
	}
}

// Under sidecar routing the held names are the ones still waiting for their
// Machine's forwarder, so the heading says where they are going.
func TestProjectRoutingPrintsNamesHeldFromTheSidecar(t *testing.T) {
	stub := &stubAuthProjects{domain: "baum.hase.de", routing: "sidecar", held: []authapp.ProjectRoutingHold{
		{Name: "web.baum.hase.de", Machine: "web", Place: authapp.RoutingHoldAtMachine, Reason: authapp.RoutingHoldForwarderMissing, Detail: "sc2-acme-zp/web has no active forwarder"},
	}}
	out, err := runProjectRouting(t, stub)
	if err != nil || !strings.Contains(out, "\n1 name has not moved to the sidecar:\n  web.baum.hase.de") {
		t.Fatalf("status with a forwarder hold: err %v\n%s", err, out)
	}
}

func TestProjectRoutingPrintsTheServerRefusalVerbatim(t *testing.T) {
	refusal := `project "zp" has no project domain; claim one with sc project set-domain before changing its routing`
	stub := &stubAuthProjects{fail: errors.New(refusal)}
	if _, err := runProjectRouting(t, stub, "sidecar"); err == nil || err.Error() != refusal {
		t.Fatalf("err = %v", err)
	}
}

// ADR-0036: a Default Project Domain is marked "(default)" in `sc project
// status` (text and JSON) and `sc project list -l`; an explicit one is not.
func TestProjectStatusAndListMarkDefaultProjectDomain(t *testing.T) {
	projects := v2TenantProjects("acme", "10.248.0.0/24", "default", "zp")
	projects[2].Config[meta.KeyV2Domain] = "zp.acme.sc.hase.de"
	stub := &stubAuthProjects{domain: "zp.acme.sc.hase.de", zone: "hase.de", defaultDomain: true}
	config := commandConfig{
		name:         "sandcastle",
		authProjects: stub,
		adminConfig:  scconfig.Admin{Remote: "sc-acme", StoragePool: "default", AuthHostname: "https://idefix.example.dev", AuthToken: "tok", Tenant: "acme"},
		tenantStore:  tenant.MemoryStore{Projects: projects},
		machineStore: fakeMachineStatusStore{},
	}
	stdout, err := executeForTestWithConfig(t, config, "project", "status", "zp")
	if err != nil || !strings.Contains(stdout, "Domain: zp.acme.sc.hase.de (default)   (zone hase.de)") {
		t.Fatalf("status: %v\n%s", err, stdout)
	}
	stdout, err = executeForTestWithConfig(t, config, "--output", "json", "project", "status", "zp")
	if err != nil || !strings.Contains(stdout, `"domainDefault": true`) {
		t.Fatalf("status json: %v\n%s", err, stdout)
	}
	stdout, err = executeForTestWithConfig(t, config, "project", "list", "-l")
	if err != nil || !strings.Contains(stdout, "zp.acme.sc.hase.de (default)") {
		t.Fatalf("list -l: %v\n%s", err, stdout)
	}

	stub.defaultDomain = false
	stdout, err = executeForTestWithConfig(t, config, "project", "list", "-l")
	if err != nil || !strings.Contains(stdout, "zp.acme.sc.hase.de") || strings.Contains(stdout, "(default)") {
		t.Fatalf("explicit list -l: %v\n%s", err, stdout)
	}
	stdout, err = executeForTestWithConfig(t, config, "project", "status", "zp")
	if err != nil || strings.Contains(stdout, "(default)") {
		t.Fatalf("explicit status: %v\n%s", err, stdout)
	}
}
