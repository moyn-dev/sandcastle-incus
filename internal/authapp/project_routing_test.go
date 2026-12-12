package authapp

import (
	"context"
	"errors"
	"net/http"
	"strings"
	"testing"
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
		t.Fatalf("a new claim must route machine: %+v, %v", c, err)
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
	// A released and re-claimed domain starts over at machine routing.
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
		AuthHostname:   "login.sc.hase.de",
		Projects:       &fakeProjectCreator{},
		ProjectDomains: &fakeProjectDomains{},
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

// A Project whose profiles were rendered by an older release has Machine
// NICs without the filters and a cloud-init without the forwarder. Moving it
// to the sidecar must bring its profiles to this release first (ADR-0037
// decision 7 is a precondition of the plain-HTTP leg).
func TestMovingAProjectToTheSidecarRendersItsProfilesFirst(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	if err := UpsertUser(ctx, db, User{UserKey: "acme", GitHubUsername: "acme", Allowlisted: true}); err != nil {
		t.Fatal(err)
	}
	acme, err := CreateCLIToken(ctx, db, "acme", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	addZone(t, db, "hase.de")
	members := &fakeTenantMembershipManager{}
	h := NewHandler(db, HandlerOptions{
		AuthHostname:   "login.sc.hase.de",
		Projects:       &fakeProjectCreator{},
		ProjectDomains: &fakeProjectDomains{},
		TenantMembers:  members,
	})
	if code, _ := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`); code != http.StatusOK {
		t.Fatalf("set-domain: %d", code)
	}
	routing := func() ProjectRouting {
		t.Helper()
		claim, _, err := GetProjectDomainClaim(ctx, db, "acme", "zp")
		if err != nil {
			t.Fatal(err)
		}
		return claim.Routing
	}

	members.renderProjectErr = errors.New("incus is away")
	if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`); code != http.StatusBadGateway {
		t.Fatalf("flip with a failing render: %d %v, want 502", code, out)
	}
	if got := routing(); got != RoutingMachine {
		t.Fatalf("routing after a failed render = %q, want machine", got)
	}

	members.renderProjectErr = nil
	if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`); code != http.StatusOK {
		t.Fatalf("flip: %d %v", code, out)
	}
	if got := strings.Join(members.renderedProjects, ","); got != "acme/zp" {
		t.Fatalf("renders after the flip = %q, want acme/zp", got)
	}

	for _, next := range []string{"sidecar-only", "sidecar", "machine"} {
		if code, out := zoneRequest(t, h, acme, http.MethodPut, "/api/projects/zp/routing", `{"routing":"`+next+`"}`); code != http.StatusOK {
			t.Fatalf("move to %s: %d %v", next, code, out)
		}
	}
	if got := strings.Join(members.renderedProjects, ","); got != "acme/zp" {
		t.Fatalf("renders after moves that do not leave machine routing = %q, want acme/zp", got)
	}
}
