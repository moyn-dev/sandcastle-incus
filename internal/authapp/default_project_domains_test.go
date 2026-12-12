package authapp

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func TestDefaultProjectDomain(t *testing.T) {
	long63 := strings.Repeat("a", 63)
	for _, tc := range []struct {
		project, suffix, auth string
		want                  string
	}{
		{"default", "thies", "gutemine.moyn.dev", "default.thies.gutemine.moyn.dev"},
		{"API", "Team", "Gutemine.Moyn.Dev.", "api.team.gutemine.moyn.dev"},
		{"boxes", "team.eu", "sc.example.com", "boxes.team.eu.sc.example.com"},
		{"", "thies", "gutemine.moyn.dev", ""},
		{"default", "", "gutemine.moyn.dev", ""},
		{"default", "thies", "", ""},
		{"bad_label", "thies", "gutemine.moyn.dev", ""},
		{"-dash", "thies", "gutemine.moyn.dev", ""},
		{long63 + "a", "thies", "gutemine.moyn.dev", ""},
		{long63, long63, long63 + "." + long63 + "." + strings.Repeat("b", 60), ""},
		{long63, long63, long63 + "." + strings.Repeat("b", 61), long63 + "." + long63 + "." + long63 + "." + strings.Repeat("b", 61)},
	} {
		got, ok := DefaultProjectDomain(tc.project, tc.suffix, tc.auth)
		if got != tc.want || ok != (tc.want != "") {
			t.Errorf("DefaultProjectDomain(%q, %q, %q) = %q, %v; want %q", tc.project, tc.suffix, tc.auth, got, ok, tc.want)
		}
	}
}

// defaultDomainsStore is the tenant listing the handler reads the Tenant DNS
// Suffix and the Incus domain key from: tenant acme, suffix castle, projects
// web and api (api already carrying a domain key).
func defaultDomainsStore() fakeReconcileStore {
	app := func(name string, extra map[string]string) tenant.IncusProject {
		cfg := map[string]string{meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme", meta.KeyV2Suffix: "castle"}
		for k, v := range extra {
			cfg[k] = v
		}
		return tenant.IncusProject{Name: name, Config: cfg}
	}
	return fakeReconcileStore{projects: []tenant.IncusProject{
		app("sc2-acme-web", nil),
		app("sc2-acme-api", map[string]string{meta.KeyV2Domain: "api.hase.de"}),
	}}
}

func defaultDomainsHandler(t *testing.T, on bool, domains *fakeProjectDomains) (http.Handler, *sql.DB, string) {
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
	h := NewHandler(db, HandlerOptions{
		AuthHostname:          "login.sc.hase.de",
		RouteBaseDomain:       "routes.hase.de",
		Projects:              &fakeProjectCreator{},
		ProjectDomains:        domains,
		Tenants:               defaultDomainsStore(),
		Admin:                 config.Admin{IncusProjectPrefix: "sc2"},
		DefaultProjectDomains: on,
	})
	return h, db, token
}

const webDefault = "web.castle.login.sc.hase.de"

// Off (the default): a new Project claims nothing and Incus sees no domain
// write; unset-domain on a domainless Project only clears the key.
func TestDefaultProjectDomains_OffLeavesBehaviourUnchanged(t *testing.T) {
	domains := &fakeProjectDomains{}
	h, db, token := defaultDomainsHandler(t, false, domains)
	code, out := zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web"}`)
	if code != http.StatusOK || out["domain"] != nil {
		t.Fatalf("create: %d %v", code, out)
	}
	if claims, _ := ListProjectDomainClaims(context.Background(), db); len(claims) != 0 || len(domains.calls) != 0 {
		t.Fatalf("defaults off claimed: %+v %v", claims, domains.calls)
	}
	code, out = zoneRequest(t, h, token, http.MethodDelete, "/api/projects/web/domain", "")
	if code != http.StatusOK || out["domain"] != nil || strings.Join(domains.calls, ",") != "set acme/web " {
		t.Fatalf("unset: %d %v %v", code, out, domains.calls)
	}
}

// On: a new Project claims its default through the set-domain path, GET
// reports it as default, set-domain replaces it with an explicit domain,
// unset-domain returns to the default, and unsetting the default is refused.
func TestDefaultProjectDomains_Lifecycle(t *testing.T) {
	ctx := context.Background()
	domains := &fakeProjectDomains{}
	h, db, token := defaultDomainsHandler(t, true, domains)

	code, out := zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web"}`)
	if code != http.StatusOK || out["domain"] != webDefault || out["zone"] != "hase.de" {
		t.Fatalf("create: %d %v", code, out)
	}
	if strings.Join(domains.calls, ",") != "set acme/web "+webDefault {
		t.Fatalf("create calls = %v", domains.calls)
	}
	if c, found, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); !found || !c.Default || c.Domain != webDefault {
		t.Fatalf("claim = %+v %v", c, found)
	}
	if code, out := zoneRequest(t, h, token, http.MethodGet, "/api/projects/web/domain", ""); code != http.StatusOK || out["default"] != true || out["domain"] != webDefault {
		t.Fatalf("get: %d %v", code, out)
	}

	code, out = zoneRequest(t, h, token, http.MethodDelete, "/api/projects/web/domain", "")
	if code != http.StatusBadRequest || out["error"] != "project web uses its default project domain "+webDefault+"; unset-domain only releases a domain set with set-domain" {
		t.Fatalf("unset default: %d %v", code, out)
	}
	if _, found, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); !found {
		t.Fatal("refused unset released the default")
	}

	domains.calls = nil
	if code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/web/domain", `{"domain":"baum.hase.de"}`); code != http.StatusOK || out["domain"] != "baum.hase.de" || out["default"] != nil {
		t.Fatalf("set explicit: %d %v", code, out)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); c.Domain != "baum.hase.de" || c.Default {
		t.Fatalf("claim after set = %+v", c)
	}
	if code, out := zoneRequest(t, h, token, http.MethodGet, "/api/projects/web/domain", ""); code != http.StatusOK || out["default"] != nil {
		t.Fatalf("get explicit: %d %v", code, out)
	}

	if code, out := zoneRequest(t, h, token, http.MethodDelete, "/api/projects/web/domain?dryRun=1", ""); code != http.StatusOK || out["released"] != "baum.hase.de" || out["domain"] != webDefault || out["default"] != true {
		t.Fatalf("unset dry run: %d %v", code, out)
	}
	domains.calls = nil
	code, out = zoneRequest(t, h, token, http.MethodDelete, "/api/projects/web/domain", "")
	if code != http.StatusOK || out["released"] != "baum.hase.de" || out["domain"] != webDefault || out["default"] != true {
		t.Fatalf("unset explicit: %d %v", code, out)
	}
	if strings.Join(domains.calls, ",") != "set acme/web "+webDefault {
		t.Fatalf("unset calls = %v (the default replaces the key; it is never cleared in between)", domains.calls)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); c.Domain != webDefault || !c.Default {
		t.Fatalf("claim after unset = %+v", c)
	}
}

// A Default claim never replaces an explicit one, so a backfill racing a
// set-domain cannot undo it.
func TestClaimProjectDomain_DefaultNeverReplacesExplicit(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	claim(t, db, "baum.hase.de", "acme", "web")
	_, _, err := ClaimProjectDomain(ctx, db, ClaimProjectDomainRequest{Domain: webDefault, Tenant: "acme", Project: "web", Default: true, Routing: RoutingMachine})
	if !errors.Is(err, ErrProjectHasExplicitDomain) {
		t.Fatalf("err = %v", err)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); c.Domain != "baum.hase.de" || c.Default {
		t.Fatalf("explicit claim lost: %+v", c)
	}
}

// The Incus write fails: the default claim does not outlive it.
func TestDefaultProjectDomains_IncusFailureReleasesClaim(t *testing.T) {
	domains := &fakeProjectDomains{fail: errors.New("incus exploded")}
	h, db, token := defaultDomainsHandler(t, true, domains)
	if code, out := zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web"}`); code != http.StatusOK || out["domain"] != nil {
		t.Fatalf("create must succeed without its default: %d %v", code, out)
	}
	if claims, _ := ListProjectDomainClaims(context.Background(), db); len(claims) != 0 {
		t.Fatalf("claim survived the failed Incus write: %+v", claims)
	}
}

func backfillFixture(t *testing.T, projects int) (*sql.DB, fakeReconcileStore) {
	t.Helper()
	db := newClaimsTestDB(t)
	var store fakeReconcileStore
	for i := 0; i < projects; i++ {
		store.projects = append(store.projects, tenant.IncusProject{
			Name:   "sc2-acme-p" + string(rune('a'+i)),
			Config: map[string]string{meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme", meta.KeyV2Suffix: "castle"},
		})
	}
	return db, store
}

// The backfill claims every Project without a domain up to the weekly
// budget, claims nothing more once converged, and skips a Project that
// carries an Incus domain key or already holds an explicit claim.
func TestDefaultProjectDomainBackfill_Idempotent(t *testing.T) {
	ctx := context.Background()
	db, store := backfillFixture(t, 3)
	addZone(t, db, "hase.de")
	store.projects = append(store.projects,
		tenant.IncusProject{Name: "sc2-acme-keyed", Config: map[string]string{meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme", meta.KeyV2Suffix: "castle", meta.KeyV2Domain: "keyed.hase.de"}},
		tenant.IncusProject{Name: "sc2-acme-explicit", Config: map[string]string{meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme", meta.KeyV2Suffix: "castle"}},
	)
	claim(t, db, "explicit.hase.de", "acme", "explicit")
	domains := &keyedProjectDomains{fakeProjectDomains: &fakeProjectDomains{}, store: store}
	runner := HTTPRunner{Tenants: store, Admin: config.Admin{IncusProjectPrefix: "sc2"}}
	defaults := defaultDomainClaimer{db: db, projects: domains, authHostname: "login.sc.hase.de", routeBaseDomain: "login.sc.hase.de"}

	first, blocked, err := runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
	if err != nil || blocked || len(first) != 3 {
		t.Fatalf("first pass: %d claims, blocked %v, %v", len(first), blocked, err)
	}
	calls := len(domains.calls)
	second, blocked, err := runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
	if err != nil || blocked || len(second) != 0 || len(domains.calls) != calls {
		t.Fatalf("converged pass claimed %+v (calls %v), blocked %v, %v", second, domains.calls[calls:], blocked, err)
	}
	claims, _ := ListProjectDomainClaims(ctx, db)
	if len(claims) != 4 {
		t.Fatalf("claims = %+v", claims)
	}
	for _, c := range claims {
		switch c.Project {
		case "keyed":
			t.Fatalf("project with an Incus domain key was claimed: %+v", c)
		case "explicit":
			if c.Default || c.Domain != "explicit.hase.de" {
				t.Fatalf("explicit claim touched: %+v", c)
			}
		default:
			if !c.Default || c.Domain != c.Project+".castle.login.sc.hase.de" {
				t.Fatalf("backfilled claim = %+v", c)
			}
		}
	}
}

// The install makes at most defaultDomainWeeklyBudget new default claims in
// any 7 days, counted across creation, first login and the backfill. Past
// the budget a new Project gets no default (and no error), the backfill
// reports itself blocked, a held default still heals, and once the oldest
// claims age out of the window the backfill picks the rest up.
func TestDefaultProjectDomains_WeeklyBudget(t *testing.T) {
	ctx := context.Background()
	now := time.Date(2026, 12, 1, 12, 0, 0, 0, time.UTC)
	oldNow := timeNow
	timeNow = func() time.Time { return now }
	t.Cleanup(func() { timeNow = oldNow })

	db, store := backfillFixture(t, defaultDomainWeeklyBudget+2)
	addZone(t, db, "hase.de")
	domains := &keyedProjectDomains{fakeProjectDomains: &fakeProjectDomains{}, store: store}
	runner := HTTPRunner{Tenants: store, Admin: config.Admin{IncusProjectPrefix: "sc2"}}
	defaults := defaultDomainClaimer{db: db, projects: domains, authHostname: "login.sc.hase.de"}

	// One claim eight days ago is outside the window and does not count.
	now = now.Add(-8 * 24 * time.Hour)
	if _, created, err := defaults.claim(ctx, "acme", "pa", "castle", ""); err != nil || !created {
		t.Fatalf("old claim: %v %v", created, err)
	}
	now = now.Add(8 * 24 * time.Hour)

	made, blocked, err := runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
	if err != nil || !blocked || len(made) != defaultDomainWeeklyBudget {
		t.Fatalf("backfill: %d claims, blocked %v, %v", len(made), blocked, err)
	}
	last := "sc2-acme-p" + string(rune('a'+defaultDomainWeeklyBudget+1))
	if c, found, _ := GetProjectDomainClaim(ctx, db, "acme", strings.TrimPrefix(last, "sc2-acme-")); found {
		t.Fatalf("claim past the budget: %+v", c)
	}

	if _, _, err := defaults.claim(ctx, "acme", "fresh", "castle", ""); !errors.Is(err, errDefaultDomainBudget) {
		t.Fatalf("new claim past the budget: %v", err)
	}
	if _, created, err := defaults.claim(ctx, "acme", "pb", "castle", ""); err != nil || created {
		t.Fatalf("held default must still heal past the budget: %v %v", created, err)
	}

	now = now.Add(7*24*time.Hour + time.Second)
	made, blocked, err = runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
	if err != nil || blocked || len(made) != 1 || made[0].Domain != strings.TrimPrefix(last, "sc2-acme-")+".castle.login.sc.hase.de" {
		t.Fatalf("backfill after the window: %+v, blocked %v, %v", made, blocked, err)
	}
}

// Project creation past the budget succeeds without a default and says
// nothing to the user; the backfill claims it later.
func TestDefaultProjectDomains_CreationPastBudgetSkipsSilently(t *testing.T) {
	ctx := context.Background()
	domains := &fakeProjectDomains{}
	h, db, token := defaultDomainsHandler(t, true, domains)
	for i := 0; i < defaultDomainWeeklyBudget; i++ {
		if _, err := db.ExecContext(ctx, `INSERT INTO default_domain_claim_log (domain, tenant, project, created_at) VALUES (?, 'other', ?, ?)`,
			fmt.Sprintf("p%d.other.login.sc.hase.de", i), fmt.Sprintf("p%d", i), timeNow().UTC().Format(time.RFC3339)); err != nil {
			t.Fatal(err)
		}
	}
	code, out := zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web"}`)
	if code != http.StatusOK || out["domain"] != nil || out["error"] != nil {
		t.Fatalf("create past the budget: %d %v", code, out)
	}
	if _, found, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); found || len(domains.calls) != 0 {
		t.Fatalf("claimed past the budget (calls %v)", domains.calls)
	}
}

// Without a Public DNS Zone covering the Auth Hostname the backfill claims
// nothing and says why; the loop logs it instead of failing.
func TestDefaultProjectDomainBackfill_NoZoneForAuthHostname(t *testing.T) {
	ctx := context.Background()
	db, store := backfillFixture(t, 1)
	addZone(t, db, "igel.de")
	domains := &fakeProjectDomains{}
	runner := HTTPRunner{Tenants: store, Admin: config.Admin{IncusProjectPrefix: "sc2"}}
	defaults := defaultDomainClaimer{db: db, projects: domains, authHostname: "login.sc.hase.de"}
	claimed, _, err := runner.backfillDefaultProjectDomainsOnce(ctx, defaults)
	if !errors.Is(err, errNoZoneForAuthHostname) || len(claimed) != 0 || len(domains.calls) != 0 {
		t.Fatalf("claimed %+v, calls %v, err %v", claimed, domains.calls, err)
	}
}

type initialProjectProvisioner struct{}

func (initialProjectProvisioner) EnsurePersonalTenant(_ context.Context, user User, _ ProvisionOptions) (PersonalTenantResult, error) {
	return PersonalTenantResult{UserKey: user.UserKey, Tenant: "acme", CurrentProject: "web", Token: "t"}, nil
}

// First login provisions the initial Project; with defaults on it claims the
// Project's Default Project Domain, and a re-login claims nothing new.
func TestDefaultProjectDomains_InitialProjectAtFirstLogin(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	if err := UpsertUser(ctx, db, User{UserKey: "acme", GitHubUsername: "acme", Allowlisted: true}); err != nil {
		t.Fatal(err)
	}
	domains := &fakeProjectDomains{}
	h := handler{
		db: db, provisioner: initialProjectProvisioner{}, projectDomains: domains, tenants: defaultDomainsStore(),
		admin: config.Admin{IncusProjectPrefix: "sc2"}, authHostname: "login.sc.hase.de", defaultProjectDomains: true,
	}
	for range 2 {
		login, err := CreateDeviceLogin(ctx, db, "login.sc.hase.de", timeNow())
		if err != nil {
			t.Fatal(err)
		}
		login.UserKey = "acme"
		if _, err := h.provisionPersonalTenant(ctx, login, "", "", "", "", "", ""); err != nil {
			t.Fatal(err)
		}
	}
	if c, found, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); !found || !c.Default || c.Domain != webDefault {
		t.Fatalf("claim = %+v %v", c, found)
	}
	if strings.Join(domains.calls, ",") != "set acme/web "+webDefault {
		t.Fatalf("calls = %v", domains.calls)
	}
}

// interleavingProjectDomains runs during before the first Incus write it sees,
// standing in for a set-domain that lands between a default's reservation and
// its Incus write.
type interleavingProjectDomains struct {
	*fakeProjectDomains
	during func()
}

func (f *interleavingProjectDomains) SetProjectDomain(ctx context.Context, tenant, project, domain string) error {
	if f.during != nil {
		during := f.during
		f.during = nil
		during()
	}
	return f.fakeProjectDomains.SetProjectDomain(ctx, tenant, project, domain)
}

// A set-domain commits while the default's Incus write is in flight, and that
// write fails: the rollback releases only the default, never the explicit
// claim that replaced it.
func TestDefaultProjectDomains_RollbackKeepsConcurrentExplicitClaim(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	domains := &interleavingProjectDomains{fakeProjectDomains: &fakeProjectDomains{fail: errors.New("incus exploded")}}
	domains.during = func() {
		if _, _, err := ClaimProjectDomain(ctx, db, ClaimProjectDomainRequest{Domain: "baum.hase.de", Tenant: "acme", Project: "web", Routing: RoutingMachine}); err != nil {
			t.Fatalf("concurrent set-domain: %v", err)
		}
	}
	defaults := defaultDomainClaimer{db: db, projects: domains, authHostname: "login.sc.hase.de"}
	if _, _, err := defaults.claim(ctx, "acme", "web", "castle", ""); err == nil {
		t.Fatal("claim must report the failed Incus write")
	}
	if c, found, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); !found || c.Domain != "baum.hase.de" || c.Default {
		t.Fatalf("explicit claim lost in the default's rollback: %+v %v", c, found)
	}
}

// A set-domain lands between the default's reservation and its Incus write:
// the default is not written to Incus, so it cannot overwrite the explicit
// domain the set-domain stamped.
func TestDefaultProjectDomains_StampSkipsSupersededDefault(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	domains := &fakeProjectDomains{}
	defaults := defaultDomainClaimer{db: db, projects: domains, authHostname: "login.sc.hase.de"}
	claim, previous, created, err := defaults.reserve(ctx, "acme", "web", "castle", "")
	if err != nil || !created {
		t.Fatalf("reserve: %v %v", created, err)
	}
	if _, _, err := ClaimProjectDomain(ctx, db, ClaimProjectDomainRequest{Domain: "baum.hase.de", Tenant: "acme", Project: "web", Routing: RoutingMachine}); err != nil {
		t.Fatalf("set-domain: %v", err)
	}
	if err := defaults.stamp(ctx, claim, previous); !errors.Is(err, errDefaultDomainSuperseded) {
		t.Fatalf("stamp err = %v", err)
	}
	if len(domains.calls) != 0 {
		t.Fatalf("superseded default written to Incus: %v", domains.calls)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "web"); c.Domain != "baum.hase.de" || c.Default {
		t.Fatalf("explicit claim = %+v", c)
	}
}

// A default claim whose Incus key went missing (a failed or lost write) is
// healed: claiming the held default re-stamps the key, and the backfill
// picks up a default row whose Incus project carries no key.
func TestDefaultProjectDomains_HealsMissingIncusKey(t *testing.T) {
	ctx := context.Background()
	db, store := backfillFixture(t, 2)
	addZone(t, db, "hase.de")
	domains := &fakeProjectDomains{}
	defaults := defaultDomainClaimer{db: db, projects: domains, authHostname: "login.sc.hase.de"}
	for _, project := range []string{"pa", "pb"} {
		if _, _, created, err := defaults.reserve(ctx, "acme", project, "castle", ""); err != nil || !created {
			t.Fatalf("reserve %s: %v %v", project, created, err)
		}
	}

	if _, created, err := defaults.claim(ctx, "acme", "pa", "castle", ""); err != nil || created {
		t.Fatalf("claim held default: created=%v %v", created, err)
	}
	if strings.Join(domains.calls, ",") != "set acme/pa pa.castle.login.sc.hase.de" {
		t.Fatalf("held default not re-stamped: %v", domains.calls)
	}

	domains.calls = nil
	store.projects[0].Config[meta.KeyV2Domain] = "pa.castle.login.sc.hase.de"
	runner := HTTPRunner{Tenants: store, Admin: config.Admin{IncusProjectPrefix: "sc2"}}
	if _, _, err := runner.backfillDefaultProjectDomainsOnce(ctx, defaults); err != nil {
		t.Fatalf("backfill: %v", err)
	}
	if strings.Join(domains.calls, ",") != "set acme/pb pb.castle.login.sc.hase.de" {
		t.Fatalf("backfill calls = %v, want only the keyless default re-stamped", domains.calls)
	}
}

// keyedProjectDomains also writes the domain key into the fake tenant
// listing, as the real Incus write does.
type keyedProjectDomains struct {
	*fakeProjectDomains
	store fakeReconcileStore
}

func (f *keyedProjectDomains) SetProjectDomain(ctx context.Context, tenant, project, domain string) error {
	if err := f.fakeProjectDomains.SetProjectDomain(ctx, tenant, project, domain); err != nil {
		return err
	}
	for _, p := range f.store.projects {
		if p.Name == "sc2-"+tenant+"-"+project {
			p.Config[meta.KeyV2Domain] = domain
		}
	}
	return nil
}

// Deleting a Project releases its claim but not the certificate it ordered,
// so a create/delete loop stops at the weekly budget.
func TestDefaultProjectDomains_BudgetCountsReleasedClaims(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	defaults := defaultDomainClaimer{db: db, projects: &fakeProjectDomains{}, authHostname: "login.sc.hase.de"}
	for i := 0; i < defaultDomainWeeklyBudget; i++ {
		if _, created, err := defaults.claim(ctx, "acme", "web", "castle", ""); err != nil || !created {
			t.Fatalf("claim %d: %v %v", i, created, err)
		}
		if _, released, err := ReleaseProjectDomainClaim(ctx, db, "acme", "web"); err != nil || !released {
			t.Fatalf("release %d: %v %v", i, released, err)
		}
	}
	if _, _, err := defaults.claim(ctx, "acme", "web", "castle", ""); !errors.Is(err, errDefaultDomainBudget) {
		t.Fatalf("claim past the budget after releases: %v", err)
	}
}

// A database from before the log counts the default claims it already holds.
func TestDefaultDomainClaimLog_SeedsFromHeldDefaults(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	addZone(t, db, "hase.de")
	claim(t, db, "baum.hase.de", "acme", "explicit")
	if _, err := db.ExecContext(ctx, `INSERT INTO project_domain_claims (domain, tenant, project, zone, user_key, created_at, routing, is_default) VALUES ('web.castle.login.sc.hase.de', 'acme', 'web', 'hase.de', '', ?, 'machine', 1)`, timeNow().UTC().Format(time.RFC3339)); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 2; i++ {
		if err := migrateDefaultDomainClaimLog(ctx, db); err != nil {
			t.Fatal(err)
		}
	}
	var logged int
	if err := db.QueryRowContext(ctx, `SELECT COUNT(*) FROM default_domain_claim_log WHERE domain = 'web.castle.login.sc.hase.de'`).Scan(&logged); err != nil || logged != 1 {
		t.Fatalf("seeded %d rows (%v), want the one held default once", logged, err)
	}
}
