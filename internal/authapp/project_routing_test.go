package authapp

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"log"
	"net/http"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func TestParseProjectRouting(t *testing.T) {
	for value, want := range map[string]ProjectRouting{"machine": RoutingMachine, " Sidecar ": RoutingSidecar, "sidecar-only": RoutingSidecarOnly} {
		if got, err := ParseProjectRouting(value); err != nil || got != want {
			t.Fatalf("%q: %q, %v", value, got, err)
		}
	}
	for _, value := range []string{"", "sidecar_only", "caddy"} {
		if _, err := ParseProjectRouting(value); err == nil {
			t.Fatalf("%q accepted", value)
		}
	}
}

func TestSetProjectRoutingLivesOnTheDomainClaim(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	var noDomain *ProjectRoutingNoDomainError
	if _, err := SetProjectRouting(ctx, db, "acme", "zp", RoutingSidecar); !errors.As(err, &noDomain) {
		t.Fatalf("routing without a claim: %v", err)
	}
	claim(t, db, "baum.hase.de", "acme", "zp")
	if c, _, err := GetProjectDomainClaim(ctx, db, "acme", "zp"); err != nil || c.Routing != RoutingMachine {
		t.Fatalf("a claim that names no routing must store machine: %+v, %v", c, err)
	}
	previous, err := SetProjectRouting(ctx, db, "acme", "zp", RoutingSidecar)
	if err != nil || previous != RoutingMachine {
		t.Fatalf("set: previous %q, %v", previous, err)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "zp"); c.Routing != RoutingSidecar {
		t.Fatalf("stored routing = %q", c.Routing)
	}
	// Replacing the domain (set-domain) keeps the routing.
	if _, _, err := ClaimProjectDomain(ctx, db, ClaimProjectDomainRequest{Domain: "eiche.hase.de", Tenant: "acme", Project: "zp"}); err != nil {
		t.Fatal(err)
	}
	if claims, _ := ListProjectDomainClaims(ctx, db); len(claims) != 1 || claims[0].Domain != "eiche.hase.de" || claims[0].Routing != RoutingSidecar {
		t.Fatalf("claims after set-domain = %+v", claims)
	}
	// A released and re-claimed domain starts over at the routing its claim
	// names, machine when it names none.
	if _, _, err := ReleaseProjectDomainClaim(ctx, db, "acme", "zp"); err != nil {
		t.Fatal(err)
	}
	claim(t, db, "baum.hase.de", "acme", "zp")
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "zp"); c.Routing != RoutingMachine {
		t.Fatalf("re-claimed routing = %q", c.Routing)
	}
	if _, err := SetProjectRouting(ctx, db, "acme", "zp", ProjectRouting("caddy")); err == nil {
		t.Fatal("an unknown routing was stored")
	}
}

func TestMigrateAddsProjectRoutingAsMachine(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	claim(t, db, "baum.hase.de", "acme", "zp")
	if _, err := db.ExecContext(ctx, "ALTER TABLE project_domain_claims DROP COLUMN routing"); err != nil {
		t.Fatal(err)
	}
	if err := Migrate(ctx, db); err != nil {
		t.Fatal(err)
	}
	if c, found, err := GetProjectDomainClaim(ctx, db, "acme", "zp"); err != nil || !found || c.Routing != RoutingMachine {
		t.Fatalf("claim after migration = %+v, %v, %v", c, found, err)
	}
}

func TestProjectRoutingAPI(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	for _, user := range []User{{UserKey: "acme", GitHubUsername: "acme", Allowlisted: true}, {UserKey: "beta", GitHubUsername: "beta", Allowlisted: true}} {
		if err := UpsertUser(ctx, db, user); err != nil {
			t.Fatal(err)
		}
	}
	acme, err := CreateCLIToken(ctx, db, "acme", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	beta, err := CreateCLIToken(ctx, db, "beta", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	addZone(t, db, "hase.de")
	var changed []string
	h := NewHandler(db, HandlerOptions{
		AuthHostname:          "login.sc.hase.de",
		Projects:              &fakeProjectCreator{},
		ProjectDomains:        &fakeProjectDomains{},
		DefaultProjectRouting: RoutingMachine,
		ProjectRoutingChanged: func(_ context.Context, tenantName, project string) {
			changed = append(changed, tenantName+"/"+project)
		},
	})

	if code, out := zoneRequest(t, h, acme, http.MethodGet, "/api/projects/zp/routing", ""); code != http.StatusOK || out["routing"] != "machine" || out["domain"] != nil {
		t.Fatalf("get without a domain: %d %v", code, out)
	}
	if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`); code != http.StatusConflict || out["error"] != `project "zp" has no project domain; claim one with sc project set-domain before changing its routing` {
		t.Fatalf("set without a domain: %d %v", code, out)
	}
	if code, _ := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`); code != http.StatusOK {
		t.Fatalf("set-domain: %d", code)
	}
	if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"bogus"}`); code != http.StatusBadRequest {
		t.Fatalf("unknown routing: %d %v", code, out)
	}
	code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`)
	if code != http.StatusOK || out["routing"] != "sidecar" || out["previous"] != "machine" || out["changed"] != true || out["domain"] != "baum.hase.de" {
		t.Fatalf("flip: %d %v", code, out)
	}
	if len(changed) != 1 || changed[0] != "acme/zp" {
		t.Fatalf("hook calls after the flip = %v", changed)
	}
	if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`); code != http.StatusOK || out["changed"] != nil {
		t.Fatalf("same routing again: %d %v", code, out)
	}
	if len(changed) != 1 {
		t.Fatalf("an unchanged routing ran the hook: %v", changed)
	}
	if code, out := zoneRequest(t, h, acme, http.MethodGet, "/api/projects/zp/routing", ""); code != http.StatusOK || out["routing"] != "sidecar" {
		t.Fatalf("get after the flip: %d %v", code, out)
	}
	// Another tenant's request acts on its own tenant, never on acme's claim.
	if code, _ := zoneRequest(t, h, beta, http.MethodPut, "/api/projects/zp/routing", `{"routing":"machine"}`); code != http.StatusConflict {
		t.Fatalf("beta flipped a project it has no claim for: %d", code)
	}
	if code, out := zoneRequest(t, h, beta, http.MethodPut, "/api/projects/zp/routing?tenant=acme", `{"routing":"machine"}`); code == http.StatusOK {
		t.Fatalf("beta reached acme's project: %d %v", code, out)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "zp"); c.Routing != RoutingSidecar {
		t.Fatalf("acme's routing changed to %q", c.Routing)
	}
}

// routingTestHandler is a handler with one tenant, acme, whose Project zp
// has a Project Domain and machine routing.
func routingTestHandler(t *testing.T, members *fakeTenantMembershipManager, check func(context.Context, string, string, ProjectRouting) error) (h http.Handler, token string, routing func() ProjectRouting) {
	t.Helper()
	ctx := context.Background()
	db := newClaimsTestDB(t)
	if err := UpsertUser(ctx, db, User{UserKey: "acme", GitHubUsername: "acme", Allowlisted: true}); err != nil {
		t.Fatal(err)
	}
	token, err := CreateCLIToken(ctx, db, "acme", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	addZone(t, db, "hase.de")
	h = NewHandler(db, HandlerOptions{
		AuthHostname:        "login.sc.hase.de",
		Projects:            &fakeProjectCreator{},
		ProjectDomains:      &fakeProjectDomains{},
		TenantMembers:       members,
		ProjectRoutingCheck: check,
		// The moves under test start from machine routing.
		DefaultProjectRouting: RoutingMachine,
	})
	if code, _ := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`); code != http.StatusOK {
		t.Fatalf("set-domain: %d", code)
	}
	return h, token, func() ProjectRouting {
		t.Helper()
		claim, _, err := GetProjectDomainClaim(ctx, db, "acme", "zp")
		if err != nil {
			t.Fatal(err)
		}
		return claim.Routing
	}
}

// Every Project of a tenant shares one bridge, so an unfiltered Machine NIC
// in any of them can read the plain-HTTP leg of a sidecar-routed Project
// (ADR-0037 decision 7). Each request that ends in sidecar routing must
// ensure the filters for the whole tenant, so that an operator can repair a
// tenant by setting the routing again.
func TestSidecarRoutingEnsuresTheTenantsMachineNICFilters(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	h, acme, routing := routingTestHandler(t, members, nil)
	put := func(next string) (int, map[string]any) {
		t.Helper()
		return zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"`+next+`"}`)
	}

	members.nicFiltersErr = errors.New("incus is away")
	if code, out := put("sidecar"); code != http.StatusBadGateway {
		t.Fatalf("flip with a failing ensure: %d %v, want 502", code, out)
	}
	if got := routing(); got != RoutingMachine {
		t.Fatalf("routing after a failed ensure = %q, want machine", got)
	}

	members.nicFiltersErr = nil
	members.nicFilters = tenant.MachineNICFilters{Tenant: "acme", Rendered: []string{"web", "zp"}}
	code, out := put("sidecar")
	if code != http.StatusOK {
		t.Fatalf("flip: %d %v", code, out)
	}
	if got := fmt.Sprint(out["rendered_projects"]); got != "[web zp]" {
		t.Fatalf("rendered_projects = %s, want the sibling project too", got)
	}

	members.nicFilters = tenant.MachineNICFilters{Tenant: "acme"}
	members.ensured = nil
	for _, next := range []string{"sidecar", "sidecar-only", "sidecar-only", "sidecar"} {
		if code, out := put(next); code != http.StatusOK {
			t.Fatalf("move to %s: %d %v", next, code, out)
		}
	}
	if got := strings.Join(members.ensured, ","); got != "acme,acme,acme,acme" {
		t.Fatalf("ensures over a repeat and moves between sidecar modes = %q, want one each", got)
	}
	members.ensured = nil
	if code, out := put("machine"); code != http.StatusOK {
		t.Fatalf("move to machine: %d %v", code, out)
	}
	if len(members.ensured) != 0 {
		t.Fatalf("a move to machine routing ensured the filters: %v", members.ensured)
	}
}

// A NIC the render does not reach, such as one on a hand-built default
// profile, must refuse the routing and say what to change.
func TestSidecarRoutingIsRefusedWhileAMachineNICIsUnfiltered(t *testing.T) {
	members := &fakeTenantMembershipManager{nicFilters: tenant.MachineNICFilters{
		Tenant:     "acme",
		Unfiltered: []tenant.UnfilteredNIC{{Project: "demos", IncusProject: "sc2-acme-demos", Device: "eth0"}},
	}}
	h, acme, routing := routingTestHandler(t, members, nil)
	code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`)
	if code != http.StatusConflict {
		t.Fatalf("flip with an unfiltered NIC: %d %v, want 409", code, out)
	}
	message := fmt.Sprint(out["error"])
	for _, want := range []string{"profile default in project demos (sc2-acme-demos)", "incus profile device set default eth0 security.ipv4_filtering=true security.mac_filtering=true --project sc2-acme-demos"} {
		if !strings.Contains(message, want) {
			t.Fatalf("refusal %q does not contain %q", message, want)
		}
	}
	if got := routing(); got != RoutingMachine {
		t.Fatalf("routing after the refusal = %q, want machine", got)
	}
}

// A request the deployment's pre-check refuses must not change any profile.
func TestARefusedSidecarMoveDoesNotEnsureTheFilters(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	refuse := func(context.Context, string, string, ProjectRouting) error {
		return &LegacyTailnetPublicationError{Tenant: "acme", Hostnames: []string{"old.acme.ts.net"}}
	}
	h, acme, _ := routingTestHandler(t, members, refuse)
	if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`); code != http.StatusConflict {
		t.Fatalf("flip with a failing pre-check: %d %v, want 409", code, out)
	}
	if len(members.ensured) != 0 {
		t.Fatalf("a refused move ensured the filters: %v", members.ensured)
	}
}

// A request that is refused after the filter pass has re-rendered profiles
// already. The answer and the Auth App log must name those projects, because
// a render replaces what a tenant changed in a profile.
func TestARefusedSidecarRoutingNamesTheProfilesItReRendered(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	h, acme, _ := routingTestHandler(t, members, nil)
	var logged bytes.Buffer
	previous := log.Writer()
	log.SetOutput(&logged)
	t.Cleanup(func() { log.SetOutput(previous) })

	for name, test := range map[string]struct {
		filters tenant.MachineNICFilters
		err     error
		status  int
	}{
		"a NIC stays unfiltered": {tenant.MachineNICFilters{
			Tenant: "acme", Rendered: []string{"web", "zp"},
			Unfiltered: []tenant.UnfilteredNIC{{Project: "demos", IncusProject: "sc2-acme-demos", Device: "eth0"}},
		}, nil, http.StatusConflict},
		"the render fails part way": {tenant.MachineNICFilters{Tenant: "acme", Rendered: []string{"web", "zp"}}, errors.New("incus is away"), http.StatusBadGateway},
	} {
		logged.Reset()
		members.nicFilters, members.nicFiltersErr = test.filters, test.err
		code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`)
		if code != test.status {
			t.Fatalf("%s: %d %v, want %d", name, code, out, test.status)
		}
		if got := fmt.Sprint(out["rendered_projects"]); got != "[web zp]" {
			t.Fatalf("%s: rendered_projects = %s, want [web zp]", name, got)
		}
		for where, text := range map[string]string{"refusal": fmt.Sprint(out["error"]), "log": logged.String()} {
			if !strings.Contains(text, "the profiles of web, zp") {
				t.Fatalf("%s: the %s does not name the re-rendered projects: %q", name, where, text)
			}
		}
	}
}

// A refusal stores nothing, so a Project that routes through the sidecar
// already keeps doing so. The refusal must say that it stays exposed, and
// must not say so for a Project that is still on machine routing.
func TestTheRefusalNamesTheProjectsStillOnTheSidecar(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	h, acme, routing := routingTestHandler(t, members, nil)
	put := func() string {
		t.Helper()
		code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`)
		if code != http.StatusConflict {
			t.Fatalf("routing with an unfiltered NIC: %d %v, want 409", code, out)
		}
		return fmt.Sprint(out["error"])
	}
	unfiltered := tenant.MachineNICFilters{
		Tenant:     "acme",
		Unfiltered: []tenant.UnfilteredNIC{{Project: "demos", IncusProject: "sc2-acme-demos", Device: "eth0"}},
	}
	const exposed = "still route through the sidecar and stay exposed to these NICs until they are filtered: zp"

	members.nicFilters = unfiltered
	if message := put(); strings.Contains(message, "exposed") {
		t.Fatalf("refusal for a Project on machine routing says it is exposed: %q", message)
	}

	members.nicFilters = tenant.MachineNICFilters{Tenant: "acme"}
	if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`); code != http.StatusOK {
		t.Fatalf("move to sidecar: %d %v", code, out)
	}
	members.nicFilters = unfiltered
	if message := put(); !strings.Contains(message, exposed) {
		t.Fatalf("refusal %q does not say %q", message, exposed)
	}
	if got := routing(); got != RoutingSidecar {
		t.Fatalf("routing after the refusal = %q, want sidecar", got)
	}
}
