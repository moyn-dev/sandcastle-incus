package authapp

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/config"
)

// sidecarFleet is a fleet whose tenant acme has a sidecar without a legacy
// tailnet publication: the gate admits sidecar routing.
func sidecarFleet() *fakeZoneFleet {
	fleet := newFakeZoneFleet()
	fleet.sidecars = map[string]TenantSidecar{"acme": {Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}}
	return fleet
}

// gatedClaims is the newClaimRouting Serve builds, over fleet and members.
func gatedClaims(db *sql.DB, routing ProjectRouting, fleet *fakeZoneFleet, members *fakeTenantMembershipManager) newClaimRouting {
	return newClaimRouting{routing: routing, gate: sidecarRoutingGate{db: db, check: projectRoutingCheck(fleet), members: members}}
}

// newClaimRoutingHandler is a handler over a fresh database with the Public
// DNS Zone hase.de and acme's token. claims builds the handler's
// newClaimRouting over that database.
func newClaimRoutingHandler(t *testing.T, claims func(*sql.DB) newClaimRouting) (http.Handler, *sql.DB, string) {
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
	return NewHandler(db, HandlerOptions{
		AuthHostname:   "login.sc.hase.de",
		Projects:       &fakeProjectCreator{},
		ProjectDomains: &fakeProjectDomains{},
		newClaims:      claims(db),
	}), db, token
}

func routingOf(t *testing.T, db *sql.DB, project string) ProjectRouting {
	t.Helper()
	c, found, err := GetProjectDomainClaim(context.Background(), db, "acme", project)
	if err != nil || !found {
		t.Fatalf("claim of %s: %+v %v %v", project, c, found, err)
	}
	return c.Routing
}

func claimed(t *testing.T, db *sql.DB, project string) bool {
	t.Helper()
	_, found, err := GetProjectDomainClaim(context.Background(), db, "acme", project)
	if err != nil {
		t.Fatal(err)
	}
	return found
}

// A fresh claim from set-domain or from a project create starts on the
// install's default routing (#376), and the answer says which.
func TestAFreshClaimStartsOnTheInstallDefaultRouting(t *testing.T) {
	for _, want := range ProjectRoutings {
		h, db, token := newClaimRoutingHandler(t, func(db *sql.DB) newClaimRouting {
			return gatedClaims(db, want, sidecarFleet(), &fakeTenantMembershipManager{})
		})
		code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`)
		if code != http.StatusOK || out["routing"] != string(want) || out["routingNote"] != nil {
			t.Fatalf("%s: set-domain: %d %v", want, code, out)
		}
		if got := routingOf(t, db, "zp"); got != want {
			t.Fatalf("%s: set-domain stored %q", want, got)
		}
		code, out = zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web","domain":"eiche.hase.de"}`)
		if code != http.StatusOK || out["routing"] != string(want) {
			t.Fatalf("%s: create: %d %v", want, code, out)
		}
		if got := routingOf(t, db, "web"); got != want {
			t.Fatalf("%s: create stored %q", want, got)
		}
	}
}

// A handler without a sidecar check cannot know that sidecar routing would
// serve, so its fresh claims start on machine routing.
func TestAFreshClaimWithoutASidecarCheckStartsOnMachine(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	h, db, token := newClaimRoutingHandler(t, func(db *sql.DB) newClaimRouting {
		return newClaimRouting{routing: RoutingSidecarOnly, gate: sidecarRoutingGate{db: db, members: members}}
	})
	code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`)
	if code != http.StatusOK || out["routing"] != "machine" || !strings.Contains(fmt.Sprint(out["routingNote"]), "cannot check the tenant sidecar") {
		t.Fatalf("set-domain: %d %v", code, out)
	}
	if got := routingOf(t, db, "zp"); got != RoutingMachine {
		t.Fatalf("stored %q, want machine", got)
	}
	if len(members.ensured) != 0 {
		t.Fatalf("an unchecked claim ensured NIC filters: %v", members.ensured)
	}
}

// Replacing a domain keeps the Project's routing and runs no gate, and a
// claim stored before the default changed keeps its routing: nothing is
// migrated.
func TestAReplacedDomainKeepsItsRouting(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	h, db, token := newClaimRoutingHandler(t, func(db *sql.DB) newClaimRouting {
		return gatedClaims(db, RoutingSidecarOnly, sidecarFleet(), members)
	})
	claim(t, db, "baum.hase.de", "acme", "zp")
	if code, out := zoneRequest(t, h, token, http.MethodGet, "/api/projects/zp/routing", ""); code != http.StatusOK || out["routing"] != "machine" {
		t.Fatalf("an existing claim changed routing: %d %v", code, out)
	}
	code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"eiche.hase.de"}`)
	if code != http.StatusOK || out["routing"] != "machine" {
		t.Fatalf("replace: %d %v", code, out)
	}
	if got := routingOf(t, db, "zp"); got != RoutingMachine {
		t.Fatalf("replace stored %q, want machine", got)
	}
	if len(members.ensured) != 0 {
		t.Fatalf("a replace ran the gate: %v", members.ensured)
	}
	if _, err := SetProjectRouting(context.Background(), db, "acme", "zp", RoutingSidecar); err != nil {
		t.Fatal(err)
	}
	if code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`); code != http.StatusOK || out["routing"] != "sidecar" {
		t.Fatalf("second replace: %d %v", code, out)
	}
}

// A request the claim refuses never reaches the sidecar: no profile is
// re-rendered for a domain outside every zone, one another tenant holds, or
// one the Project already holds.
func TestARefusedClaimRunsNoSidecarGate(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	h, db, token := newClaimRoutingHandler(t, func(db *sql.DB) newClaimRouting {
		return gatedClaims(db, RoutingSidecarOnly, sidecarFleet(), members)
	})
	claim(t, db, "taken.hase.de", "other", "x")
	for _, test := range []struct {
		method, path, body string
		want               int
	}{
		{http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.nosuch.example"}`, http.StatusBadRequest},
		{http.MethodPut, "/api/projects/zp/domain", `{"domain":"taken.hase.de"}`, http.StatusConflict},
		{http.MethodPost, "/api/projects", `{"project":"web","domain":"taken.hase.de"}`, http.StatusConflict},
		{http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de","dryRun":true}`, http.StatusOK},
	} {
		if code, out := zoneRequest(t, h, token, test.method, test.path, test.body); code != test.want {
			t.Fatalf("%s %s %s: %d %v", test.method, test.path, test.body, code, out)
		}
	}
	if len(members.ensured) != 0 {
		t.Fatalf("a refused or dry-run claim re-rendered profiles: %v", members.ensured)
	}
	if claimed(t, db, "zp") || claimed(t, db, "web") {
		t.Fatal("a refused or dry-run claim was stored")
	}
}

// A claim must not fail because sidecar routing is refused. With a legacy
// tailnet publication on the sidecar, or no sidecar at all, it starts on
// machine routing, and the answer names why and the commands that move it
// later.
func TestAFreshClaimFallsBackToMachineWhenTheSidecarRefuses(t *testing.T) {
	fleet := sidecarFleet()
	fleet.legacy = map[string][]string{"acme": {"app.hase.de"}}
	members := &fakeTenantMembershipManager{}
	h, db, token := newClaimRoutingHandler(t, func(db *sql.DB) newClaimRouting {
		return gatedClaims(db, RoutingSidecarOnly, fleet, members)
	})

	code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`)
	if code != http.StatusOK || out["routing"] != "machine" {
		t.Fatalf("set-domain with a legacy publication: %d %v", code, out)
	}
	note := fmt.Sprint(out["routingNote"])
	for _, want := range []string{"legacy sidecar tailnet publications (app.hase.de)", "sc tailnet unpublish", "`sc project routing zp sidecar`", "`sc project routing zp sidecar-only`"} {
		if !strings.Contains(note, want) {
			t.Fatalf("note %q does not contain %q", note, want)
		}
	}
	if got := routingOf(t, db, "zp"); got != RoutingMachine {
		t.Fatalf("stored %q, want machine", got)
	}
	if len(members.ensured) != 0 {
		t.Fatalf("a refused pre-check ensured the NIC filters: %v", members.ensured)
	}

	fleet.legacy = nil
	fleet.sidecars = nil
	code, out = zoneRequest(t, h, token, http.MethodPut, "/api/projects/zq/domain", `{"domain":"wald.hase.de"}`)
	if code != http.StatusOK || out["routing"] != "machine" || !strings.Contains(fmt.Sprint(out["routingNote"]), `tenant "acme" has no sidecar`) {
		t.Fatalf("set-domain without a sidecar: %d %v", code, out)
	}

	fleet.sidecars = sidecarFleet().sidecars
	code, out = zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web","domain":"eiche.hase.de"}`)
	if code != http.StatusOK || out["routing"] != "sidecar-only" || out["routingNote"] != nil {
		t.Fatalf("create without a legacy publication: %d %v", code, out)
	}
	if got := strings.Join(members.ensured, ","); got != "acme" {
		t.Fatalf("the fresh sidecar-only claim ensured the NIC filters of %q, want acme", got)
	}
}

// A sidecar check that fails, rather than refuses, fails an explicit claim
// with 502 and stores nothing: machine routing chosen on a passing outage
// would stay forever.
func TestAFreshClaimFailsWhenTheSidecarCannotBeChecked(t *testing.T) {
	fleet := sidecarFleet()
	fleet.sidecarListErr = errors.New("incus is down")
	h, db, token := newClaimRoutingHandler(t, func(db *sql.DB) newClaimRouting {
		return gatedClaims(db, RoutingSidecarOnly, fleet, &fakeTenantMembershipManager{})
	})
	code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`)
	if code != http.StatusBadGateway || !strings.Contains(fmt.Sprint(out["error"]), "incus is down") {
		t.Fatalf("set-domain: %d %v", code, out)
	}
	code, out = zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web","domain":"eiche.hase.de"}`)
	if code != http.StatusBadGateway {
		t.Fatalf("create: %d %v", code, out)
	}
	if claimed(t, db, "zp") || claimed(t, db, "web") {
		t.Fatal("a claim was stored although its routing could not be decided")
	}
}

// A Default Project Domain is a fresh claim too: it starts on the install
// default. A sidecar check that fails skips the Project for this pass, and
// the next pass claims it.
func TestADefaultProjectDomainStartsOnTheInstallDefaultRouting(t *testing.T) {
	for _, want := range []ProjectRouting{RoutingSidecarOnly, RoutingMachine} {
		ctx := context.Background()
		db, store := backfillFixture(t, 1)
		addZone(t, db, "hase.de")
		fleet := sidecarFleet()
		fleet.sidecarListErr = errors.New("incus is down")
		runner := HTTPRunner{Tenants: store, Admin: config.Admin{IncusProjectPrefix: "sc2"}}
		defaults := defaultDomainClaimer{db: db, projects: &keyedProjectDomains{fakeProjectDomains: &fakeProjectDomains{}, store: store}, authHostname: "login.sc.hase.de", routing: gatedClaims(db, want, fleet, &fakeTenantMembershipManager{})}
		made, _, err := runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
		if want == RoutingSidecarOnly {
			if err == nil || len(made) != 0 {
				t.Fatalf("backfill with the sidecar unreadable: %+v %v", made, err)
			}
			if claims, _ := ListProjectDomainClaims(ctx, db); len(claims) != 0 {
				t.Fatalf("claims stored while the sidecar was unreadable: %+v", claims)
			}
			fleet.sidecarListErr = nil
			made, _, err = runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
		}
		if err != nil || len(made) != 1 {
			t.Fatalf("%s: backfill: %+v %v", want, made, err)
		}
		claims, _ := ListProjectDomainClaims(ctx, db)
		if len(claims) != 1 || claims[0].Routing != want {
			t.Fatalf("%s: claims = %+v", want, claims)
		}
	}
}

// A fresh claim names its routing; only a dry run and a replace may leave
// it out.
func TestClaimProjectDomainNeedsARoutingForAFreshClaim(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	request := ClaimProjectDomainRequest{Domain: "baum.hase.de", Tenant: "acme", Project: "zp", DryRun: true}
	if _, _, err := ClaimProjectDomain(ctx, db, request); err != nil {
		t.Fatalf("dry run: %v", err)
	}
	request.DryRun = false
	if _, _, err := ClaimProjectDomain(ctx, db, request); !errors.Is(err, errNewClaimWithoutRouting) {
		t.Fatalf("fresh claim without routing: %v", err)
	}
	request.Routing = "caddy"
	if _, _, err := ClaimProjectDomain(ctx, db, request); err == nil {
		t.Fatal("a claim with an unknown routing was stored")
	}
	claim(t, db, "baum.hase.de", "acme", "zp")
	if _, _, err := ClaimProjectDomain(ctx, db, ClaimProjectDomainRequest{Domain: "eiche.hase.de", Tenant: "acme", Project: "zp"}); err != nil {
		t.Fatalf("replace without routing: %v", err)
	}
}

func TestPlanServeParsesDefaultProjectRouting(t *testing.T) {
	for value, want := range map[string]ProjectRouting{"": RoutingSidecarOnly, "  ": RoutingSidecarOnly, "machine": RoutingMachine, "Sidecar": RoutingSidecar, "sidecar-only": RoutingSidecarOnly} {
		plan, err := PlanServe(ServeRequest{Address: ":9444", DatabasePath: "/tmp/auth.db", DefaultProjectRouting: value})
		if err != nil || plan.DefaultProjectRouting != want {
			t.Fatalf("%q: %q, %v", value, plan.DefaultProjectRouting, err)
		}
	}
	_, err := PlanServe(ServeRequest{Address: ":9444", DatabasePath: "/tmp/auth.db", DefaultProjectRouting: "caddy"})
	if err == nil || !strings.Contains(err.Error(), `--default-project-routing: unknown routing "caddy"`) {
		t.Fatalf("invalid routing: %v", err)
	}
}
