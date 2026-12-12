package authapp

import (
	"context"
	"database/sql"
	"fmt"
	"net/http"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/config"
)

// newClaimRoutingHandler is a handler over a fresh database with the Public
// DNS Zone hase.de and acme's token. options carry the routing under test.
func newClaimRoutingHandler(t *testing.T, options HandlerOptions) (http.Handler, *sql.DB, string) {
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
	options.AuthHostname = "login.sc.hase.de"
	options.Projects = &fakeProjectCreator{}
	options.ProjectDomains = &fakeProjectDomains{}
	return NewHandler(db, options), db, token
}

func routingOf(t *testing.T, db *sql.DB, project string) ProjectRouting {
	t.Helper()
	c, found, err := GetProjectDomainClaim(context.Background(), db, "acme", project)
	if err != nil || !found {
		t.Fatalf("claim of %s: %+v %v %v", project, c, found, err)
	}
	return c.Routing
}

// A fresh claim from set-domain or from a project create starts on the
// install's default routing, sidecar-only unless the install names another
// (#376), and the answer says which.
func TestAFreshClaimStartsOnTheInstallDefaultRouting(t *testing.T) {
	for _, test := range []struct {
		name     string
		fallback ProjectRouting
		want     ProjectRouting
	}{
		{"install names none", "", RoutingSidecarOnly},
		{"install names machine", RoutingMachine, RoutingMachine},
		{"install names sidecar", RoutingSidecar, RoutingSidecar},
	} {
		h, db, token := newClaimRoutingHandler(t, HandlerOptions{DefaultProjectRouting: test.fallback})
		code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`)
		if code != http.StatusOK || out["routing"] != string(test.want) || out["routingNote"] != nil {
			t.Fatalf("%s: set-domain: %d %v", test.name, code, out)
		}
		if got := routingOf(t, db, "zp"); got != test.want {
			t.Fatalf("%s: set-domain stored %q, want %q", test.name, got, test.want)
		}
		code, out = zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web","domain":"eiche.hase.de"}`)
		if code != http.StatusOK || out["routing"] != string(test.want) {
			t.Fatalf("%s: create: %d %v", test.name, code, out)
		}
		if got := routingOf(t, db, "web"); got != test.want {
			t.Fatalf("%s: create stored %q, want %q", test.name, got, test.want)
		}
	}
}

// Replacing a domain keeps the Project's routing, and a claim stored before
// the default changed keeps its routing: nothing is migrated.
func TestAReplacedDomainKeepsItsRouting(t *testing.T) {
	h, db, token := newClaimRoutingHandler(t, HandlerOptions{})
	claim(t, db, "baum.hase.de", "acme", "zp")
	if got := routingOf(t, db, "zp"); got != RoutingMachine {
		t.Fatalf("existing claim routing = %q", got)
	}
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
	if _, err := SetProjectRouting(context.Background(), db, "acme", "zp", RoutingSidecar); err != nil {
		t.Fatal(err)
	}
	if code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/domain", `{"domain":"baum.hase.de"}`); code != http.StatusOK || out["routing"] != "sidecar" {
		t.Fatalf("second replace: %d %v", code, out)
	}
}

// A claim must not fail because sidecar routing is unavailable. With a
// legacy tailnet publication on the sidecar it starts on machine routing,
// and the answer names why and the commands that move it later.
func TestAFreshClaimFallsBackToMachineWhenTheSidecarRefuses(t *testing.T) {
	fleet := newFakeZoneFleet()
	fleet.sidecars = map[string]TenantSidecar{"acme": {Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}}
	fleet.legacy = map[string][]string{"acme": {"app.hase.de"}}
	members := &fakeTenantMembershipManager{}
	h, db, token := newClaimRoutingHandler(t, HandlerOptions{ProjectRoutingCheck: projectRoutingCheck(fleet), TenantMembers: members})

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
	code, out = zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web","domain":"eiche.hase.de"}`)
	if code != http.StatusOK || out["routing"] != "sidecar-only" || out["routingNote"] != nil {
		t.Fatalf("create without a legacy publication: %d %v", code, out)
	}
	if got := strings.Join(members.ensured, ","); got != "acme" {
		t.Fatalf("the fresh sidecar-only claim ensured the NIC filters of %q, want acme", got)
	}
}

// A Default Project Domain is a fresh claim too: it starts on the install
// default.
func TestADefaultProjectDomainStartsOnTheInstallDefaultRouting(t *testing.T) {
	for _, test := range []struct {
		fallback ProjectRouting
		want     ProjectRouting
	}{{"", RoutingSidecarOnly}, {RoutingMachine, RoutingMachine}} {
		ctx := context.Background()
		db, store := backfillFixture(t, 1)
		addZone(t, db, "hase.de")
		runner := HTTPRunner{Tenants: store, Admin: config.Admin{IncusProjectPrefix: "sc2"}}
		defaults := defaultDomainClaimer{db: db, projects: &keyedProjectDomains{fakeProjectDomains: &fakeProjectDomains{}, store: store}, authHostname: "login.sc.hase.de", routing: newClaimRouting{fallback: test.fallback}}
		claimed, _, err := runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
		if err != nil || len(claimed) != 1 {
			t.Fatalf("backfill: %+v %v", claimed, err)
		}
		claims, _ := ListProjectDomainClaims(ctx, db)
		if len(claims) != 1 || claims[0].Routing != test.want {
			t.Fatalf("default %q: claims = %+v, want routing %q", test.fallback, claims, test.want)
		}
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
