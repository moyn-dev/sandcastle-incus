package authapp

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"github.com/moyn-dev/sandcastle-incus/internal/config"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/projectbroker"
	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type fakeTenantMembershipManager struct {
	added, removed []string
	rendered       []string
	// ensured is each tenant whose Machine NIC filters were ensured.
	// nicFilters is what that reports, nicFiltersErr its failure.
	ensured       []string
	nicFilters    tenant.MachineNICFilters
	nicFiltersErr error
	// sharedTenants is what a suspend or resume of any user reports.
	sharedTenants []string
	suspendErr    error
	// unrendered is what a suspend reports beside its tenants.
	unrendered error
	// suspendedFact is what UserSuspendedV2 answers.
	suspendedFact    bool
	suspendedFactErr error
	// onResume runs inside ResumeUserV2, before it returns.
	onResume func(userKey string)
	// onStrip runs inside StripRevokedKeys with the strip's context.
	onStrip func(ctx context.Context, tenantName string)
	// loginKeys is the keys each removal and suspension was handed.
	loginKeys []string
	// onSuspend runs inside SuspendUserV2, so a test can read what the
	// handler had done by then.
	onSuspend func(userKey string)
	stripErr  error
	// stripGate, when set, holds every strip until it is closed.
	stripGate chan struct{}

	mu        sync.Mutex
	suspended []string
	resumed   []string
	stripped  []string
	stripCtx  []error
	stripTTL  []bool
}

func (m *fakeTenantMembershipManager) AddTenantMemberV2(_ context.Context, _ string, tenantName string, userKey string) ([]string, error) {
	m.added = append(m.added, tenantName+":"+userKey)
	return []string{userKey}, nil
}

func (m *fakeTenantMembershipManager) RemoveTenantMemberV2(_ context.Context, _ string, tenantName string, userKey string, loginKeys ...string) ([]string, error) {
	m.removed = append(m.removed, tenantName+":"+userKey)
	m.loginKeys = append(m.loginKeys, loginKeys...)
	return nil, nil
}

func (m *fakeTenantMembershipManager) RenderTenantProfilesV2(_ context.Context, _ string, tenantName string) error {
	m.rendered = append(m.rendered, tenantName)
	return nil
}

func (m *fakeTenantMembershipManager) EnsureMachineNICFiltersV2(_ context.Context, _ string, tenantName string) (tenant.MachineNICFilters, error) {
	m.ensured = append(m.ensured, tenantName)
	return m.nicFilters, m.nicFiltersErr
}

func (m *fakeTenantMembershipManager) StripRevokedKeys(ctx context.Context, _ string, tenantName string) ([]tenant.MachineKeyStatus, error) {
	if m.stripGate != nil {
		<-m.stripGate
	}
	_, hasDeadline := ctx.Deadline()
	alive := ctx.Err()
	if m.onStrip != nil {
		m.onStrip(ctx, tenantName)
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	m.stripped = append(m.stripped, tenantName)
	m.stripCtx = append(m.stripCtx, alive)
	m.stripTTL = append(m.stripTTL, hasDeadline)
	rows := []tenant.MachineKeyStatus{
		{Tenant: tenantName, IncusProject: "sc-" + tenantName + "-default", Machine: "web", Type: "container", State: tenant.MachineKeysEffective, RevokedKeys: &tenant.RevokedKeysReport{Removed: 1}},
		{Tenant: tenantName, IncusProject: "sc-" + tenantName + "-default", Machine: "off", Type: "container", State: tenant.MachineKeysStopped},
	}
	return rows, m.stripErr
}

func (m *fakeTenantMembershipManager) SuspendUserV2(_ context.Context, _ string, userKey string, loginKeys ...string) (tenant.Suspension, error) {
	if m.onSuspend != nil {
		m.onSuspend(userKey)
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	m.suspended = append(m.suspended, userKey)
	m.loginKeys = append(m.loginKeys, loginKeys...)
	return tenant.Suspension{Tenants: m.sharedTenants, Unrendered: m.unrendered}, m.suspendErr
}

func (m *fakeTenantMembershipManager) ResumeUserV2(_ context.Context, _ string, userKey string) ([]string, error) {
	if m.onResume != nil {
		m.onResume(userKey)
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	m.resumed = append(m.resumed, userKey)
	return m.sharedTenants, nil
}

func (m *fakeTenantMembershipManager) UserSuspendedV2(context.Context, string, string) (bool, error) {
	return m.suspendedFact, m.suspendedFactErr
}

func (m *fakeTenantMembershipManager) strips() []string {
	m.mu.Lock()
	defer m.mu.Unlock()
	return slices.Clone(m.stripped)
}

type fakeSidecarAddressReader struct{ byTenant map[string]string }

func (r fakeSidecarAddressReader) SidecarTailnetIPV2(_ context.Context, _ string, tenantName string) (string, error) {
	return r.byTenant[tenantName], nil
}

type fakeTenantProjectCreator struct {
	created []string
	images  []string
}

func (c *fakeTenantProjectCreator) SetProjectImage(_ context.Context, tenantName, project, image string) error {
	c.images = append(c.images, tenantName+"/"+project+"="+image)
	return nil
}
func (c *fakeTenantProjectCreator) CreateTenantProjectWithDomain(_ context.Context, tenantName, project, _, domain string) (projectbroker.ProjectResult, error) {
	return projectbroker.ProjectResult{Tenant: tenantName, Project: project, Domain: domain}, nil
}
func (c *fakeTenantProjectCreator) RerenderProjectProfiles(_ context.Context, tenantName, project string) error {
	c.images = append(c.images, "rerender:"+tenantName+"/"+project)
	return nil
}

func (c *fakeTenantProjectCreator) SetProjectDomain(context.Context, string, string, string) error {
	return nil
}
func (c *fakeTenantProjectCreator) SetMachinePublicHostnames(context.Context, string, string, string, []string) error {
	return nil
}
func (c *fakeTenantProjectCreator) DeleteTenantProject(context.Context, string, string) error {
	return nil
}

func (c *fakeTenantProjectCreator) CreateTenantProject(_ context.Context, tenantName, project, _ string) (projectbroker.ProjectResult, error) {
	c.created = append(c.created, tenantName+"/"+project)
	return projectbroker.ProjectResult{Tenant: tenantName, Project: project, IncusProject: "sc2-" + tenantName + "-" + project}, nil
}

// sharedTenantHandler: two Personal Tenants (thieso2, skorfmann) plus the
// Shared Tenant moyn-dev owned by nobody in particular, with both as members.
func sharedTenantHandler(t *testing.T, members *fakeTenantMembershipManager, projects *fakeTenantProjectCreator) (http.Handler, map[string]string) {
	t.Helper()
	db := authDBForTest(t)
	tokens := map[string]string{}
	for _, user := range []string{"thieso2", "skorfmann", "mallory"} {
		if err := UpsertUser(context.Background(), db, User{UserKey: user, GitHubUsername: user, Allowlisted: true}); err != nil {
			t.Fatal(err)
		}
		token, err := CreateCLIToken(context.Background(), db, user, timeNow())
		if err != nil {
			t.Fatal(err)
		}
		tokens[user] = token
	}
	handler := NewHandler(db, HandlerOptions{
		AuthHostname: "sc2.thieso2.dev",
		Admin:        testAuthAdminConfig(),
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "thieso2", CIDR: "10.248.1.0/24"},
			authTestTenant{Tenant: "skorfmann", CIDR: "10.248.2.0/24"},
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Suffix: "moyn", Projects: []string{"web"}, Members: []string{"thieso2", "skorfmann"}},
		)},
		TenantAccess:     &fakeTenantAccessManager{},
		TenantMembers:    members,
		SidecarAddresses: fakeSidecarAddressReader{byTenant: map[string]string{"moyn-dev": "100.64.0.9"}},
		Projects:         projects,
		ProjectDomains:   projects,
	})
	return handler, tokens
}

func TestProjectImageAPIWritesThroughTheAdminSeamForTheRequestTenant(t *testing.T) {
	projects := &fakeTenantProjectCreator{}
	handler, tokens := sharedTenantHandler(t, &fakeTenantMembershipManager{}, projects)
	req := httptest.NewRequest(http.MethodPut, "/api/projects/web/image", strings.NewReader(`{"image":"images:ubuntu/26.04/cloud"}`))
	req.Header.Set("Authorization", "Bearer "+tokens["skorfmann"])
	req.Header.Set(TenantHeader, "moyn-dev")
	res := httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusOK {
		t.Fatalf("set image = %d %q", res.Code, res.Body.String())
	}
	req = httptest.NewRequest(http.MethodDelete, "/api/projects/web/image", nil)
	req.Header.Set("Authorization", "Bearer "+tokens["skorfmann"])
	req.Header.Set(TenantHeader, "moyn-dev")
	res = httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusOK || !slices.Equal(projects.images, []string{"moyn-dev/web=images:ubuntu/26.04/cloud", "moyn-dev/web="}) {
		t.Fatalf("unset = %d images = %v", res.Code, projects.images)
	}
	req = httptest.NewRequest(http.MethodPost, "/api/projects/web/profile", nil)
	req.Header.Set("Authorization", "Bearer "+tokens["skorfmann"])
	req.Header.Set(TenantHeader, "moyn-dev")
	res = httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusOK || projects.images[len(projects.images)-1] != "rerender:moyn-dev/web" {
		t.Fatalf("rerender = %d images = %v", res.Code, projects.images)
	}
	req = httptest.NewRequest(http.MethodPut, "/api/projects/web/image", strings.NewReader(`{"image":"bad ref"}`))
	req.Header.Set("Authorization", "Bearer "+tokens["thieso2"])
	res = httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusBadRequest {
		t.Fatalf("bad ref = %d", res.Code)
	}
}

func TestTenantsAPIListsSharedTenantMembershipWithRemoteDetails(t *testing.T) {
	handler, tokens := sharedTenantHandler(t, &fakeTenantMembershipManager{}, &fakeTenantProjectCreator{})
	req := httptest.NewRequest(http.MethodGet, "/api/tenants", nil)
	req.Header.Set("Authorization", "Bearer "+tokens["skorfmann"])
	res := httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusOK {
		t.Fatalf("tenants = %d %q", res.Code, res.Body.String())
	}
	var payload TenantAccessListResult
	if err := json.Unmarshal(res.Body.Bytes(), &payload); err != nil {
		t.Fatal(err)
	}
	var names []string
	var shared TenantAccessSummary
	for _, tenantView := range payload.Tenants {
		names = append(names, tenantView.Tenant)
		if tenantView.Tenant == "moyn-dev" {
			shared = tenantView
		}
	}
	if !slices.Equal(names, []string{"moyn-dev", "skorfmann"}) {
		t.Fatalf("accessible tenants = %v", names)
	}
	if !shared.Shared || !shared.Member || shared.DNSSuffix != "moyn" || shared.DefaultProject != "default" ||
		shared.IncusProject != "sc2-moyn-dev-default" || shared.IncusRemoteAddress != "100.64.0.9" ||
		!slices.Equal(shared.Projects, []string{"default", "web"}) || !slices.Equal(shared.Members, []string{"skorfmann", "thieso2"}) {
		t.Fatalf("shared tenant view = %#v", shared)
	}
	// A non-member sees only their own tenant.
	req = httptest.NewRequest(http.MethodGet, "/api/tenants", nil)
	req.Header.Set("Authorization", "Bearer "+tokens["mallory"])
	res = httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if strings.Contains(res.Body.String(), "moyn-dev") {
		t.Fatalf("non-member sees the shared tenant: %s", res.Body.String())
	}
}

func TestProjectsAPIActsOnTheRequestTenantForMembersOnly(t *testing.T) {
	projects := &fakeTenantProjectCreator{}
	handler, tokens := sharedTenantHandler(t, &fakeTenantMembershipManager{}, projects)
	post := func(user, tenantHeader string) *httptest.ResponseRecorder {
		req := httptest.NewRequest(http.MethodPost, "/api/projects", strings.NewReader(`{"project":"api"}`))
		req.Header.Set("Authorization", "Bearer "+tokens[user])
		if tenantHeader != "" {
			req.Header.Set(TenantHeader, tenantHeader)
		}
		res := httptest.NewRecorder()
		handler.ServeHTTP(res, req)
		return res
	}
	if res := post("skorfmann", "moyn-dev"); res.Code != http.StatusOK {
		t.Fatalf("member create = %d %q", res.Code, res.Body.String())
	}
	if res := post("thieso2", ""); res.Code != http.StatusOK {
		t.Fatalf("own create = %d %q", res.Code, res.Body.String())
	}
	if res := post("mallory", "moyn-dev"); res.Code != http.StatusForbidden {
		t.Fatalf("non-member create = %d %q, want 403", res.Code, res.Body.String())
	}
	if !slices.Equal(projects.created, []string{"moyn-dev/api", "thieso2/api"}) {
		t.Fatalf("created = %v", projects.created)
	}
	// A new project always gets a default image: the install default when
	// neither the request nor the tenant's default project names one.
	if !slices.Equal(projects.images, []string{"moyn-dev/api=" + config.DefaultProjectImage, "thieso2/api=" + config.DefaultProjectImage}) {
		t.Fatalf("images = %v", projects.images)
	}
	req := httptest.NewRequest(http.MethodPost, "/api/projects", strings.NewReader(`{"project":"api2","image":"images:debian/13/cloud"}`))
	req.Header.Set("Authorization", "Bearer "+tokens["thieso2"])
	res := httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusOK || projects.images[len(projects.images)-1] != "thieso2/api2=images:debian/13/cloud" || !strings.Contains(res.Body.String(), `"image":"images:debian/13/cloud"`) {
		t.Fatalf("explicit image = %d %q images = %v", res.Code, res.Body.String(), projects.images)
	}
	req = httptest.NewRequest(http.MethodPost, "/api/projects", strings.NewReader(`{"project":"api3","image":"bad ref"}`))
	req.Header.Set("Authorization", "Bearer "+tokens["thieso2"])
	res = httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusBadRequest {
		t.Fatalf("bad image ref = %d", res.Code)
	}
}

func TestAdminGrantAndRevokeMaintainTenantMembership(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	strips := &keyStripRuns{}
	db := authDBForTest(t)
	access := &fakeTenantAccessManager{}
	handler := NewHandler(db, HandlerOptions{
		Admin: testAuthAdminConfig(),
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Projects: []string{"web"}, Members: []string{"thieso2"}},
		)},
		TenantAccess:  access,
		TenantMembers: members,
		keyStrips:     strips,
	})
	form := func(path, body string) *httptest.ResponseRecorder {
		req := httptest.NewRequest(http.MethodPost, path, strings.NewReader(body))
		req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		req.AddCookie(adminSessionCookieForTest(t, db))
		res := httptest.NewRecorder()
		handler.ServeHTTP(res, req)
		return res
	}
	if res := form("/admin/access/grant", "tenant=moyn-dev&user=skorfmann"); res.Code != http.StatusSeeOther {
		t.Fatalf("grant = %d %q", res.Code, res.Body.String())
	}
	// The certificate grant spans every app project the tenant has, and the
	// membership is recorded in Tenant Metadata.
	if len(access.grants) != 1 || !slices.Equal(access.grants[0].Projects, []string{"sc-moyn-dev", "sc-moyn-dev-default", "sc-moyn-dev-web"}) {
		t.Fatalf("grants = %#v", access.grants)
	}
	if !slices.Equal(members.added, []string{"moyn-dev:skorfmann"}) {
		t.Fatalf("added = %v", members.added)
	}
	if _, err := AllowlistGitHubUser(context.Background(), db, GitHubProfile{Login: "thieso2", ID: "7"}); err != nil {
		t.Fatal(err)
	}
	loginKey := validAuthAuthorizedKeyForTest(t)
	if _, _, err := SetUserSSHKey(context.Background(), db, "thieso2", loginKey); err != nil {
		t.Fatal(err)
	}
	if res := form("/admin/access/revoke", "tenant=moyn-dev&user=thieso2"); res.Code != http.StatusSeeOther {
		t.Fatalf("revoke = %d %q", res.Code, res.Body.String())
	}
	if len(access.revokes) != 1 || !slices.Equal(members.removed, []string{"moyn-dev:thieso2"}) {
		t.Fatalf("revokes = %#v removed = %v", access.revokes, members.removed)
	}
	// The key the per-Machine key write used is handed over to be tombstoned.
	if !slices.Equal(members.loginKeys, []string{loginKey}) {
		t.Fatalf("login keys handed to the revoke = %v", members.loginKeys)
	}
	// The member's key leaves the tenant's Machines; a grant strips nothing.
	strips.wait()
	if got := members.strips(); !slices.Equal(got, []string{"moyn-dev"}) {
		t.Fatalf("stripped tenants = %v", got)
	}
}

// The strip of a revoke takes an exec per Machine. The admin's request does
// not wait for it, the run is bounded and outlives the request, and every
// Machine's result is in the activity log.
func TestRevokeStripsKeysAfterTheResponse(t *testing.T) {
	members := &fakeTenantMembershipManager{stripGate: make(chan struct{}), stripErr: errors.New("1 Machine(s) still hold a revoked key")}
	strips := &keyStripRuns{}
	db := authDBForTest(t)
	sink := &entrySink{}
	handler := svclog.New("auth-app", nil, sink).HTTP(NewHandler(db, HandlerOptions{
		Admin: testAuthAdminConfig(),
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{"thieso2"}},
		)},
		TenantAccess:  &fakeTenantAccessManager{},
		TenantMembers: members,
		keyStrips:     strips,
	}))
	ctx, cancel := context.WithCancel(context.Background())
	req := httptest.NewRequest(http.MethodPost, "/admin/access/revoke", strings.NewReader("tenant=moyn-dev&user=thieso2")).WithContext(ctx)
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.AddCookie(adminSessionCookieForTest(t, db))
	res := httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusSeeOther {
		t.Fatalf("revoke = %d %q", res.Code, res.Body.String())
	}
	if got := members.strips(); len(got) != 0 {
		t.Fatalf("the response waited for the strip: %v", got)
	}
	cancel()
	close(members.stripGate)
	strips.wait()
	if got := members.strips(); !slices.Equal(got, []string{"moyn-dev"}) {
		t.Fatalf("stripped tenants = %v", got)
	}
	if members.stripCtx[0] != nil || !members.stripTTL[0] {
		t.Fatalf("the strip ran with context error %v, deadline %v; want a live context with a deadline", members.stripCtx[0], members.stripTTL[0])
	}
	var logged []string
	for _, entry := range sink.all() {
		logged = append(logged, entry.Event+" "+entry.Detail)
	}
	log := strings.Join(logged, "\n")
	for _, want := range []string{
		"revoked keys of tenant moyn-dev: sc-moyn-dev-default/web (container): effective; revoked keys: 1 removed, none present",
		"revoked keys of tenant moyn-dev: sc-moyn-dev-default/off (container): stopped",
		"are not removed everywhere: 1 Machine(s) still hold a revoked key (complete with: sc-adm tenant keys-migrate moyn-dev)",
		"revoke.strip_keys 1 Machine(s) still hold a revoked key",
	} {
		if !strings.Contains(log, want) {
			t.Fatalf("the activity log lacks %q:\n%s", want, log)
		}
	}
}

func sharedTenantLoginFixture(t *testing.T, reconciler *gatedSSHKeyReconciler, members *fakeTenantMembershipManager) loginKeyFixture {
	return newLoginKeyFixture(t, HandlerOptions{
		Admin:          testAuthAdminConfig(),
		TenantAccess:   &fakeTenantAccessManager{},
		MachineSSHKeys: reconciler,
		TenantMembers:  members,
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"},
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{"admin"}},
		)},
	})
}

// An approved device login is valid for ten minutes, longer than an allowlist
// removal takes. Its poll must not write the user's key back to a Machine
// the removal has stripped, and must not put a new key there that no
// tombstone names.
func TestAPollOfARemovedUserWritesNoKeyToAnyMachine(t *testing.T) {
	for _, name := range []string{"the key the user had", "a fresh key"} {
		t.Run(name, func(t *testing.T) {
			reconciler := &gatedSSHKeyReconciler{}
			f := sharedTenantLoginFixture(t, reconciler, &fakeTenantMembershipManager{})
			key := validAuthAuthorizedKeyForTest(t)
			first, second := f.approvedDeviceCode(t), f.approvedDeviceCode(t)
			f.poll(t, context.Background(), nil, first, key)
			f.awaitRun(t, first)
			if calls, _, _, _ := reconciler.snapshot(); len(calls) != 2 {
				t.Fatalf("fixture: an allowlisted user's poll wrote %v", calls)
			}
			if _, err := RemoveAllowlistedUser(context.Background(), f.db, "admin"); err != nil {
				t.Fatal(err)
			}
			if name == "a fresh key" {
				key = validAuthAuthorizedKeyForTest(t)
			}
			f.poll(t, context.Background(), nil, second, key)
			if f.runOf(second) != nil {
				t.Fatal("the poll of a removed user started a key distribution")
			}
			if calls, _, _, _ := reconciler.snapshot(); len(calls) != 2 {
				t.Fatalf("the poll of a removed user wrote to Machines: %v", calls[2:])
			}
		})
	}
}

// The per-Machine key write asks nobody whether a key is granted. A member
// whose keys are suspended gets none written into a Shared Tenant, by a
// login or by a grant, and neither does one whose suspension cannot be read.
func TestASuspendedMembersKeyIsWrittenToNoSharedTenant(t *testing.T) {
	for name, members := range map[string]*fakeTenantMembershipManager{
		"suspended":                     {suspendedFact: true},
		"the suspension cannot be read": {suspendedFactErr: errors.New("database is locked")},
	} {
		t.Run(name, func(t *testing.T) {
			reconciler := &gatedSSHKeyReconciler{}
			f := sharedTenantLoginFixture(t, reconciler, members)
			deviceCode, key := f.approvedDeviceCode(t), validAuthAuthorizedKeyForTest(t)
			f.poll(t, context.Background(), nil, deviceCode, key)
			f.awaitRun(t, deviceCode)
			calls, _, _, _ := reconciler.snapshot()
			if !slices.Equal(calls, []keyReconcileCall{{tenant: "admin", user: "admin", key: key}}) || len(members.rendered) != 0 {
				t.Fatalf("calls = %v, rendered = %v; want the Personal Tenant alone", calls, members.rendered)
			}
			if warned := strings.Contains(f.runs.warning(deviceCode), "suspension could not be read"); warned != (members.suspendedFactErr != nil) {
				t.Fatalf("warning = %q", f.runs.warning(deviceCode))
			}

			grant := httptest.NewRequest(http.MethodPost, "/admin/access/grant", strings.NewReader("tenant=moyn-dev&user=admin"))
			grant.Header.Set("Content-Type", "application/x-www-form-urlencoded")
			grant.AddCookie(f.cookie)
			granted := httptest.NewRecorder()
			f.handler.ServeHTTP(granted, grant)
			if len(members.added) != 1 {
				t.Fatalf("fixture: the grant did not reach the membership: %v, %d %s", members.added, granted.Code, granted.Body.String())
			}
			if calls, _, _, _ := reconciler.snapshot(); len(calls) != 1 {
				t.Fatalf("the grant wrote a suspended member's key: %v", calls[1:])
			}
		})
	}
}

func allowlistRemoveForTest(t *testing.T, handler http.Handler, db *sql.DB, user string) *httptest.ResponseRecorder {
	t.Helper()
	request := httptest.NewRequest(http.MethodPost, "/admin/allowlist/remove", strings.NewReader("github_username="+user))
	request.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	request.AddCookie(adminSessionCookieForTest(t, db))
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	return response
}

// A login reads the allowlist row, a removal then runs to its end, and the
// login resumes the user after the removal's last suspend. Whoever resumes
// reads the row again and takes the keys back out.
func TestAResumeThatARemovalOvertookSuspendsAgain(t *testing.T) {
	db := authDBForTest(t)
	strips := &keyStripRuns{}
	members := &fakeTenantMembershipManager{sharedTenants: []string{"acme", "moyn-dev"}}
	members.onResume = func(string) {
		if _, err := RemoveAllowlistedUser(context.Background(), db, "alice"); err != nil {
			t.Fatal(err)
		}
	}
	handler := NewHandler(db, HandlerOptions{
		GitHub:        fakeGitHubClient{verified: GitHubProfile{Login: "Alice", ID: "42"}},
		TenantMembers: members,
		keyStrips:     strips,
	})
	request := httptest.NewRequest(http.MethodPost, "/admin/allowlist", strings.NewReader("github_username=Alice"))
	request.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	request.AddCookie(adminSessionCookieForTest(t, db))
	handler.ServeHTTP(httptest.NewRecorder(), request)
	strips.wait()
	if !slices.Equal(members.resumed, []string{"alice"}) || !slices.Equal(members.suspended, []string{"alice"}) || !slices.Equal(members.strips(), []string{"acme", "moyn-dev"}) {
		t.Fatalf("resumed = %v, suspended = %v, stripped = %v", members.resumed, members.suspended, members.strips())
	}

	// A resume nobody overtook suspends nobody.
	members.onResume, members.suspended = nil, nil
	handler.ServeHTTP(httptest.NewRecorder(), request)
	if len(members.suspended) != 0 {
		t.Fatalf("an allowlisted user was suspended: %v", members.suspended)
	}
}

// A Shared Tenant that stored the suspension and then failed to render its
// profiles is that tenant's trouble. It must not keep the user allowlisted.
func TestAllowlistRemovalIsNotHeldUpByATenantThatDoesNotRender(t *testing.T) {
	db := authDBForTest(t)
	if _, err := AllowlistGitHubUser(context.Background(), db, GitHubProfile{Login: "alice", ID: "123"}); err != nil {
		t.Fatal(err)
	}
	key := validAuthAuthorizedKeyForTest(t)
	if _, _, err := SetUserSSHKey(context.Background(), db, "alice", key); err != nil {
		t.Fatal(err)
	}
	revoker := &fakeRestrictedRevoker{}
	strips := &keyStripRuns{}
	members := &fakeTenantMembershipManager{sharedTenants: []string{"acme"}, unrendered: errors.New("tenant acme: update profiles of sc-acme-web: no such image")}
	handler := NewHandler(db, HandlerOptions{RestrictedUsers: revoker, TenantMembers: members, keyStrips: strips})
	response := allowlistRemoveForTest(t, handler, db, "alice")
	if response.Code != http.StatusOK || !strings.Contains(response.Body.String(), "alice is off the Login Allowlist") || !strings.Contains(response.Body.String(), "no such image") {
		t.Fatalf("removal = %d %q", response.Code, response.Body.String())
	}
	if findUserForTest(t, db, "alice").Allowlisted || !slices.Equal(revoker.deleted, []string{"alice"}) {
		t.Fatalf("the user is still allowlisted or holds the certificate: deleted = %v", revoker.deleted)
	}
	strips.wait()
	if !slices.Equal(members.strips(), []string{"acme"}) {
		t.Fatalf("stripped = %v", members.strips())
	}
	// Both suspends were handed the key of the users table.
	if !slices.Equal(members.loginKeys, []string{key, key}) {
		t.Fatalf("login keys handed to the suspension = %v", members.loginKeys)
	}
}

// One tenant with hung Machines must not use up the time of the next.
func TestEveryTenantOfAStripRunHasItsOwnTime(t *testing.T) {
	previous := keyStripTenantTimeout
	keyStripTenantTimeout = 30 * time.Millisecond
	t.Cleanup(func() { keyStripTenantTimeout = previous })
	db := authDBForTest(t)
	if _, err := AllowlistGitHubUser(context.Background(), db, GitHubProfile{Login: "alice", ID: "123"}); err != nil {
		t.Fatal(err)
	}
	strips := &keyStripRuns{}
	members := &fakeTenantMembershipManager{sharedTenants: []string{"acme", "moyn-dev"}}
	members.onStrip = func(ctx context.Context, tenantName string) {
		if tenantName == "acme" {
			<-ctx.Done()
		}
	}
	handler := NewHandler(db, HandlerOptions{TenantMembers: members, keyStrips: strips})
	if response := allowlistRemoveForTest(t, handler, db, "alice"); response.Code != http.StatusSeeOther {
		t.Fatalf("removal = %d %q", response.Code, response.Body.String())
	}
	strips.wait()
	if !slices.Equal(members.strips(), []string{"acme", "moyn-dev"}) || members.stripCtx[1] != nil {
		t.Fatalf("stripped = %v; moyn-dev started with context error %v", members.strips(), members.stripCtx[1])
	}
}

// changingTenantStore is a tenant store whose projects a test replaces while
// a walk runs.
type changingTenantStore struct {
	mu       sync.Mutex
	projects []tenant.IncusProject
}

func (s *changingTenantStore) ListProjects(context.Context) ([]tenant.IncusProject, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.projects, nil
}

func (s *changingTenantStore) set(tenants ...authTestTenant) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.projects = v2TenantProjectsForAuthTest(tenants...)
}

func reconciledTenants(reconciler *gatedSSHKeyReconciler) []string {
	calls, _, _, _ := reconciler.snapshot()
	var tenants []string
	for _, call := range calls {
		tenants = append(tenants, call.tenant)
	}
	return tenants
}

// The key write of a login walks the user's Shared Tenants one after the
// other and took more than 100 s on a real install. Keys withdrawn while it
// is between two tenants reach no tenant after that, and the tenant written
// to meanwhile is stripped again, because the removal's strip may have
// passed it already.
func TestKeysWithdrawnBetweenTwoSharedTenantsStopTheLoginKeyWrite(t *testing.T) {
	personal := authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"}
	for name, withdraw := range map[string]func(t *testing.T, db *sql.DB, store *changingTenantStore){
		"an allowlist removal": func(t *testing.T, db *sql.DB, _ *changingTenantStore) {
			if _, err := RemoveAllowlistedUser(context.Background(), db, "admin"); err != nil {
				t.Error(err)
			}
		},
		"a member revoke": func(_ *testing.T, _ *sql.DB, store *changingTenantStore) {
			store.set(personal, authTestTenant{Tenant: "acme", CIDR: "10.248.2.0/24"}, authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24"})
		},
	} {
		t.Run(name, func(t *testing.T) {
			store := &changingTenantStore{}
			store.set(personal,
				authTestTenant{Tenant: "acme", CIDR: "10.248.2.0/24", Members: []string{"admin"}},
				authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{"admin"}},
			)
			members := &fakeTenantMembershipManager{}
			strips := &keyStripRuns{}
			reconciler := &gatedSSHKeyReconciler{}
			f := newLoginKeyFixture(t, HandlerOptions{
				Admin:          testAuthAdminConfig(),
				TenantAccess:   &fakeTenantAccessManager{},
				MachineSSHKeys: reconciler,
				TenantMembers:  members,
				Tenants:        store,
				keyStrips:      strips,
			})
			reconciler.errFor = func(tenantName string) error {
				if tenantName == "acme" {
					withdraw(t, f.db, store)
				}
				return nil
			}
			deviceCode := f.approvedDeviceCode(t)
			f.poll(t, context.Background(), nil, deviceCode, validAuthAuthorizedKeyForTest(t))
			f.awaitRun(t, deviceCode)
			strips.wait()
			if got := reconciledTenants(reconciler); !slices.Equal(got, []string{"admin", "acme"}) {
				t.Fatalf("the key was written to %v; want the Personal Tenant and acme, where the write ran when the keys were withdrawn", got)
			}
			if !slices.Equal(members.rendered, []string{"acme"}) {
				t.Fatalf("rendered = %v; want acme alone", members.rendered)
			}
			if got := members.strips(); !slices.Equal(got, []string{"acme"}) {
				t.Fatalf("stripped = %v; want acme, which was written to while the keys were withdrawn", got)
			}
		})
	}
}

// A login whose keys nobody withdrew writes every Shared Tenant and strips
// none.
func TestALoginKeyWriteOfAGrantedMemberStripsNothing(t *testing.T) {
	members := &fakeTenantMembershipManager{}
	strips := &keyStripRuns{}
	reconciler := &gatedSSHKeyReconciler{}
	f := newLoginKeyFixture(t, HandlerOptions{
		Admin:          testAuthAdminConfig(),
		TenantAccess:   &fakeTenantAccessManager{},
		MachineSSHKeys: reconciler,
		TenantMembers:  members,
		keyStrips:      strips,
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"},
			authTestTenant{Tenant: "acme", CIDR: "10.248.2.0/24", Members: []string{"admin"}},
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{"admin"}},
		)},
	})
	deviceCode := f.approvedDeviceCode(t)
	f.poll(t, context.Background(), nil, deviceCode, validAuthAuthorizedKeyForTest(t))
	f.awaitRun(t, deviceCode)
	strips.wait()
	if got := reconciledTenants(reconciler); !slices.Equal(got, []string{"admin", "acme", "moyn-dev"}) || len(members.strips()) != 0 {
		t.Fatalf("written = %v, stripped = %v", got, members.strips())
	}
}

// grantWithKeyFixture is the Shared Tenant moyn-dev and a user who has a key
// in the users table and no Personal Tenant, so there is no suspension to
// read for them.
func grantWithKeyFixture(t *testing.T, user string, allowlisted bool) (grant func() *httptest.ResponseRecorder, db *sql.DB, reconciler *gatedSSHKeyReconciler, members *fakeTenantMembershipManager, strips *keyStripRuns) {
	t.Helper()
	db = authDBForTest(t)
	if err := UpsertUser(context.Background(), db, User{UserKey: user, GitHubUsername: user, Allowlisted: allowlisted}); err != nil {
		t.Fatal(err)
	}
	if _, _, err := SetUserSSHKey(context.Background(), db, user, validAuthAuthorizedKeyForTest(t)); err != nil {
		t.Fatal(err)
	}
	reconciler, members, strips = &gatedSSHKeyReconciler{}, &fakeTenantMembershipManager{}, &keyStripRuns{}
	handler := NewHandler(db, HandlerOptions{
		Admin: testAuthAdminConfig(),
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{user}},
		)},
		TenantAccess:   &fakeTenantAccessManager{},
		TenantMembers:  members,
		MachineSSHKeys: reconciler,
		keyStrips:      strips,
	})
	cookie := adminSessionCookieForTest(t, db)
	grant = func() *httptest.ResponseRecorder {
		req := httptest.NewRequest(http.MethodPost, "/admin/access/grant", strings.NewReader("tenant=moyn-dev&user="+user))
		req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		req.AddCookie(cookie)
		res := httptest.NewRecorder()
		handler.ServeHTTP(res, req)
		if len(members.added) == 0 {
			t.Fatalf("fixture: the grant did not reach the membership: %d %s", res.Code, res.Body.String())
		}
		return res
	}
	return grant, db, reconciler, members, strips
}

// A user without a Personal Tenant is never read as suspended. A grant to
// one who is off the Login Allowlist must not write the key the users table
// still holds for them.
func TestAGrantWritesNoKeyOfAUserWhoIsOffTheLoginAllowlist(t *testing.T) {
	grant, _, reconciler, _, _ := grantWithKeyFixture(t, "bob", false)
	grant()
	if got := reconciledTenants(reconciler); len(got) != 0 {
		t.Fatalf("the grant wrote the key of a user who is off the Login Allowlist to %v", got)
	}

	grant, _, reconciler, members, strips := grantWithKeyFixture(t, "carol", true)
	grant()
	strips.wait()
	if got := reconciledTenants(reconciler); !slices.Equal(got, []string{"moyn-dev"}) || len(members.strips()) != 0 {
		t.Fatalf("the grant to an allowlisted user wrote to %v and stripped %v", got, members.strips())
	}
}

// An allowlist removal that lands while a grant writes the key has stripped
// before the write was done, so the grant strips again.
func TestAGrantOvertakenByAnAllowlistRemovalStripsAgain(t *testing.T) {
	grant, db, reconciler, members, strips := grantWithKeyFixture(t, "carol", true)
	reconciler.errFor = func(string) error {
		if _, err := RemoveAllowlistedUser(context.Background(), db, "carol"); err != nil {
			t.Error(err)
		}
		return nil
	}
	grant()
	strips.wait()
	if got := members.strips(); !slices.Equal(got, []string{"moyn-dev"}) {
		t.Fatalf("stripped = %v; want moyn-dev", got)
	}
}

// A resume that cannot read the allowlist row afterwards does not know
// whether a removal overtook it. It suspends again; the user's next login
// resumes them if they are on the list.
func TestAResumeThatCannotReadTheAllowlistRowSuspendsAgain(t *testing.T) {
	db := authDBForTest(t)
	strips := &keyStripRuns{}
	members := &fakeTenantMembershipManager{sharedTenants: []string{"acme", "moyn-dev"}}
	members.onResume = func(string) {
		if _, err := db.Exec(`ALTER TABLE users RENAME TO users_unreadable`); err != nil {
			t.Error(err)
		}
	}
	sink := &entrySink{}
	handler := svclog.New("auth-app", nil, sink).HTTP(NewHandler(db, HandlerOptions{
		GitHub:        fakeGitHubClient{verified: GitHubProfile{Login: "Alice", ID: "42"}},
		TenantMembers: members,
		keyStrips:     strips,
	}))
	request := httptest.NewRequest(http.MethodPost, "/admin/allowlist", strings.NewReader("github_username=Alice"))
	request.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	request.AddCookie(adminSessionCookieForTest(t, db))
	handler.ServeHTTP(httptest.NewRecorder(), request)
	strips.wait()
	if !slices.Equal(members.suspended, []string{"alice"}) || !slices.Equal(members.strips(), []string{"acme", "moyn-dev"}) {
		t.Fatalf("suspended = %v, stripped = %v; want alice suspended and both tenants stripped", members.suspended, members.strips())
	}
	var logged []string
	for _, entry := range sink.all() {
		logged = append(logged, entry.Detail)
	}
	if log := strings.Join(logged, "\n"); !strings.Contains(log, "alice has a Login Allowlist entry that could not be read") {
		t.Fatalf("the activity log does not say why alice was suspended again:\n%s", log)
	}
}
