package authapp

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/libdns/libdns"

	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type fakeSidecarPush struct {
	Sidecar TenantSidecar
	Routes  SidecarRoutes
}

type fakeRemoval struct {
	Instance  string
	Hostnames []string
}

func (f *fakeZoneFleet) TenantSidecars(context.Context) (map[string]TenantSidecar, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.sidecars, f.sidecarListErr
}

func (f *fakeZoneFleet) PushSidecarRoutes(_ context.Context, sidecar TenantSidecar, routes SidecarRoutes) (string, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.sidecarPushErr != nil {
		return "", f.sidecarPushErr
	}
	f.sidecarPushes = append(f.sidecarPushes, fakeSidecarPush{Sidecar: sidecar, Routes: routes})
	if f.sidecarServed != "" {
		return f.sidecarServed, nil
	}
	return routes.Table.Version, nil
}

func (f *fakeZoneFleet) LegacyTailnetPublications(_ context.Context, sidecar TenantSidecar) ([]string, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.legacy[sidecar.Tenant], nil
}

func (f *fakeZoneFleet) RemoveMachineCertificates(_ context.Context, incusProject, name string, hostnames []string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.removals = append(f.removals, fakeRemoval{Instance: f.key(incusProject, name), Hostnames: append([]string(nil), hostnames...)})
	for _, hostname := range hostnames {
		delete(f.files, f.key(incusProject, name)+":"+tenant.MachineTLSHostCertPath(hostname))
		delete(f.files, f.key(incusProject, name)+":"+tenant.MachineTLSHostKeyPath(hostname))
	}
	return nil
}

func (f *fakeZoneFleet) MachineForwarder(_ context.Context, incusProject, name string, setup bool) (bool, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	key := f.key(incusProject, name)
	if f.unreachable[key] {
		return false, errors.New("instance agent not reachable")
	}
	f.forwarderChecks = append(f.forwarderChecks, key)
	if !f.forwarderDown[key] {
		return true, nil
	}
	if setup {
		f.forwarderSetups = append(f.forwarderSetups, key)
		if f.forwarderSetupWorks {
			delete(f.forwarderDown, key)
			return true, nil
		}
	}
	return false, nil
}

func (f *fakeZoneFleet) setForwarderDown(key string, down bool) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.forwarderDown == nil {
		f.forwarderDown = map[string]bool{}
	}
	if down {
		f.forwarderDown[key] = true
	} else {
		delete(f.forwarderDown, key)
	}
}

func (f *fakeZoneFleet) forwarderLog() (checks, setups string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	return strings.Join(f.forwarderChecks, ","), strings.Join(f.forwarderSetups, ",")
}

func (f *fakeZoneFleet) lastSidecarPush(t *testing.T) fakeSidecarPush {
	t.Helper()
	f.mu.Lock()
	defer f.mu.Unlock()
	if len(f.sidecarPushes) == 0 {
		t.Fatal("nothing was pushed to a sidecar")
	}
	return f.sidecarPushes[len(f.sidecarPushes)-1]
}

func (f *fakeZoneFleet) sidecarPushCount() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return len(f.sidecarPushes)
}

func (f *fakeZoneFleet) removalCount() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return len(f.removals)
}

func routeLines(table sidecarroute.Table) []string {
	var out []string
	for _, r := range table.Routes {
		line := fmt.Sprintf("%s>%s@%s:%d", r.Name, r.Machine, r.Address, r.Port)
		if r.Derived {
			line += " derived"
		}
		out = append(out, line)
	}
	return out
}

func certificateNames(routes SidecarRoutes) string {
	var names []string
	for _, c := range routes.Certificates {
		names = append(names, c.Name)
	}
	return strings.Join(names, ",")
}

func (h *zoneHarness) setRouting(routing ProjectRouting) {
	h.t.Helper()
	if _, err := SetProjectRouting(h.ctx, h.db, "acme", "zp", routing); err != nil {
		h.t.Fatal(err)
	}
}

func (h *zoneHarness) aRecords() string {
	return strings.Join(recordNames(h.dns.list("hase.de."), "A"), ",")
}

// The Route Table of one tenant: which names enter it, at which port, and
// which do not.
func TestBuildRouteTable(t *testing.T) {
	const domain = "baum.hase.de"
	machine := func(name, ip string, port int) ZoneMachine {
		return ZoneMachine{Tenant: "acme", Project: "zp", Name: name, BridgeIPv4: ip, DefaultPort: port}
	}
	web, box := machine("web", "10.249.7.9", 0), machine("box", "10.249.7.10", 3773)
	target := func(m ZoneMachine, hostname string, mutate func(*zoneTarget)) zoneTarget {
		t := zoneTarget{machine: m, hostname: hostname, routing: RoutingSidecar}
		if mutate != nil {
			mutate(&t)
		}
		return t
	}
	derived := func(t *zoneTarget) { t.derived, t.projectDomain = true, domain }
	inDomain := func(port int) func(*zoneTarget) {
		return func(t *zoneTarget) { t.projectDomain, t.port = domain, port }
	}
	port := func(port int) func(*zoneTarget) { return func(t *zoneTarget) { t.port = port } }
	fleet := []machineTargets{
		{machine: web, targets: []zoneTarget{
			target(web, "web.baum.hase.de", derived),
			target(web, "admin-web.baum.hase.de", inDomain(9000)),
			target(web, "docs.baum.hase.de", inDomain(0)),
			target(web, "shop.hase.de", port(8080)),
			target(web, "*.web.baum.hase.de", nil),
			target(web, "api.hase.de", nil),
			target(web, "*.api.hase.de", port(7000)),
		}},
		{machine: box, targets: []zoneTarget{
			target(box, "box.baum.hase.de", derived),
			target(box, "*.wild.hase.de", port(4000)),
		}},
		{machine: machine("stopped", "", 0), targets: []zoneTarget{target(machine("stopped", "", 0), "stopped.baum.hase.de", derived)}},
		{machine: machine("v6", "fd00::9", 0), targets: []zoneTarget{target(machine("v6", "fd00::9", 0), "v6.baum.hase.de", derived)}},
		{machine: machine("old", "10.249.7.11", 0), targets: []zoneTarget{
			target(machine("old", "10.249.7.11", 0), "old.eiche.hase.de", func(t *zoneTarget) { t.derived, t.routing = true, RoutingMachine }),
		}},
	}
	table, err := buildRouteTable(fleet)
	if err != nil {
		t.Fatal(err)
	}
	want := []string{
		"*.api.hase.de>web@10.249.7.9:7000",
		"*.shop.hase.de>web@10.249.7.9:8080",
		"*.web.baum.hase.de>web@10.249.7.9:3000",
		"*.wild.hase.de>box@10.249.7.10:4000",
		"admin-web.baum.hase.de>web@10.249.7.9:9000",
		"api.hase.de>web@10.249.7.9:3000",
		"box.baum.hase.de>box@10.249.7.10:3773 derived",
		"docs.baum.hase.de>web@10.249.7.9:3000",
		"shop.hase.de>web@10.249.7.9:8080",
		"web.baum.hase.de>web@10.249.7.9:3000 derived",
	}
	if got := routeLines(table); strings.Join(got, "\n") != strings.Join(want, "\n") {
		t.Fatalf("routes =\n%s\nwant\n%s", strings.Join(got, "\n"), strings.Join(want, "\n"))
	}
	if table.Version == "" {
		t.Fatal("the table is not sealed")
	}
	again, err := buildRouteTable(fleet)
	if err != nil || again.Version != table.Version {
		t.Fatalf("an equal fleet built version %q, first %q (%v)", again.Version, table.Version, err)
	}
	data, err := table.Marshal()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := sidecarroute.Parse(data); err != nil {
		t.Fatalf("the proxy refuses the table: %v", err)
	}
}

// sidecarHarness is a settled acme/zp with web running, its Project
// Certificate installed, and one claimed name outside the Project Domain.
func sidecarHarness(t *testing.T) *zoneHarness {
	t.Helper()
	web := zoneMachine("web", "10.249.7.9", true)
	web.PublicHostnames = []string{"shop.hase.de", "web.baum.hase.de"}
	h := newZoneHarness(t, web)
	h.ready("sc2-acme-zp", "web", "shop.hase.de", "web.baum.hase.de")
	h.requestExplicit(h.claimHostname("shop.hase.de", "zp", "web"))
	h.fleet.sidecars = map[string]TenantSidecar{"acme": {Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}}
	h.passes(3)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("machine-routed records = %s, want %s", got, want)
	}
	if got := strings.Join(h.fleet.pushedHostnames(), ","); got != "baum.hase.de,shop.hase.de" {
		t.Fatalf("certificates on the machine = %s", got)
	}
	return h
}

// Flipping a Project to the sidecar replaces its per-Machine records with
// one wildcard at the sidecar's address in one pass, and flipping back
// restores them: the rollback of ADR-0037 step 4.
func TestSidecarRouting_RecordsFlipAndRollBack(t *testing.T) {
	h := sidecarHarness(t)
	if h.fleet.sidecarPushCount() != 0 {
		t.Fatalf("a machine-routed project pushed to the sidecar: %+v", h.fleet.sidecarPushes)
	}
	h.setRouting(RoutingSidecar)
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("sidecar-routed records = %s, want %s", got, want)
	}
	// The wildcard stays when no Machine runs, or exists, under the domain.
	h.fleet.mu.Lock()
	h.fleet.machines[0].Running, h.fleet.machines[0].BridgeIPv4 = false, ""
	h.fleet.mu.Unlock()
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records with the machine stopped = %s, want %s", got, want)
	}
	h.fleet.mu.Lock()
	h.fleet.machines[0].Running, h.fleet.machines[0].BridgeIPv4 = true, "10.249.7.9"
	h.fleet.mu.Unlock()

	h.setRouting(RoutingMachine)
	h.passes(1)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records after the rollback = %s, want %s", got, want)
	}
}

// A failed sidecar lookup must neither delete a flipped Project's records
// nor point them back at a Machine.
func TestSidecarRouting_UnknownSidecarAddressKeepsRecords(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	before := h.aRecords()
	h.fleet.sidecarListErr = errors.New("incus is down")
	pushes := h.fleet.sidecarPushCount()
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "incus is down") {
		t.Fatalf("pass error = %v", err)
	}
	if got := h.aRecords(); got != before {
		t.Fatalf("records changed without a sidecar address: %s, before %s", got, before)
	}
	if h.fleet.sidecarPushCount() != pushes {
		t.Fatal("pushed to a sidecar that was not found")
	}
}

// The sidecar gets the tenant's Route Table and the certificates behind it
// once per pass, and a failed push is retried by the next pass.
func TestSidecarRouting_PushesTableAndCertificates(t *testing.T) {
	h := sidecarHarness(t)
	claim(t, h.db, "eiche.hase.de", "beta", "zp")
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, ZoneMachine{Tenant: "beta", Project: "zp", IncusProject: "sc2-beta-zp", Name: "db",
		ProjectDomain: "eiche.hase.de", PublicHostnames: []string{"db.eiche.hase.de"}, BridgeIPv4: "10.249.8.9", Running: true})
	h.fleet.sidecars["beta"] = TenantSidecar{Tenant: "beta", InfraProject: "sc2-beta", IPv4: "10.249.8.3"}
	h.fleet.mu.Unlock()
	h.passes(2)
	h.setRouting(RoutingSidecar)

	h.fleet.sidecarPushErr = errors.New("the proxy serves Route Table version \"\", not \"abc\"")
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "tenant acme: push sidecar routes") {
		t.Fatalf("pass error = %v", err)
	}
	h.fleet.sidecarPushErr = nil
	h.passes(1)
	if h.fleet.sidecarPushCount() != 1 {
		t.Fatalf("sidecar pushes = %d, want the one retry", h.fleet.sidecarPushCount())
	}
	push := h.fleet.lastSidecarPush(t)
	if push.Sidecar.Tenant != "acme" || push.Sidecar.InfraProject != "sc2-acme" || push.Sidecar.IPv4 != "10.249.7.3" {
		t.Fatalf("pushed to %+v", push.Sidecar)
	}
	want := []string{
		"*.shop.hase.de>web@10.249.7.9:3000",
		"shop.hase.de>web@10.249.7.9:3000",
		"web.baum.hase.de>web@10.249.7.9:3000 derived",
	}
	if got := routeLines(push.Routes.Table); strings.Join(got, "\n") != strings.Join(want, "\n") {
		t.Fatalf("routes =\n%s\nwant\n%s", strings.Join(got, "\n"), strings.Join(want, "\n"))
	}
	if got := certificateNames(push.Routes); got != "baum.hase.de,shop.hase.de" {
		t.Fatalf("certificates = %s", got)
	}
	for _, c := range push.Routes.Certificates {
		row := h.row(c.Name)
		key, err := machineCertificateKeyPEM(h.ctx, h.db, row)
		if err != nil || c.CertPEM != row.CertPEM || c.KeyPEM != key {
			t.Fatalf("certificate %s differs from its row (%v)", c.Name, err)
		}
	}
	// beta routes machine: its records and its sidecar are untouched.
	if got := h.aRecords(); !strings.Contains(got, "db.eiche=10.249.8.9") || strings.Contains(got, "*.eiche") {
		t.Fatalf("beta's records = %s", got)
	}
	// Under plain sidecar routing the Machines keep their certificates.
	if h.fleet.removalCount() != 0 {
		t.Fatalf("sidecar routing removed certificates: %+v", h.fleet.removals)
	}
}

// sidecar-only retires the old path (ADR-0037 step 5): pushed keys leave
// the Machine and are not pushed again; leaving sidecar-only pushes them
// again on the next pass.
func TestSidecarRouting_SidecarOnlyRemovesMachineCertificates(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	h.setRouting(RoutingSidecarOnly)
	pushes := h.fleet.pushCount()
	h.passes(1)
	h.settle()
	h.passes(1)
	var removed []string
	for _, removal := range h.fleet.removals {
		if removal.Instance != "sc2-acme-zp/web" {
			t.Fatalf("removed from %s", removal.Instance)
		}
		removed = append(removed, removal.Hostnames...)
	}
	if got := strings.Join(removed, ","); got != "shop.hase.de,baum.hase.de" && got != "baum.hase.de,shop.hase.de" {
		t.Fatalf("removed certificates = %s", got)
	}
	for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
		if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath(name)); ok {
			t.Fatalf("the key of %s is still on the machine", name)
		}
	}
	removals := h.fleet.removalCount()
	h.passes(3)
	if h.fleet.pushCount() != pushes || h.fleet.removalCount() != removals {
		t.Fatalf("a settled sidecar-only project kept writing: pushes %d→%d removals %d→%d", pushes, h.fleet.pushCount(), removals, h.fleet.removalCount())
	}
	if got := certificateNames(h.fleet.lastSidecarPush(t).Routes); got != "baum.hase.de,shop.hase.de" {
		t.Fatalf("sidecar certificates under sidecar-only = %s", got)
	}
	if m := h.fleet.machine("sc2-acme-zp", "web"); m.CertState != "shop.hase.de=installed,web.baum.hase.de=project" {
		t.Fatalf("mirror under sidecar-only = %q", m.CertState)
	}

	h.setRouting(RoutingSidecar)
	h.passes(2)
	for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
		if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath(name)); !ok {
			t.Fatalf("the key of %s was not pushed again", name)
		}
	}
}

// A Project is not moved to the sidecar while the tenant's sidecar still
// serves legacy tailnet publications, which hold its port 443.
func TestProjectRoutingRefusedWithLegacyTailnetPublications(t *testing.T) {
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
	claim(t, db, "baum.hase.de", "acme", "zp")
	fleet := newFakeZoneFleet()
	fleet.sidecars = map[string]TenantSidecar{"acme": {Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}}
	fleet.legacy = map[string][]string{"acme": {"app.hase.de"}}
	changed := 0
	h := NewHandler(db, HandlerOptions{
		AuthHostname:          "login.sc.hase.de",
		Projects:              &fakeProjectCreator{},
		ProjectDomains:        &fakeProjectDomains{},
		ProjectRoutingChanged: func(context.Context, string, string) { changed++ },
		ProjectRoutingCheck:   projectRoutingCheck(fleet),
	})
	code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`)
	if code != http.StatusConflict || !strings.Contains(fmt.Sprint(out["error"]), "legacy sidecar tailnet publications (app.hase.de)") {
		t.Fatalf("flip with a legacy publication: %d %v", code, out)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "zp"); c.Routing != RoutingMachine || changed != 0 {
		t.Fatalf("a refused flip was stored: routing %q, hook calls %d", c.Routing, changed)
	}
	if code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/routing", `{"routing":"machine"}`); code != http.StatusOK {
		t.Fatalf("machine routing needs no check: %d %v", code, out)
	}
	fleet.legacy = nil
	if code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar"}`); code != http.StatusOK || out["routing"] != "sidecar" {
		t.Fatalf("flip without legacy publications: %d %v", code, out)
	}
	// The proxy is installed by now: a publication that appears later does
	// not lock the Project into its mode.
	fleet.legacy = map[string][]string{"acme": {"app.hase.de"}}
	if code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar-only"}`); code != http.StatusOK {
		t.Fatalf("sidecar to sidecar-only: %d %v", code, out)
	}
}

// A sidecar that does not take the push must not receive the Project's
// names: the records stay on the Machines until a later pass is verified.
func TestSidecarRouting_FailedPushKeepsRecordsOnMachines(t *testing.T) {
	h := sidecarHarness(t)
	before := h.aRecords()
	h.setRouting(RoutingSidecar)
	h.fleet.sidecarPushErr = errors.New("apply sidecar routes: exit status 1")
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "push sidecar routes") {
		t.Fatalf("pass error = %v", err)
	}
	if got := h.aRecords(); got != before {
		t.Fatalf("records moved to a sidecar that failed its push: %s, before %s", got, before)
	}

	h.fleet.sidecarPushErr, h.fleet.sidecarServed = nil, "an-older-version"
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), `serves Route Table version "an-older-version"`) {
		t.Fatalf("pass error = %v", err)
	}
	if got := h.aRecords(); got != before {
		t.Fatalf("records moved to a sidecar serving another table: %s, before %s", got, before)
	}

	h.fleet.sidecarServed = ""
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records after a verified push = %s, want %s", got, want)
	}
}

// sidecar-only removes a Machine's keys only behind a sidecar verified in
// the same pass, and only once an earlier pass has left the Project's
// records at that sidecar. Until then the Machine is what serves the name.
func TestSidecarRouting_SidecarOnlyHoldsKeysUntilSidecarServesTheNames(t *testing.T) {
	h := sidecarHarness(t)
	if _, err := h.db.ExecContext(h.ctx, `UPDATE project_domain_claims SET routing = ? WHERE tenant = 'acme' AND project = 'zp'`, string(RoutingSidecarOnly)); err != nil {
		t.Fatal(err)
	}
	keysOnMachine := func(when string) {
		t.Helper()
		if h.fleet.removalCount() != 0 {
			t.Fatalf("%s: certificates were removed: %+v", when, h.fleet.removals)
		}
		for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
			if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath(name)); !ok {
				t.Fatalf("%s: the key of %s left the machine", when, name)
			}
		}
	}

	h.fleet.sidecarPushErr = errors.New("apply sidecar routes: exit status 1")
	if err := h.pass(); err == nil {
		t.Fatal("a failed push did not fail the pass")
	}
	keysOnMachine("push failed")

	// This pass moves the records; no earlier pass saw them at the sidecar.
	h.fleet.sidecarPushErr = nil
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
	keysOnMachine("records moved in this pass")

	h.fleet.sidecarPushErr = errors.New("apply sidecar routes: exit status 1")
	if err := h.pass(); err == nil {
		t.Fatal("a failed push did not fail the pass")
	}
	keysOnMachine("records at the sidecar, push failed")

	h.fleet.sidecarPushErr = nil
	h.passes(1)
	keysOnMachine("records at the sidecar for less than their TTL")
	h.settle()
	h.passes(1)
	if h.fleet.removalCount() != 2 {
		t.Fatalf("removals behind a verified sidecar = %+v, want both certificates", h.fleet.removals)
	}
}

// A sidecar-only Project whose records still point at its Machines is
// served by those Machines, so they keep receiving renewed certificates:
// here the sidecar never takes its push, and the records never move.
func TestSidecarRouting_SidecarOnlyRenewsOnMachinesWhileRecordsPointAtThem(t *testing.T) {
	h := sidecarHarness(t)
	if _, err := h.db.ExecContext(h.ctx, `UPDATE project_domain_claims SET routing = ? WHERE tenant = 'acme' AND project = 'zp'`, string(RoutingSidecarOnly)); err != nil {
		t.Fatal(err)
	}
	h.fleet.sidecarPushErr = errors.New("apply sidecar routes: exit status 1")
	before := map[string]string{}
	for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
		before[name] = h.row(name).Serial
	}
	h.now = h.row("baum.hase.de").RenewAfter.Add(time.Second)
	h.issuer.now = h.now
	for i := 0; i < 3; i++ {
		if err := h.pass(); err == nil || !strings.Contains(err.Error(), "push sidecar routes") {
			t.Fatalf("pass error = %v", err)
		}
	}
	if got, want := h.aRecords(), "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records = %s, want them on the machine: %s", got, want)
	}
	for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
		row := h.row(name)
		if row.Serial == before[name] {
			t.Fatalf("%s was not renewed", name)
		}
		if cert, _ := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostCertPath(name)); cert != row.CertPEM {
			t.Fatalf("the machine that serves %s did not receive its renewed certificate", name)
		}
	}
}

// The API moves a Project between machine and sidecar-only through sidecar,
// in both directions: the Machines' keys may only go once the sidecar
// serves the names, and the records may only return once the keys are back.
func TestProjectRoutingRefusesToSkipSidecar(t *testing.T) {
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
	claim(t, db, "baum.hase.de", "acme", "zp")
	changed := 0
	h := NewHandler(db, HandlerOptions{
		AuthHostname:          "login.sc.hase.de",
		Projects:              &fakeProjectCreator{},
		ProjectDomains:        &fakeProjectDomains{},
		ProjectRoutingChanged: func(context.Context, string, string) { changed++ },
	})
	code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/routing", `{"routing":"sidecar-only"}`)
	if code != http.StatusConflict || !strings.Contains(fmt.Sprint(out["error"]), "sc project routing zp sidecar") {
		t.Fatalf("machine to sidecar-only: %d %v", code, out)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "zp"); c.Routing != RoutingMachine || changed != 0 {
		t.Fatalf("a refused move was stored: routing %q, hook calls %d", c.Routing, changed)
	}
	move := func(routing string) {
		t.Helper()
		if code, out := zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/routing", `{"routing":"`+routing+`"}`); code != http.StatusOK || out["routing"] != routing {
			t.Fatalf("move to %s: %d %v", routing, code, out)
		}
	}
	move("sidecar")
	move("sidecar-only")

	// The way back has the same step: the Machines of a sidecar-only Project
	// hold no certificates, so its records may not return to them yet.
	changed = 0
	code, out = zoneRequest(t, h, token, http.MethodPut, "/api/projects/zp/routing", `{"routing":"machine"}`)
	if code != http.StatusConflict || !strings.Contains(fmt.Sprint(out["error"]), "sc project routing zp sidecar") {
		t.Fatalf("sidecar-only to machine: %d %v", code, out)
	}
	if c, _, _ := GetProjectDomainClaim(ctx, db, "acme", "zp"); c.Routing != RoutingSidecarOnly || changed != 0 {
		t.Fatalf("a refused move was stored: routing %q, hook calls %d", c.Routing, changed)
	}
	move("sidecar")
	move("machine")
}

// A certificate that cannot be read must not reach the sidecar as a
// certificate that is gone: the push removes every directory it was not
// handed, so a tenant with a collection error is not pushed at all.
func TestSidecarRouting_CertificateReadErrorSkipsThePush(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	if got := certificateNames(h.fleet.lastSidecarPush(t).Routes); got != "baum.hase.de,shop.hase.de" {
		t.Fatalf("certificates on the sidecar = %s", got)
	}
	records, pushes := h.aRecords(), h.fleet.sidecarPushCount()
	if _, err := h.db.ExecContext(h.ctx, `UPDATE machine_certificates SET key_pem = 'not a sealed key' WHERE hostname = 'shop.hase.de'`); err != nil {
		t.Fatal(err)
	}
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "tenant acme: sidecar certificates: shop.hase.de") {
		t.Fatalf("pass error = %v", err)
	}
	if h.fleet.sidecarPushCount() != pushes {
		t.Fatalf("pushed without shop.hase.de, which removes it from the sidecar: %s", certificateNames(h.fleet.lastSidecarPush(t).Routes))
	}
	if got := h.aRecords(); got != records {
		t.Fatalf("records changed behind an unverified sidecar: %s, before %s", got, records)
	}
}

// A certificate the Auth App can no longer hand over, here because the
// ACME directory changed and the CA is down, is named as retained instead
// of dropped from the push, which would delete it from the sidecar. Once a
// replacement is issued it is pushed as a certificate again.
func TestSidecarRouting_UnusableCertificateIsRetainedOnTheSidecar(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	if push := h.fleet.lastSidecarPush(t).Routes; certificateNames(push) != "baum.hase.de,shop.hase.de" || len(push.Retain) != 0 {
		t.Fatalf("settled push: certificates %s, retained %v", certificateNames(push), push.Retain)
	}

	h.rec.directory = LetsEncryptProductionDirectory
	h.issuer.err = errors.New("acme is down")
	_ = h.pass()
	push := h.fleet.lastSidecarPush(t).Routes
	if got := strings.Join(push.Retain, ","); got != "baum.hase.de,shop.hase.de" || len(push.Certificates) != 0 {
		t.Fatalf("push without a usable certificate: retained %q, certificates %s", got, certificateNames(push))
	}

	h.issuer.err = nil
	h.now = h.now.Add(7 * time.Hour)
	h.issuer.now = h.now
	for i := 0; i < 3; i++ {
		_ = h.pass()
	}
	if push := h.fleet.lastSidecarPush(t).Routes; certificateNames(push) != "baum.hase.de,shop.hase.de" || len(push.Retain) != 0 {
		t.Fatalf("push after the re-issue: certificates %s, retained %v", certificateNames(push), push.Retain)
	}
}

// When a tenant's last Project leaves the sidecar, the pass that moves its
// records back still pushes its routes and certificates: resolvers hold the
// sidecar's address until they see the new records. The pass after it,
// which reads the records on the Machines, clears the proxy with one empty
// push that is retried until it lands and is not repeated afterwards.
func TestSidecarRouting_LastProjectLeavingClearsTheSidecar(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	served := h.fleet.lastSidecarPush(t).Routes
	if got := certificateNames(served); got != "baum.hase.de,shop.hase.de" {
		t.Fatalf("certificates on the sidecar = %s", got)
	}
	h.setRouting(RoutingMachine)

	h.passes(1)
	push := h.fleet.lastSidecarPush(t)
	if push.Routes.Withdraw || push.Routes.Table.Version != served.Table.Version || certificateNames(push.Routes) != "baum.hase.de,shop.hase.de" {
		t.Fatalf("push of the pass that moves the records back = %+v, want the table and certificates the sidecar served", push.Routes)
	}
	if got, want := h.aRecords(), "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records after the rollback = %s, want %s", got, want)
	}
	h.passes(1)
	h.settle()

	h.fleet.sidecarPushErr = errors.New("sidecar is stopped")
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "tenant acme: clear sidecar routes") {
		t.Fatalf("pass error = %v", err)
	}
	h.fleet.sidecarPushErr = nil
	pushes := h.fleet.sidecarPushCount()
	h.passes(1)
	if h.fleet.sidecarPushCount() != pushes+1 {
		t.Fatalf("pushes after the last project left = %d, want %d", h.fleet.sidecarPushCount(), pushes+1)
	}
	push = h.fleet.lastSidecarPush(t)
	if push.Sidecar.Tenant != "acme" || !push.Routes.Withdraw || len(push.Routes.Table.Routes) != 0 || len(push.Routes.Certificates) != 0 {
		t.Fatalf("clearing push = %+v", push)
	}
	h.passes(3)
	if h.fleet.sidecarPushCount() != pushes+1 {
		t.Fatalf("a cleared sidecar was pushed again: %d pushes, want %d", h.fleet.sidecarPushCount(), pushes+1)
	}
}

// A Project that rolls back beside another sidecar-routed Project of its
// tenant keeps its routes and its certificate on the sidecar in the pass
// that moves its records to the Machines, and loses them in the next pass,
// which reads the records there.
func TestSidecarRouting_RollbackKeepsRoutesUntilRecordsLeftTheSidecar(t *testing.T) {
	h := sidecarHarness(t)
	claim(t, h.db, "wald.hase.de", "acme", "zq")
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, ZoneMachine{Tenant: "acme", Project: "zq", IncusProject: "sc2-acme-zq", Name: "api",
		ProjectDomain: "wald.hase.de", PublicHostnames: []string{"api.wald.hase.de"}, BridgeIPv4: "10.249.7.10", Running: true})
	h.fleet.mu.Unlock()
	h.ready("sc2-acme-zq", "api", "api.wald.hase.de")
	h.passes(2)
	h.setRouting(RoutingSidecar)
	setZQ := func(routing ProjectRouting) {
		t.Helper()
		if _, err := SetProjectRouting(h.ctx, h.db, "acme", "zq", routing); err != nil {
			t.Fatal(err)
		}
	}
	setZQ(RoutingSidecar)
	h.passes(2)
	const zqRoute = "api.wald.hase.de>api@10.249.7.10:3000 derived"
	pushed := func() (routes, certificates string) {
		push := h.fleet.lastSidecarPush(t).Routes
		return strings.Join(routeLines(push.Table), "\n"), certificateNames(push)
	}
	if routes, certificates := pushed(); !strings.Contains(routes, zqRoute) || certificates != "baum.hase.de,shop.hase.de,wald.hase.de" {
		t.Fatalf("both projects on the sidecar: routes\n%s\ncertificates %s", routes, certificates)
	}

	setZQ(RoutingMachine)
	h.passes(1)
	if routes, certificates := pushed(); !strings.Contains(routes, zqRoute) || certificates != "baum.hase.de,shop.hase.de,wald.hase.de" {
		t.Fatalf("the pass that moves zq's records dropped it from the sidecar: routes\n%s\ncertificates %s", routes, certificates)
	}
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,api.wald=10.249.7.10,shop=10.249.7.3"; got != want {
		t.Fatalf("records after zq rolled back = %s, want %s", got, want)
	}

	h.passes(1)
	h.settle()
	h.passes(1)
	if routes, certificates := pushed(); strings.Contains(routes, "wald.hase.de") || certificates != "baum.hase.de,shop.hase.de" {
		t.Fatalf("zq stayed on the sidecar after its records were read on the Machines: routes\n%s\ncertificates %s", routes, certificates)
	}
	if h.fleet.lastSidecarPush(t).Routes.Withdraw {
		t.Fatal("the tenant was withdrawn while zp still routes through the sidecar")
	}
}

// While a zone cannot be read, nobody knows whether a rolled-back Project's
// names have left the sidecar, so its tenant's sidecar is left as it is. A
// tenant whose Projects all route through the sidecar is pushed as before.
func TestSidecarRouting_UnreadZoneHoldsARolledBackTenant(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	pushes := h.fleet.sidecarPushCount()

	h.dns.getErr = errors.New("cloudflare is down")
	if err := h.pass(); err == nil || strings.Contains(err.Error(), "sidecar routes not pushed") {
		t.Fatalf("pass error = %v, want only the zone read error", err)
	}
	if h.fleet.sidecarPushCount() != pushes+1 {
		t.Fatal("a tenant routed through the sidecar was not pushed while its zone was unreadable")
	}

	h.setRouting(RoutingMachine)
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "tenant acme: sidecar routes not pushed: zone hase.de was not read") {
		t.Fatalf("pass error = %v", err)
	}
	if h.fleet.sidecarPushCount() != pushes+1 {
		t.Fatalf("pushed to the sidecar without knowing where the records point: %+v", h.fleet.lastSidecarPush(t).Routes)
	}
}

// A flip deletes the per-Machine records it replaces, of running and
// stopped Machines alike, and a rollback deletes the wildcard, while
// records beside the reconciler's own names survive both: the apex, a name
// next to a wildcard row, and a record beside the Project Domain.
func TestSidecarRouting_FlipAndRollbackDeleteOnlyTheirOwnRecords(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, zoneMachine("old", "", false))
	h.fleet.mu.Unlock()
	h.requestExplicit(h.claimHostname("*.wild.hase.de", "zp", "web"))
	for name, ip := range map[string]string{"@": "192.0.2.1", "wild": "192.0.2.2", "baum": "192.0.2.3", "other": "192.0.2.4", "old.baum": "10.249.7.5"} {
		h.dns.add("hase.de.", libdns.RR{Name: name, Type: "A", Data: ip})
	}
	const apexAndBase, other = "@=192.0.2.1,baum=192.0.2.3,", "other=192.0.2.4,"
	h.passes(2)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,*.wild=10.249.7.9,"+apexAndBase+"old.baum=10.249.7.5,"+other+"shop=10.249.7.9,web.baum=10.249.7.9,wild=192.0.2.2"; got != want {
		t.Fatalf("machine-routed records =\n%s, want\n%s", got, want)
	}

	h.setRouting(RoutingSidecar)
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,*.wild=10.249.7.3,"+apexAndBase+other+"shop=10.249.7.3,wild=192.0.2.2"; got != want {
		t.Fatalf("records after the flip =\n%s, want\n%s", got, want)
	}

	h.setRouting(RoutingMachine)
	h.passes(1)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,*.wild=10.249.7.9,"+apexAndBase+other+"shop=10.249.7.9,web.baum=10.249.7.9,wild=192.0.2.2"; got != want {
		t.Fatalf("records after the rollback =\n%s, want\n%s", got, want)
	}
}

// A Project that moves from sidecar-only through sidecar to machine before
// a pass ran has Machines without certificates. Its records stay at the
// sidecar, which keeps the routes, until a pass has read the certificates
// on the Machine. Only then do the records return, and the routes leave the
// sidecar one pass later.
func TestSidecarRouting_RecordsReturnOnlyToAMachineThatHoldsItsCertificates(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	h.setRouting(RoutingSidecarOnly)
	h.passes(1)
	h.settle()
	h.passes(1)
	if h.fleet.removalCount() != 2 {
		t.Fatalf("removals under sidecar-only = %+v, want both certificates", h.fleet.removals)
	}
	h.setRouting(RoutingSidecar)
	h.setRouting(RoutingMachine)

	const atSidecar, atMachine = "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3", "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"
	sidecarServes := func(when string) {
		t.Helper()
		push := h.fleet.lastSidecarPush(t).Routes
		routes := strings.Join(routeLines(push.Table), "\n")
		if push.Withdraw || !strings.Contains(routes, "web.baum.hase.de>web") || !strings.Contains(routes, "shop.hase.de>web") || certificateNames(push) != "baum.hase.de,shop.hase.de" {
			t.Fatalf("%s: the sidecar lost the project: routes\n%s\ncertificates %s", when, routes, certificateNames(push))
		}
	}

	h.fleet.pushErr = errors.New("the machine does not take the certificate")
	for i := 0; i < 2; i++ {
		if err := h.pass(); err == nil || !strings.Contains(err.Error(), "push certificate to sc2-acme-zp/web") {
			t.Fatalf("pass error = %v", err)
		}
		if got := h.aRecords(); got != atSidecar {
			t.Fatalf("records moved to a machine without certificates: %s, want %s", got, atSidecar)
		}
		sidecarServes("certificate push failing")
	}

	h.fleet.pushErr = nil
	h.passes(1)
	for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
		if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath(name)); !ok {
			t.Fatalf("the key of %s was not pushed again", name)
		}
	}
	h.passes(1)
	if got := h.aRecords(); got != atMachine {
		t.Fatalf("records after the machine held its certificates = %s, want %s", got, atMachine)
	}
	sidecarServes("the pass that moves the records back")

	h.passes(1)
	sidecarServes("the pass that reads the records on the machine")
	h.settle()
	h.passes(1)
	if push := h.fleet.lastSidecarPush(t).Routes; !push.Withdraw {
		t.Fatalf("the sidecar kept the project after its records were read on the machine: %+v", push)
	}
}

// A claimed name outside the Project Domain has two records, the name and
// `*.name`. A rollback whose Cloudflare write moved only the name leaves
// `*.name` resolving to the sidecar, which keeps the routes and the
// certificate until a pass has read both records on the Machine.
func TestSidecarRouting_PartialRecordWriteKeepsTheNameOnTheSidecar(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	h.setRouting(RoutingMachine)

	h.dns.failSet = "*.shop"
	sidecarServesShop := func(when string) {
		t.Helper()
		push := h.fleet.lastSidecarPush(t).Routes
		routes := strings.Join(routeLines(push.Table), "\n")
		if push.Withdraw || !strings.Contains(routes, "*.shop.hase.de>web") || !strings.Contains(routes, "\nshop.hase.de>web") || !strings.Contains(certificateNames(push), "shop.hase.de") {
			t.Fatalf("%s: the sidecar lost shop.hase.de: withdraw %v, routes\n%s\ncertificates %s", when, push.Withdraw, routes, certificateNames(push))
		}
	}
	for i := 0; i < 2; i++ {
		if err := h.pass(); err == nil || !strings.Contains(err.Error(), "record *.shop was not written") {
			t.Fatalf("pass error = %v", err)
		}
		if got, want := h.aRecords(), "*.shop=10.249.7.3,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
			t.Fatalf("records after the partial write = %s, want %s", got, want)
		}
		sidecarServesShop("*.shop still at the sidecar")
	}

	h.dns.failSet = ""
	h.passes(1)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records after the write went through = %s, want %s", got, want)
	}
	sidecarServesShop("the pass that moves *.shop")
	h.passes(1)
	h.settle()
	h.passes(1)
	if push := h.fleet.lastSidecarPush(t).Routes; !push.Withdraw {
		t.Fatalf("the sidecar kept shop.hase.de after both records were read on the machine: %+v", push)
	}
}

// Forwards, the same partial write leaves `*.name` on the Machine. Under
// sidecar-only the Machine keeps its key for the name until a pass has read
// both records at the sidecar.
func TestSidecarRouting_PartialRecordWriteKeepsTheKeyOnTheMachine(t *testing.T) {
	h := sidecarHarness(t)
	if _, err := h.db.ExecContext(h.ctx, `UPDATE project_domain_claims SET routing = ? WHERE tenant = 'acme' AND project = 'zp'`, string(RoutingSidecarOnly)); err != nil {
		t.Fatal(err)
	}
	h.dns.failSet = "*.shop"
	for i := 0; i < 3; i++ {
		if err := h.pass(); err == nil || !strings.Contains(err.Error(), "record *.shop was not written") {
			t.Fatalf("pass error = %v", err)
		}
	}
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.9,shop=10.249.7.3"; got != want {
		t.Fatalf("records after the partial write = %s, want %s", got, want)
	}
	if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("shop.hase.de")); !ok {
		t.Fatal("the key of shop.hase.de left the machine while *.shop still resolves to it")
	}

	h.dns.failSet = ""
	h.passes(2)
	h.settle()
	h.passes(1)
	if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("shop.hase.de")); ok {
		t.Fatal("the key of shop.hase.de stayed on the machine after both records were read at the sidecar")
	}
}

// An unread zone leaves open whether a rolled-back Project's names have
// left the sidecar. A Project whose names the sidecar was never handed
// cannot be there, so it does not hold back its tenant's push.
func TestSidecarRouting_UnreadZoneDoesNotHoldForAProjectThatNeverUsedTheSidecar(t *testing.T) {
	h := sidecarHarness(t)
	claim(t, h.db, "wald.hase.de", "acme", "zq")
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, ZoneMachine{Tenant: "acme", Project: "zq", IncusProject: "sc2-acme-zq", Name: "api",
		ProjectDomain: "wald.hase.de", PublicHostnames: []string{"api.wald.hase.de", "blog.hase.de"}, BridgeIPv4: "10.249.7.10", Running: true})
	h.fleet.mu.Unlock()
	h.ready("sc2-acme-zq", "api", "api.wald.hase.de", "blog.hase.de")
	h.requestExplicit(h.claimHostname("blog.hase.de", "zq", "api"))
	h.passes(2)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	pushes := h.fleet.sidecarPushCount()

	h.dns.getErr = errors.New("cloudflare is down")
	if err := h.pass(); err == nil || strings.Contains(err.Error(), "sidecar routes not pushed") {
		t.Fatalf("pass error = %v, want only the zone read error", err)
	}
	if h.fleet.sidecarPushCount() != pushes+1 {
		t.Fatal("zq, which never used the sidecar, held back the push for zp while their zone was unreadable")
	}
	push := h.fleet.lastSidecarPush(t).Routes
	if routes := strings.Join(routeLines(push.Table), "\n"); strings.Contains(routes, "wald.hase.de") || strings.Contains(routes, "blog.hase.de") || certificateNames(push) != "baum.hase.de,shop.hase.de" {
		t.Fatalf("push while the zone was unreadable: routes\n%s\ncertificates %s", routes, certificateNames(push))
	}
}

// A zone the pass did not read says nothing about where a record points.
func TestRecordPlaceOfAZoneThatWasNotRead(t *testing.T) {
	now := time.Date(2026, 9, 12, 10, 0, 0, 0, time.UTC)
	r := &zoneReconciler{
		observedA: map[string]string{"shop.hase.de": "10.249.7.3"},
		zoneReads: map[string]zoneRead{"hase.de": {}, "down.de": {err: errors.New("cloudflare is down")}},
		places:    map[string]placeSeen{"shop.hase.de": {atSidecar: true, since: now.Add(-time.Hour)}},
		passNow:   now,
	}
	for _, c := range []struct {
		name, zone string
		want       recordPlace
	}{
		{"shop.hase.de", "hase.de", recordAtSidecar},
		{"blog.hase.de", "hase.de", recordAbsent},
		{"shop.down.de", "down.de", recordUnknown},
		{"shop.other.de", "other.de", recordUnknown},
	} {
		if got := r.recordPlace([]string{c.name}, c.zone, "10.249.7.3", false); got != c.want {
			t.Errorf("place of %s in zone %s = %d, want %d", c.name, c.zone, got, c.want)
		}
	}
}

// Retaining ends with the name. A Project whose records were read on its
// Machines is dropped from the push even when its certificate row is not
// usable: the push neither carries nor retains it, so the sidecar deletes
// its certificate directory. The names still at the sidecar are retained.
func TestSidecarRouting_RetainEndsOnceANameLeftTheSidecar(t *testing.T) {
	h := sidecarHarness(t)
	claim(t, h.db, "wald.hase.de", "acme", "zq")
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, ZoneMachine{Tenant: "acme", Project: "zq", IncusProject: "sc2-acme-zq", Name: "api",
		ProjectDomain: "wald.hase.de", PublicHostnames: []string{"api.wald.hase.de"}, BridgeIPv4: "10.249.7.10", Running: true})
	h.fleet.mu.Unlock()
	h.ready("sc2-acme-zq", "api", "api.wald.hase.de")
	h.passes(2)
	h.setRouting(RoutingSidecar)
	if _, err := SetProjectRouting(h.ctx, h.db, "acme", "zq", RoutingSidecar); err != nil {
		t.Fatal(err)
	}
	h.passes(2)
	if _, err := SetProjectRouting(h.ctx, h.db, "acme", "zq", RoutingMachine); err != nil {
		t.Fatal(err)
	}
	h.passes(1)
	if got := certificateNames(h.fleet.lastSidecarPush(t).Routes); got != "baum.hase.de,shop.hase.de,wald.hase.de" {
		t.Fatalf("certificates in the pass that moves zq's records = %s", got)
	}
	h.passes(1)
	h.settle()

	h.rec.directory = LetsEncryptProductionDirectory
	h.issuer.err = errors.New("acme is down")
	_ = h.pass()
	push := h.fleet.lastSidecarPush(t).Routes
	if got := strings.Join(push.Retain, ","); got != "baum.hase.de,shop.hase.de" || len(push.Certificates) != 0 {
		t.Fatalf("push after zq left the sidecar: retained %q, certificates %q, want only zp's names retained", got, certificateNames(push))
	}
}

// retiredAndRolledBack is sidecarHarness after zp went to sidecar-only,
// which removed web's certificates, and was set back to machine before a
// pass ran.
func retiredAndRolledBack(t *testing.T, beforeRollback func(h *zoneHarness)) *zoneHarness {
	t.Helper()
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	h.setRouting(RoutingSidecarOnly)
	h.passes(1)
	h.settle()
	h.passes(1)
	if h.fleet.removalCount() != 2 {
		t.Fatalf("removals under sidecar-only = %+v, want both certificates", h.fleet.removals)
	}
	if beforeRollback != nil {
		beforeRollback(h)
	}
	h.setRouting(RoutingSidecar)
	h.setRouting(RoutingMachine)
	return h
}

func (h *zoneHarness) setWebRunning(running bool) {
	h.fleet.mu.Lock()
	defer h.fleet.mu.Unlock()
	h.fleet.machines[0].Running, h.fleet.machines[0].BridgeIPv4 = running, ""
	if running {
		h.fleet.machines[0].BridgeIPv4 = "10.249.7.9"
	}
}

// A Machine that was stopped while its Project kept no certificates on
// Machines holds nothing back, so the Project Domain wildcard leaves the
// sidecar without it. When it starts, its name gets a record only after a
// pass has read the Project Certificate on it.
func TestSidecarRouting_AMachineStartedAfterTheRollbackGetsItsRecordWithItsCertificate(t *testing.T) {
	h := retiredAndRolledBack(t, func(h *zoneHarness) { h.setWebRunning(false) })
	h.passes(2)
	const stopped = "*.shop=10.249.7.3,shop=10.249.7.3"
	if got := h.aRecords(); got != stopped {
		t.Fatalf("records with web stopped = %s, want %s", got, stopped)
	}

	h.setWebRunning(true)
	h.fleet.pushErr = errors.New("the machine does not take the certificate")
	for i := 0; i < 2; i++ {
		if err := h.pass(); err == nil || !strings.Contains(err.Error(), "push certificate to sc2-acme-zp/web") {
			t.Fatalf("pass error = %v", err)
		}
		if got := h.aRecords(); got != stopped {
			t.Fatalf("a record was written for a machine without its certificate: %s, want %s", got, stopped)
		}
	}

	h.fleet.pushErr = nil
	kicks := 0
	h.rec.setKick(func() { kicks++ })
	h.passes(1)
	if kicks != 2 {
		t.Fatalf("the pass that pushed both held certificates asked for %d passes, want one per certificate", kicks)
	}
	h.passes(1)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records after web held its certificates = %s, want %s", got, want)
	}
	if kicks != 2 {
		t.Fatalf("a settled machine asked for another pass: %d", kicks)
	}
}

// A new Machine that cannot take certificates still gets its record at
// once, as before sidecar routing existed: there is nothing to wait for.
func TestZoneReconcile_AMachineWithoutAMarkerGetsItsRecordAtOnce(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, zoneMachine("old", "10.249.7.5", true))
	h.fleet.mu.Unlock()
	h.passes(1)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,old.baum=10.249.7.5,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
}

// A failed sidecar lookup leaves the place of every record unknown. The
// names the tenant's sidecar was handed may still be there, so they stay
// until their Machine holds the certificate.
func TestSidecarRouting_FailedSidecarLookupHoldsTheNamesTheSidecarWasHanded(t *testing.T) {
	h := retiredAndRolledBack(t, nil)
	const atSidecar, atMachine = "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3", "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"
	h.fleet.sidecarListErr = errors.New("incus is down")
	h.fleet.pushErr = errors.New("the machine does not take the certificate")
	for i := 0; i < 2; i++ {
		if err := h.pass(); err == nil || !strings.Contains(err.Error(), "incus is down") {
			t.Fatalf("pass error = %v", err)
		}
		if got := h.aRecords(); got != atSidecar {
			t.Fatalf("records moved to a machine without certificates while the sidecar lookup failed: %s, want %s", got, atSidecar)
		}
	}

	h.fleet.pushErr = nil
	_ = h.pass()
	_ = h.pass()
	if got := h.aRecords(); got != atMachine {
		t.Fatalf("records after the machine held its certificates = %s, want %s", got, atMachine)
	}
}

// The lookup fails for every tenant at once. A tenant whose sidecar was
// never handed a table has no name there, so its records are converged as
// before, also for a Machine that lacks its certificate.
func TestSidecarRouting_FailedSidecarLookupDoesNotHoldATenantThatNeverPushed(t *testing.T) {
	h := sidecarHarness(t)
	claim(t, h.db, "wald.hase.de", "beta", "p")
	if _, err := SetProjectRouting(h.ctx, h.db, "beta", "p", RoutingSidecar); err != nil {
		t.Fatal(err)
	}
	h.fleet.sidecarListErr = errors.New("incus is down")
	h.fleet.pushErr = errors.New("the machine does not take the certificate")
	h.fleet.mu.Lock()
	h.fleet.machines[0].BridgeIPv4 = "10.249.7.19"
	delete(h.fleet.files, "sc2-acme-zp/web:"+tenant.MachineTLSHostCertPath("baum.hase.de"))
	h.fleet.mu.Unlock()
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "incus is down") {
		t.Fatalf("pass error = %v", err)
	}
	if got, want := h.aRecords(), "*.shop=10.249.7.19,shop=10.249.7.19,web.baum=10.249.7.19"; got != want {
		t.Fatalf("records of a tenant that never used the sidecar = %s, want %s", got, want)
	}
}

// A Machine without a per-name Caddy Setup Marker never receives a
// certificate, so after a move to machine its name stays at the sidecar.
// That is logged as a warning, once, and the routing status names it.
func TestSidecarRouting_AMachineWithoutAMarkerIsReportedAsHeldAtTheSidecar(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, zoneMachine("old", "10.249.7.5", true))
	h.fleet.mu.Unlock()
	h.setRouting(RoutingSidecar)
	h.passes(1)
	h.setRouting(RoutingMachine)
	h.passes(3)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
	const warning = "WARN zone reconcile: old.baum.hase.de: the record stays at the sidecar: sc2-acme-zp/old has no per-name Caddy Setup Marker"
	if n := h.logged(warning); n != 1 {
		t.Fatalf("the warning was logged %d times, want once; log:\n%s", n, strings.Join(h.logs, "\n"))
	}

	if err := UpsertUser(h.ctx, h.db, User{UserKey: "acme", GitHubUsername: "acme", Allowlisted: true}); err != nil {
		t.Fatal(err)
	}
	token, err := CreateCLIToken(h.ctx, h.db, "acme", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	api := NewHandler(h.db, HandlerOptions{
		AuthHostname:        "login.sc.hase.de",
		Projects:            &fakeProjectCreator{},
		ProjectDomains:      &fakeProjectDomains{},
		ProjectRoutingHolds: h.rec.RoutingHolds,
	})
	code, out := zoneRequest(t, api, token, http.MethodGet, "/api/projects/zp/routing", "")
	held, _ := out["held"].([]any)
	if code != http.StatusOK || out["routing"] != "machine" || len(held) != 1 {
		t.Fatalf("routing status: %d %v, want one held name", code, out)
	}
	want := map[string]any{
		"name": "old.baum.hase.de", "machine": "old", "place": "sidecar", "reason": "no-setup-marker",
		"detail": "sc2-acme-zp/old has no per-name Caddy Setup Marker (" + tenant.CaddySetupMarkerPath + "), so it is never pushed certificate baum.hase.de",
	}
	if got := held[0].(map[string]any); fmt.Sprint(got) != fmt.Sprint(want) {
		t.Fatalf("held name = %v, want %v", got, want)
	}

	// A settled Project reports nothing, and the field is absent.
	h.ready("sc2-acme-zp", "old", "old.baum.hase.de")
	h.passes(3)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,old.baum=10.249.7.5,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records after old took its certificate = %s, want %s", got, want)
	}
	if _, out := zoneRequest(t, api, token, http.MethodGet, "/api/projects/zp/routing", ""); out["held"] != nil {
		t.Fatalf("a settled project reports held names: %v", out)
	}
}

// A row written before the names were recorded says nothing about any name
// and is stored as a sentinel. An empty list is a list: it serves no name.
func TestSidecarRoutePushLegacyRowIsASentinel(t *testing.T) {
	ctx := context.Background()
	db := newClaimsTestDB(t)
	if _, err := db.ExecContext(ctx, `INSERT INTO sidecar_route_pushes (tenant, names, created_at) VALUES ('old', '', '2026-12-11T00:00:00Z')`); err != nil {
		t.Fatal(err)
	}
	if _, err := db.ExecContext(ctx, `INSERT INTO sidecar_route_pushes (tenant, created_at) VALUES ('older', '2026-12-11T00:00:00Z')`); err != nil {
		t.Fatal(err)
	}
	if err := migrateSidecarRoutePushNames(ctx, db); err != nil {
		t.Fatal(err)
	}
	pushes, err := listSidecarRoutePushes(ctx, db)
	if err != nil {
		t.Fatal(err)
	}
	for _, tenantName := range []string{"old", "older"} {
		if got := pushes[tenantName]; got.names != sidecarRoutePushLegacyNames || !got.mayServe("baum.hase.de") {
			t.Fatalf("legacy row of %s = %q, want the sentinel, which may serve every name", tenantName, got.names)
		}
	}
	if (sidecarRoutePush{}).mayServe("baum.hase.de") {
		t.Fatal("an empty list may serve a name")
	}
	if listed := (sidecarRoutePush{names: "baum.hase.de\nshop.hase.de"}); !listed.mayServe("shop.hase.de") || listed.mayServe("wald.hase.de") {
		t.Fatal("a list serves exactly its names")
	}
}

// A Machine created before the forwarder shipped has none until its next
// caddy-setup refresh. Its records stay with it when the Project moves to
// the sidecar, it keeps its certificates, and the routing status names it.
// The records move in the pass that sees the forwarder active.
func TestSidecarRouting_RecordsStayAtAMachineWithoutTheForwarder(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.mu.Lock()
	h.fleet.machines = append(h.fleet.machines, zoneMachine("new", "10.249.7.11", true))
	h.fleet.mu.Unlock()
	h.ready("sc2-acme-zp", "new", "new.baum.hase.de")
	h.passes(3)
	h.fleet.setForwarderDown("sc2-acme-zp/web", true)

	h.setRouting(RoutingSidecar)
	h.passes(3)
	const held = "*.baum=10.249.7.3,*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"
	if got := h.aRecords(); got != held {
		t.Fatalf("records with web's forwarder missing = %s, want %s", got, held)
	}
	if _, setups := h.fleet.forwarderLog(); setups != "sc2-acme-zp/web" {
		t.Fatalf("forwarder-setup ran on %q, want once on web", setups)
	}
	// The sidecar is ready for the name before its record moves.
	if got := strings.Join(routeLines(h.fleet.lastSidecarPush(t).Routes.Table), " "); !strings.Contains(got, "web.baum.hase.de>web@10.249.7.9:3000 derived") {
		t.Fatalf("the Route Table lacks the held Machine: %s", got)
	}
	holds := h.rec.RoutingHolds("acme", "zp")
	var lines []string
	for _, hold := range holds {
		lines = append(lines, hold.Name+" "+hold.Machine+" "+hold.Place+" "+hold.Reason)
	}
	if got, want := strings.Join(lines, "; "), "shop.hase.de web machine forwarder-missing; web.baum.hase.de web machine forwarder-missing"; got != want {
		t.Fatalf("holds = %s, want %s", got, want)
	}
	if got, want := holds[1].String(), "web.baum.hase.de: the record stays at the Machine: the forwarder ("+tenant.ForwarderUnitName+") is not active on sc2-acme-zp/web"; got != want {
		t.Fatalf("hold line = %q, want %q", got, want)
	}

	// The Machine serves its names itself, so it keeps their certificates.
	h.setRouting(RoutingSidecarOnly)
	h.passes(3)
	if got := h.aRecords(); got != held {
		t.Fatalf("records under sidecar-only = %s, want %s", got, held)
	}
	for _, removal := range h.fleet.removals {
		if removal.Instance == "sc2-acme-zp/web" {
			t.Fatalf("a certificate left the Machine that still serves its names: %+v", removal)
		}
	}
	for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
		if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath(name)); !ok {
			t.Fatalf("the key of %s left the Machine that still serves it", name)
		}
	}

	h.fleet.setForwarderDown("sc2-acme-zp/web", false)
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records once the forwarder is active = %s, want %s", got, want)
	}
	if holds := h.rec.RoutingHolds("acme", "zp"); len(holds) != 0 {
		t.Fatalf("holds after the move: %+v", holds)
	}
	h.passes(2)
	h.settle()
	h.passes(1)
	if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("baum.hase.de")); ok {
		t.Fatal("sidecar-only left the key on the Machine after its names moved")
	}
}

// forwarder-setup from the platform payload is all an older Machine needs:
// the pass runs it, and the records move in the same pass.
func TestSidecarRouting_ForwarderSetupLetsTheRecordsMove(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.setForwarderDown("sc2-acme-zp/web", true)
	h.fleet.forwarderSetupWorks = true
	h.setRouting(RoutingSidecar)
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
	if _, setups := h.fleet.forwarderLog(); setups != "sc2-acme-zp/web" {
		t.Fatalf("forwarder-setup ran on %q", setups)
	}
	// A forwarder seen active is not asked about again.
	checks, _ := h.fleet.forwarderLog()
	h.passes(3)
	if after, _ := h.fleet.forwarderLog(); after != checks {
		t.Fatalf("a settled Project kept checking the forwarder: %s, before %s", after, checks)
	}
}

// A Machine that cannot be asked keeps its records too.
func TestSidecarRouting_RecordsStayAtAMachineThatCannotBeAskedForItsForwarder(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.fleet.mu.Lock()
	h.fleet.unreachable["sc2-acme-zp/web"] = true
	h.fleet.mu.Unlock()
	_ = h.pass()
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
	holds := h.rec.RoutingHolds("acme", "zp")
	if len(holds) != 2 || holds[0].Place != RoutingHoldAtMachine || holds[0].Reason != RoutingHoldUnreadable {
		t.Fatalf("holds = %+v", holds)
	}
}

// A stopped Machine serves nothing and is asked nothing: its names move.
func TestSidecarRouting_AStoppedMachineIsNotAskedForItsForwarder(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.setForwarderDown("sc2-acme-zp/web", true)
	h.setWebRunning(false)
	h.setRouting(RoutingSidecar)
	h.passes(2)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
	if checks, _ := h.fleet.forwarderLog(); checks != "" {
		t.Fatalf("a stopped Machine was asked for its forwarder: %s", checks)
	}
}

// A forwarder that an earlier pass saw active is asked again before a record
// moves to the sidecar: a Project that went through the sidecar once and came
// back does not move to a Machine whose forwarder stopped in between.
func TestSidecarRouting_AForwarderSeenActiveIsAskedAgainBeforeARecordMoves(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(2)
	h.setRouting(RoutingMachine)
	h.settle()
	h.passes(3)
	const atMachine = "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"
	if got := h.aRecords(); got != atMachine {
		t.Fatalf("records back on the machine = %s, want %s", got, atMachine)
	}
	h.fleet.setForwarderDown("sc2-acme-zp/web", true)
	before, _ := h.fleet.forwarderLog()

	h.setRouting(RoutingSidecar)
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,"+atMachine; got != want {
		t.Fatalf("records with the forwarder stopped since it was seen = %s, want %s", got, want)
	}
	holds := h.rec.RoutingHolds("acme", "zp")
	if len(holds) != 2 || holds[0].Place != RoutingHoldAtMachine || holds[0].Reason != RoutingHoldForwarderMissing {
		t.Fatalf("holds = %+v", holds)
	}
	// One ask for the Machine, not one per name.
	if after, _ := h.fleet.forwarderLog(); after != before+",sc2-acme-zp/web" {
		t.Fatalf("forwarder checks = %s, want one more than %s", after, before)
	}

	h.fleet.setForwarderDown("sc2-acme-zp/web", false)
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records once the forwarder is active again = %s, want %s", got, want)
	}
}

// A routing change forgets what was learned about the Project's forwarders,
// so the next pass runs forwarder-setup again on a Machine whose forwarder
// stopped, and the records move in that pass.
func TestSidecarRouting_ARoutingChangeRunsForwarderSetupAgain(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(2)
	h.setRouting(RoutingMachine)
	h.settle()
	h.passes(3)
	h.fleet.setForwarderDown("sc2-acme-zp/web", true)
	h.fleet.forwarderSetupWorks = true

	h.setRouting(RoutingSidecar)
	h.rec.projectRoutingChanged("acme", "zp")
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
	if _, setups := h.fleet.forwarderLog(); setups != "sc2-acme-zp/web" {
		t.Fatalf("forwarder-setup ran on %q, want once on web", setups)
	}
}

// The routing status lists the names a sidecar-routed Project keeps at their
// Machines, as it lists the names a machine-routed one keeps at the sidecar.
func TestProjectRoutingAPIListsForwarderHolds(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.setForwarderDown("sc2-acme-zp/web", true)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	if err := UpsertUser(h.ctx, h.db, User{UserKey: "acme", GitHubUsername: "acme", Allowlisted: true}); err != nil {
		t.Fatal(err)
	}
	token, err := CreateCLIToken(h.ctx, h.db, "acme", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	api := NewHandler(h.db, HandlerOptions{AuthHostname: "login.sc.hase.de", ProjectRoutingHolds: h.rec.RoutingHolds})

	code, out := zoneRequest(t, api, token, http.MethodGet, "/api/projects/zp/routing", "")
	held, _ := out["held"].([]any)
	if code != http.StatusOK || out["routing"] != "sidecar" || len(held) != 2 {
		t.Fatalf("status with the forwarder missing: %d %v", code, out)
	}
	first, _ := held[0].(map[string]any)
	if first["name"] != "shop.hase.de" || first["machine"] != "web" || first["place"] != "machine" || first["reason"] != "forwarder-missing" {
		t.Fatalf("first hold = %v", first)
	}

	h.fleet.setForwarderDown("sc2-acme-zp/web", false)
	h.passes(1)
	if code, out := zoneRequest(t, api, token, http.MethodGet, "/api/projects/zp/routing", ""); code != http.StatusOK || out["held"] != nil {
		t.Fatalf("status once the records moved: %d %v", code, out)
	}
}

// A resolver may answer with the sidecar for the record's TTL after the
// records returned to the Machines. The sidecar keeps the routes and the
// certificates for that long, counted from the pass that read the records on
// the Machines, and a restarted Auth App starts counting again.
func TestSidecarRouting_TheSidecarKeepsANameUntilItsOldRecordExpired(t *testing.T) {
	h := sidecarHarness(t)
	var wakes []time.Duration
	h.rec.wake = func(d time.Duration) { wakes = append(wakes, d) }
	h.setRouting(RoutingSidecar)
	h.passes(2)
	served := h.fleet.lastSidecarPush(t).Routes
	h.settle()
	h.setRouting(RoutingMachine)
	h.passes(1)
	if got, want := h.aRecords(), "*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records after the rollback = %s, want %s", got, want)
	}
	stillServed := func(when string) {
		t.Helper()
		h.passes(1)
		push := h.fleet.lastSidecarPush(t).Routes
		if push.Withdraw || push.Table.Version != served.Table.Version || certificateNames(push) != "baum.hase.de,shop.hase.de" {
			t.Fatalf("%s: the sidecar lost its names: %+v", when, push)
		}
	}

	wakes = nil
	stillServed("the pass that read the records on the Machines")
	if len(wakes) != 1 || wakes[0] != zoneRecordSettle {
		t.Fatalf("passes asked for = %v, want one after %s", wakes, zoneRecordSettle)
	}
	h.now = h.now.Add(zoneRecordTTL)
	stillServed("one TTL later")
	if len(wakes) != 1 {
		t.Fatalf("passes asked for = %v, want none for a wait that already has one", wakes)
	}

	// A restart forgets when the records were read; it never shortens the wait.
	h.restart()
	h.rec.wake = func(time.Duration) {}
	stillServed("the first pass of a restarted Auth App")
	h.now = h.now.Add(zoneRecordSettle - time.Second)
	stillServed("a restarted Auth App, just before its own wait is over")

	h.now = h.now.Add(time.Second)
	h.passes(1)
	if push := h.fleet.lastSidecarPush(t).Routes; !push.Withdraw || len(push.Table.Routes) != 0 || len(push.Certificates) != 0 {
		t.Fatalf("push after the wait = %+v, want the clearing push", push)
	}
}

// The same wait holds on the way there: under sidecar-only a Machine keeps
// its certificates until the records were read at the sidecar for the TTL,
// because a resolver may still answer with the Machine.
func TestSidecarRouting_SidecarOnlyKeepsTheKeyUntilTheOldRecordExpired(t *testing.T) {
	h := sidecarHarness(t)
	h.setRouting(RoutingSidecar)
	h.passes(1)
	h.setRouting(RoutingSidecarOnly)
	pushes := h.fleet.pushCount()
	h.passes(1)
	h.now = h.now.Add(zoneRecordSettle - time.Second)
	h.passes(1)
	if h.fleet.removalCount() != 0 {
		t.Fatalf("certificates left the Machine before the old records expired: %+v", h.fleet.removals)
	}
	if h.fleet.pushCount() != pushes {
		t.Fatalf("certificates were pushed to a Machine that is about to lose them: %d pushes, want %d", h.fleet.pushCount(), pushes)
	}
	h.now = h.now.Add(time.Second)
	h.passes(1)
	for _, name := range []string{"baum.hase.de", "shop.hase.de"} {
		if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath(name)); ok {
			t.Fatalf("the key of %s is still on the Machine after the wait", name)
		}
	}
}

// A name inside the Project Domain whose own record waited at its Machine
// for the forwarder moves long after the Project's wildcard settled at the
// sidecar. The wait counts from the pass that read the name's own record
// gone: until then a resolver may still answer with the Machine.
func TestSidecarRouting_SidecarOnlyKeepsTheKeyUntilAHeldNamesOwnRecordExpired(t *testing.T) {
	h := sidecarHarness(t)
	h.fleet.setForwarderDown("sc2-acme-zp/web", true)
	h.setRouting(RoutingSidecar)
	h.passes(2)
	h.setRouting(RoutingSidecarOnly)
	h.passes(2)
	h.settle()
	h.passes(2)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.9,shop=10.249.7.9,web.baum=10.249.7.9"; got != want {
		t.Fatalf("records with the forwarder missing = %s, want %s", got, want)
	}
	keyOnMachine := func() bool {
		_, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("baum.hase.de"))
		return ok
	}

	h.fleet.setForwarderDown("sc2-acme-zp/web", false)
	h.passes(1)
	if got, want := h.aRecords(), "*.baum=10.249.7.3,*.shop=10.249.7.3,shop=10.249.7.3"; got != want {
		t.Fatalf("records once the forwarder is active = %s, want %s", got, want)
	}
	if !keyOnMachine() {
		t.Fatal("the pass that deleted web.baum also removed the Machine's key of baum.hase.de")
	}
	h.passes(1)
	h.now = h.now.Add(zoneRecordSettle - time.Second)
	h.passes(1)
	if !keyOnMachine() {
		t.Fatal("the key of baum.hase.de left the Machine before the name's own record expired")
	}
	h.now = h.now.Add(time.Second)
	h.passes(1)
	if keyOnMachine() {
		t.Fatal("the key of baum.hase.de is still on the Machine after the wait")
	}
}

// A pass that stops at a database error read no record, so it says nothing
// about where one points: the waits that run are not started again.
func TestSidecarRouting_AnAbortedPassKeepsTheWaitsRunning(t *testing.T) {
	h := sidecarHarness(t)
	h.rec.wake = func(time.Duration) {}
	h.setRouting(RoutingSidecar)
	h.passes(2)
	h.settle()
	h.setRouting(RoutingMachine)
	h.passes(2)
	h.now = h.now.Add(zoneRecordSettle - time.Second)

	rename := func(from, to string) {
		t.Helper()
		if _, err := h.db.ExecContext(h.ctx, "ALTER TABLE "+from+" RENAME TO "+to); err != nil {
			t.Fatal(err)
		}
	}
	rename("sidecar_route_pushes", "sidecar_route_pushes_away")
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "list sidecar route tenants") {
		t.Fatalf("pass error = %v, want the listing error", err)
	}
	rename("sidecar_route_pushes_away", "sidecar_route_pushes")

	h.now = h.now.Add(time.Second)
	h.passes(1)
	if push := h.fleet.lastSidecarPush(t).Routes; !push.Withdraw {
		t.Fatalf("the push after the wait carries %d routes, want the clearing push: the aborted pass started the wait again", len(push.Table.Routes))
	}
}

// A zone that cannot be read holds the tenant's push, and nothing else: the
// names behind it in the list are still asked about, so their waits run on.
func TestSidecarCertificateNames_AnUnreadZoneKeepsTheWaitsOfTheOtherZones(t *testing.T) {
	start := time.Date(2026, 9, 12, 10, 0, 0, 0, time.UTC)
	r := &zoneReconciler{places: map[string]placeSeen{}, observedA: map[string]string{}, wake: func(time.Duration) {}}
	claims := []ProjectDomainClaim{
		{Tenant: "acme", Project: "a", Domain: "a.down.de", Zone: "down.de", Routing: RoutingMachine},
		{Tenant: "acme", Project: "b", Domain: "b.hase.de", Zone: "hase.de", Routing: RoutingMachine},
	}
	explicit := []MachineHostname{{Tenant: "acme", Project: "b", Machine: "web", Hostname: "shop.hase.de", Zone: "hase.de"}}
	pass := func(after time.Duration, downErr error) (string, string) {
		r.passNow, r.settleDue, r.placeRead = start.Add(after), time.Time{}, map[string]struct{}{}
		r.zoneReads = map[string]zoneRead{"hase.de": {}, "down.de": {err: downErr}}
		hostnames, unreadZone := r.sidecarCertificateNames("acme", "10.249.7.3", claims, explicit, func(string) bool { return true })
		r.wakeForSettling()
		return strings.Join(hostnames, ","), unreadZone
	}

	if got, unread := pass(0, nil); got != "a.down.de,b.hase.de,shop.hase.de" || unread != "" {
		t.Fatalf("names leaving the sidecar = %q (unread zone %q), want all three", got, unread)
	}
	if got, unread := pass(zoneRecordSettle-time.Second, errors.New("cloudflare is down")); got != "" || unread != "down.de" {
		t.Fatalf("with down.de unread: names %q, unread zone %q, want no names and down.de", got, unread)
	}
	if got, unread := pass(zoneRecordSettle, nil); got != "" || unread != "" {
		t.Fatalf("names at the sidecar after the wait = %q (unread zone %q), want none: the unread zone started the waits of hase.de again", got, unread)
	}
}

// A failed sidecar lookup leaves every place unknown. It does not start the
// wait of a Project that left the sidecar again.
func TestSidecarRouting_AFailedSidecarLookupKeepsTheWaitsRunning(t *testing.T) {
	h := sidecarHarness(t)
	h.rec.wake = func(time.Duration) {}
	h.setRouting(RoutingSidecar)
	h.passes(2)
	h.settle()
	h.setRouting(RoutingMachine)
	h.passes(2)
	h.now = h.now.Add(zoneRecordSettle - time.Second)

	h.fleet.sidecarListErr = errors.New("incus is down")
	if err := h.pass(); err == nil || !strings.Contains(err.Error(), "incus is down") {
		t.Fatalf("pass error = %v", err)
	}
	h.fleet.sidecarListErr = nil

	h.now = h.now.Add(time.Second)
	h.passes(1)
	if push := h.fleet.lastSidecarPush(t).Routes; !push.Withdraw {
		t.Fatalf("the push after the wait carries certificates %q, want the clearing push: the failed lookup started the wait again", certificateNames(push))
	}
}

// Routing that changes again inside the TTL wait leaves no name unserved:
// wherever a resolver may still send a client, the Machine holds the key or
// the sidecar holds the route and the certificate.
func TestSidecarRouting_FlipsInsideTheWaitLeaveNoNameUnserved(t *testing.T) {
	h := sidecarHarness(t)
	h.rec.wake = func(time.Duration) {}
	const sidecar, machine, step = "10.249.7.3", "10.249.7.9", 10 * time.Second
	names := []struct{ name, certificate string }{{"web.baum.hase.de", "baum.hase.de"}, {"shop.hase.de", "shop.hase.de"}}
	type answers struct {
		until time.Time
		at    map[string]string
	}
	var given []answers
	resolve := func() map[string]string {
		records := map[string]string{}
		for _, record := range strings.Split(h.aRecords(), ",") {
			name, address, _ := strings.Cut(record, "=")
			records[name] = address
		}
		at := map[string]string{"shop.hase.de": records["shop"], "web.baum.hase.de": records["web.baum"]}
		if at["web.baum.hase.de"] == "" {
			at["web.baum.hase.de"] = records["*.baum"]
		}
		return at
	}
	servedBySidecar := func(name, certificate string) bool {
		if h.fleet.sidecarPushCount() == 0 {
			return false
		}
		push := h.fleet.lastSidecarPush(t).Routes
		routed := false
		for _, route := range push.Table.Routes {
			routed = routed || route.Name == name
		}
		return routed && strings.Contains(","+certificateNames(push)+",", ","+certificate+",")
	}
	tick := func(phase string) {
		t.Helper()
		h.passes(1)
		given = append(given, answers{at: resolve()})
		for i, answer := range given {
			if !answer.until.IsZero() && !answer.until.Add(zoneRecordTTL).After(h.now) {
				continue
			}
			for _, n := range names {
				switch address := answer.at[n.name]; address {
				case machine:
					if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath(n.certificate)); !ok {
						t.Fatalf("%s: a resolver may give the Machine for %s, which holds no key of %s", phase, n.name, n.certificate)
					}
				case sidecar:
					if !servedBySidecar(n.name, n.certificate) {
						t.Fatalf("%s: a resolver may give the sidecar for %s, which does not serve it", phase, n.name)
					}
				default:
					t.Fatalf("%s: %s resolved to %q", phase, n.name, address)
				}
			}
			if i == len(given)-1 {
				break
			}
			if answer.until.IsZero() {
				given[i].until = h.now
			}
		}
		h.now = h.now.Add(step)
	}
	run := func(routing ProjectRouting, ticks int) {
		t.Helper()
		h.setRouting(routing)
		for i := 0; i < ticks; i++ {
			tick(fmt.Sprintf("%s, pass %d", routing, i+1))
		}
	}

	run(RoutingSidecar, 3)
	run(RoutingSidecarOnly, 2)
	run(RoutingSidecar, 2)
	run(RoutingMachine, 3)
	run(RoutingSidecar, 3)
	run(RoutingSidecarOnly, 10)
	if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("baum.hase.de")); ok {
		t.Fatal("sidecar-only never removed the key from the Machine")
	}
	run(RoutingSidecar, 2)
	run(RoutingMachine, 10)
	if push := h.fleet.lastSidecarPush(t).Routes; !push.Withdraw {
		t.Fatalf("the sidecar was never cleared after the rollback: certificates %q", certificateNames(push))
	}
}

// A Project whose claim was born sidecar-only (#376) never has a record at
// a Machine, so no Machine of it ever gets a certificate: not while the
// sidecar is still unverified and the Project's wildcard has no record yet,
// and not once the sidecar serves the names.
func TestSidecarRouting_AProjectBornSidecarOnlyPushesNoCertificateToMachines(t *testing.T) {
	web := zoneMachine("web", "10.249.7.9", true)
	h := newZoneHarness(t, web)
	if _, err := h.db.ExecContext(h.ctx, `DELETE FROM project_domain_claims`); err != nil {
		t.Fatal(err)
	}
	if _, _, err := ClaimProjectDomain(h.ctx, h.db, ClaimProjectDomainRequest{Domain: "baum.hase.de", Tenant: "acme", Project: "zp", UserKey: "acme", Routing: RoutingSidecarOnly}); err != nil {
		t.Fatal(err)
	}
	h.ready("sc2-acme-zp", "web", "web.baum.hase.de")
	h.fleet.sidecars = map[string]TenantSidecar{"acme": {Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}}
	h.fleet.sidecarPushErr = errors.New("the proxy is not installed yet")
	for i := 0; i < 3; i++ {
		_ = h.pass()
	}
	if h.state("baum.hase.de") != machineCertStateInstalled && h.row("baum.hase.de").Serial == "" {
		t.Fatalf("the project certificate was not issued: %+v", h.row("baum.hase.de"))
	}
	if got := h.aRecords(); got != "" {
		t.Fatalf("records before the sidecar was verified = %s", got)
	}
	if got := h.fleet.pushedHostnames(); len(got) != 0 {
		t.Fatalf("certificates pushed to a machine of a sidecar-only project before the sidecar served: %v", got)
	}
	held := h.rec.RoutingHolds("acme", "zp")
	if len(held) != 1 || held[0].Name != "web.baum.hase.de" || held[0].Place != RoutingHoldNoRecord || held[0].Reason != RoutingHoldSidecarNotServing {
		t.Fatalf("holds while the sidecar does not serve = %+v", held)
	}

	h.fleet.sidecarPushErr = nil
	h.passes(1)
	h.settle()
	h.passes(2)
	if got, want := h.aRecords(), "*.baum=10.249.7.3"; got != want {
		t.Fatalf("records = %s, want %s", got, want)
	}
	if got := certificateNames(h.fleet.lastSidecarPush(t).Routes); got != "baum.hase.de" {
		t.Fatalf("sidecar certificates = %s", got)
	}
	if got := h.fleet.pushedHostnames(); len(got) != 0 {
		t.Fatalf("certificates pushed to a machine of a sidecar-only project: %v", got)
	}
	if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("baum.hase.de")); ok {
		t.Fatal("the project key is on the machine")
	}
	if held := h.rec.RoutingHolds("acme", "zp"); len(held) != 0 {
		t.Fatalf("holds once the sidecar serves = %+v", held)
	}
}

// A Project that already serves explicit hostnames from its Machines gets
// its first claim on sidecar, not sidecar-only: a sidecar-only claim would
// take the certificates of those names off the Machines, the move
// checkProjectRoutingStep forbids. The note names the follow-up.
func TestSidecarRouting_AFreshClaimOverExplicitHostnamesKeepsMachineCertificates(t *testing.T) {
	web := zoneMachine("web", "10.249.7.9", true)
	web.ProjectDomain, web.PublicHostnames = "", []string{"shop.hase.de"}
	h := newZoneHarness(t, web)
	if _, err := h.db.ExecContext(h.ctx, `DELETE FROM project_domain_claims`); err != nil {
		t.Fatal(err)
	}
	h.ready("sc2-acme-zp", "web", "shop.hase.de")
	h.requestExplicit(h.claimHostname("shop.hase.de", "zp", "web"))
	h.fleet.sidecars = map[string]TenantSidecar{"acme": {Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}}
	h.passes(3)
	if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("shop.hase.de")); !ok {
		t.Fatal("the machine never got the certificate of shop.hase.de")
	}

	claims := newClaimRouting{routing: RoutingSidecarOnly, gate: sidecarRoutingGate{db: h.db, check: projectRoutingCheck(h.fleet), members: &fakeTenantMembershipManager{}}}
	c, _, note, err := claims.claim(h.ctx, h.db, ClaimProjectDomainRequest{Domain: "baum.hase.de", Tenant: "acme", Project: "zp", UserKey: "acme"})
	if err != nil || c.Routing != RoutingSidecar {
		t.Fatalf("claim = %+v, %v; want sidecar routing", c, err)
	}
	if !strings.Contains(note, "shop.hase.de") || !strings.Contains(note, "`sc project routing zp sidecar-only`") {
		t.Fatalf("note = %q", note)
	}
	h.fleet.mu.Lock()
	h.fleet.machines[0].ProjectDomain = "baum.hase.de"
	h.fleet.mu.Unlock()
	h.ready("sc2-acme-zp", "web", "shop.hase.de", "web.baum.hase.de")
	h.passes(2)
	h.settle()
	h.passes(2)
	if got := h.aRecords(); !strings.Contains(got, "shop=10.249.7.3") {
		t.Fatalf("shop.hase.de did not move to the sidecar: %s", got)
	}
	if h.fleet.removalCount() != 0 {
		t.Fatalf("certificates removed from the machine: %+v", h.fleet.removals)
	}
	if _, ok := h.fleet.file("sc2-acme-zp", "web", tenant.MachineTLSHostKeyPath("shop.hase.de")); !ok {
		t.Fatal("the key of shop.hase.de left the machine")
	}
}
