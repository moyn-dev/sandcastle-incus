package authapp

import (
	"context"
	"database/sql"
	"fmt"
	"net/http"
	"net/http/httptest"
	"sort"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

func TestProfileUnixUser(t *testing.T) {
	tests := []struct {
		name          string
		localUnixUser string
		defaultUser   string
		want          string
	}{
		{"client user wins", "thies", "ops", "thies"},
		{"falls back to deployment default", "", "ops", "ops"},
		{"falls back to dev", "", "", "dev"},
		{"root is refused", "root", "", "dev"},
		{"root falls through to default", "root", "ops", "ops"},
		{"invalid name falls through", "Bad Name!", "ops", "ops"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			p := Provisioner{DefaultUnixUser: tt.defaultUser}
			got := p.profileUnixUser(User{LocalUnixUser: tt.localUnixUser})
			if got != tt.want {
				t.Fatalf("profileUnixUser = %q, want %q", got, tt.want)
			}
		})
	}
}

// A login mints (or extends) the device's certificate; it must cover every
// Shared Tenant the user is already a member of, not only the Personal
// Tenant — otherwise a device enrolled after the grant cannot reach the
// shared projects through Incus.
func TestMemberTenantProjectsCoverSharedTenants(t *testing.T) {
	project := func(name, kind, tenantName string, extra map[string]string) tenant.IncusProject {
		cfg := map[string]string{meta.KeyKind: kind, meta.KeyTenant: tenantName, meta.KeyVersion: "2", meta.KeyV2Prefix: "sh"}
		for k, v := range extra {
			cfg[k] = v
		}
		return tenant.IncusProject{Name: name, Config: cfg}
	}
	store := tenant.MemoryStore{Projects: []tenant.IncusProject{
		project("sh-thieso2", meta.KindInfra, "thieso2", nil),
		project("sh-thieso2-default", meta.KindV2Project, "thieso2", nil),
		project("sh-moyn-dev", meta.KindInfra, "moyn-dev", map[string]string{meta.KeyV2Members: "skorfmann,thieso2"}),
		project("sh-moyn-dev-default", meta.KindV2Project, "moyn-dev", nil),
		project("sh-moyn-dev-api", meta.KindV2Project, "moyn-dev", nil),
		project("sh-other", meta.KindInfra, "other", map[string]string{meta.KeyV2Members: "skorfmann"}),
		project("sh-other-default", meta.KindV2Project, "other", nil),
	}}
	p := Provisioner{Tenants: store, Admin: config.Admin{IncusProjectPrefix: "sh"}}
	got := p.memberTenantProjects(context.Background(), "Thieso2")
	sort.Strings(got)
	want := []string{"sh-moyn-dev", "sh-moyn-dev-api", "sh-moyn-dev-default"}
	if strings.Join(got, ",") != strings.Join(want, ",") {
		t.Fatalf("member projects = %v, want %v", got, want)
	}
	if got := p.memberTenantProjects(context.Background(), "nobody"); len(got) != 0 {
		t.Fatalf("non-member got %v", got)
	}
}

type recordingTrust struct{}

func (recordingTrust) CreateToken(_ context.Context, plan usertrust.UserPlan) (usertrust.TokenResult, error) {
	return usertrust.TokenResult{Token: "tok", RemoteName: plan.RemoteName, Projects: plan.Projects}, nil
}

// A re-login must not rewrite an existing tenant's login user from whatever
// $USER the client host happens to have (bracki on obelix flipped jan →
// sebastian that way); only a tenant's first login takes the client's user.
// Nor may it drop the owner's key: the login's key is added in front.
func TestEnsurePersonalTenantLoginUser(t *testing.T) {
	const janKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOjhuzppHPlAkHZVTQuvc12y08BCuwm2UMb/o3EE3vdO"
	const loginKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAPEmboq7m0gFscNPyrkWsnrxiGDSrOpLWzCyEokBrSZ"
	for _, tt := range []struct {
		name     string
		existing []authTestTenant
		want     string
		wantKeys string
	}{
		{name: "re-login keeps stored user and key", existing: []authTestTenant{{Tenant: "bracki", UnixUser: "jan", SSHKey: janKey, CIDR: "10.248.4.0/24"}}, want: "jan", wantKeys: loginKey + "\n" + janKey},
		{name: "first login takes client user", want: "sebastian", wantKeys: loginKey},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var planned tenant.CreatePlanV2
			p := Provisioner{
				Admin:   config.AdminDefaults(),
				Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(tt.existing...)},
				Trust:   recordingTrust{},
				V2Create: func(_ context.Context, plan tenant.CreatePlanV2, _ string) (V2CreateResult, error) {
					planned = plan
					return V2CreateResult{}, nil
				},
			}
			user := User{UserKey: "bracki", LocalUnixUser: "sebastian", SSHPublicKey: loginKey}
			if _, err := p.EnsurePersonalTenant(context.Background(), user, ProvisionOptions{}); err != nil {
				t.Fatalf("EnsurePersonalTenant: %v", err)
			}
			if planned.DefaultProfileUser != tt.want {
				t.Fatalf("DefaultProfileUser = %q, want %q", planned.DefaultProfileUser, tt.want)
			}
			if planned.SSHPublicKey != tt.wantKeys {
				t.Fatalf("SSHPublicKey = %q, want %q", planned.SSHPublicKey, tt.wantKeys)
			}
		})
	}
}

// fakeTokenTrust stands in for Incus enrollment tokens: each CreateToken is a
// new pending operation, EnsureToken reuses a pending one, DeleteToken (or a
// redemption) ends it.
type fakeTokenTrust struct {
	mu      sync.Mutex
	next    int
	pending map[string]string // operation -> token
	deleted []string
}

func (f *fakeTokenTrust) CreateToken(_ context.Context, plan usertrust.UserPlan) (usertrust.TokenResult, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.next++
	if f.pending == nil {
		f.pending = map[string]string{}
	}
	op := fmt.Sprintf("op-%d", f.next)
	f.pending[op] = "token-" + op
	return usertrust.TokenResult{Token: f.pending[op], Operation: op, RemoteName: plan.RemoteName, Projects: plan.Projects}, nil
}

func (f *fakeTokenTrust) EnsureToken(ctx context.Context, plan usertrust.UserPlan, previous string) (usertrust.TokenResult, error) {
	f.mu.Lock()
	token, ok := f.pending[previous]
	f.mu.Unlock()
	if ok {
		return usertrust.TokenResult{Token: token, Operation: previous, RemoteName: plan.RemoteName, Projects: plan.Projects}, nil
	}
	return f.CreateToken(ctx, plan)
}

func (f *fakeTokenTrust) DeleteToken(_ context.Context, op string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.deleted = append(f.deleted, op)
	delete(f.pending, op)
	return nil
}

func (f *fakeTokenTrust) redeem(token string) bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	for op, pending := range f.pending {
		if pending == token {
			delete(f.pending, op)
			return true
		}
	}
	return false
}

func (f *fakeTokenTrust) pendingCount() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return len(f.pending)
}

// tokenLoginFixture is an Auth App whose real Provisioner provisions a
// tenant whose sidecar never joins the tailnet, so the CLI keeps polling
// with awaiting_tailnet (#133).
func tokenLoginFixture(t *testing.T) (*sql.DB, http.Handler, *fakeTokenTrust, func() string) {
	t.Helper()
	db := authDBForTest(t)
	cookie := adminSessionCookieForTest(t, db)
	trust := &fakeTokenTrust{}
	handler := NewHandler(db, HandlerOptions{
		AuthHostname: "auth.example.com",
		Tenants:      tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"})},
		Provisioner: Provisioner{
			Admin:   config.AdminDefaults(),
			Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"})},
			Trust:   trust,
			V2Create: func(context.Context, tenant.CreatePlanV2, string) (V2CreateResult, error) {
				return V2CreateResult{TailscaleLoginURL: "https://login.tailscale.com/a/x"}, nil
			},
		},
	})
	approved := func() string {
		login, err := CreateDeviceLogin(context.Background(), db, "auth.example.com", time.Now())
		if err != nil {
			t.Fatal(err)
		}
		approve := httptest.NewRequest(http.MethodPost, "/device", strings.NewReader("user_code="+login.UserCode+"&action=approve"))
		approve.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		approve.AddCookie(cookie)
		handler.ServeHTTP(httptest.NewRecorder(), approve)
		return login.DeviceCode
	}
	return db, handler, trust, approved
}

func pollAwaitingTailnet(t *testing.T, handler http.Handler, deviceCode string, awaiting bool) devicePollPayloadForTest {
	t.Helper()
	return pollDeviceBodyForTest(t, handler, fmt.Sprintf(`{"device_code":%q,"awaiting_tailnet":%t}`, deviceCode, awaiting))
}

// #133: a client waiting for its sidecar to join the tailnet polls with
// awaiting_tailnet, and each poll provisions again. They all share one
// pending token, and every response still carries it.
func TestAwaitingTailnetPollsLeaveOnePendingToken(t *testing.T) {
	_, handler, trust, approved := tokenLoginFixture(t)
	deviceCode := approved()
	first := pollAwaitingTailnet(t, handler, deviceCode, false)
	if first.Status != DeviceStatusApproved || first.Token == "" {
		t.Fatalf("first poll = %#v", first)
	}
	for i := 0; i < 20; i++ {
		poll := pollAwaitingTailnet(t, handler, deviceCode, true)
		if poll.Token != first.Token {
			t.Fatalf("poll %d token = %q, want the login's pending %q", i, poll.Token, first.Token)
		}
	}
	if got := trust.pendingCount(); got != 1 {
		t.Fatalf("pending tokens = %d, want 1", got)
	}
}

// #133: a token the login never used is removed once the login has ended;
// a token of a login still polled is kept.
func TestUnusedDeviceTokenIsRemovedAfterTheLoginEnds(t *testing.T) {
	db, handler, trust, approved := tokenLoginFixture(t)
	deviceCode := approved()
	if poll := pollAwaitingTailnet(t, handler, deviceCode, false); poll.Token == "" {
		t.Fatalf("poll = %#v", poll)
	}
	ctx := context.Background()
	// Past the expiry, but polled within the grace: kept.
	now := time.Now().Add(deviceLoginTTL + time.Minute)
	if _, err := db.Exec("UPDATE device_logins SET last_poll_at = ? WHERE device_code = ?", now.Add(-time.Minute).UTC().Format(time.RFC3339), deviceCode); err != nil {
		t.Fatal(err)
	}
	if cleared, err := ReapDeviceLoginTokens(ctx, db, trust, now); err != nil || cleared != 0 || trust.pendingCount() != 1 {
		t.Fatalf("cleared = %d, err = %v, pending = %d: a login still polled lost its token", cleared, err, trust.pendingCount())
	}
	// No poll for the grace: removed, and the record cleared.
	now = now.Add(deviceTokenReapGrace)
	if cleared, err := ReapDeviceLoginTokens(ctx, db, trust, now); err != nil || cleared != 1 || trust.pendingCount() != 0 {
		t.Fatalf("cleared = %d, err = %v, pending = %d", cleared, err, trust.pendingCount())
	}
	if op, _ := deviceTokenOperation(ctx, db, deviceCode); op != "" {
		t.Fatalf("token_operation = %q after the reap", op)
	}
}

// #133: two logins of one tenant at the same time each keep their own
// token; neither replaces nor removes the other's, and both can enroll.
func TestParallelLoginsOfOneTenantBothEnroll(t *testing.T) {
	db, handler, trust, approved := tokenLoginFixture(t)
	first, second := approved(), approved()
	var wg sync.WaitGroup
	tokens := make([]string, 2)
	for i, code := range []string{first, second} {
		wg.Add(1)
		go func(i int, code string) {
			defer wg.Done()
			tokens[i] = pollAwaitingTailnet(t, handler, code, false).Token
		}(i, code)
	}
	wg.Wait()
	for i := 0; i < 5; i++ {
		if poll := pollAwaitingTailnet(t, handler, first, true); poll.Token != tokens[0] {
			t.Fatalf("first login token changed: %q != %q", poll.Token, tokens[0])
		}
		if poll := pollAwaitingTailnet(t, handler, second, true); poll.Token != tokens[1] {
			t.Fatalf("second login token changed: %q != %q", poll.Token, tokens[1])
		}
	}
	if tokens[0] == "" || tokens[0] == tokens[1] || trust.pendingCount() != 2 {
		t.Fatalf("tokens = %v, pending = %d", tokens, trust.pendingCount())
	}
	// The first login ends unused; the second is still polled.
	now := time.Now().Add(deviceLoginTTL + deviceTokenReapGrace + time.Minute)
	if _, err := db.Exec("UPDATE device_logins SET last_poll_at = ? WHERE device_code = ?", now.UTC().Format(time.RFC3339), second); err != nil {
		t.Fatal(err)
	}
	if cleared, err := ReapDeviceLoginTokens(context.Background(), db, trust, now); err != nil || cleared != 1 {
		t.Fatalf("cleared = %d, err = %v", cleared, err)
	}
	if !trust.redeem(tokens[1]) {
		t.Fatal("the second login's token is no longer redeemable")
	}
}

// #227: a repeated login keeps the storage pool the tenant records, even when
// the Auth App's own environment names another.
func TestRepeatedLoginKeepsTheRecordedStoragePool(t *testing.T) {
	var planned tenant.CreatePlanV2
	admin := config.AdminDefaults() // StoragePool "default"
	p := Provisioner{
		Admin:   admin,
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(authTestTenant{Tenant: "thies", CIDR: "10.248.4.0/24", Pool: "local"})},
		Trust:   recordingTrust{},
		V2Create: func(_ context.Context, plan tenant.CreatePlanV2, _ string) (V2CreateResult, error) {
			planned = plan
			return V2CreateResult{}, nil
		},
	}
	if _, err := p.EnsurePersonalTenant(context.Background(), User{UserKey: "thies"}, ProvisionOptions{}); err != nil {
		t.Fatal(err)
	}
	if planned.StoragePool != "local" {
		t.Fatalf("StoragePool = %q, want the recorded local", planned.StoragePool)
	}
}
