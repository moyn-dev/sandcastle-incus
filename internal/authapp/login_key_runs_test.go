package authapp

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type loginEvents struct {
	mu     sync.Mutex
	events []string
}

func (l *loginEvents) add(event string) {
	if l == nil {
		return
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	l.events = append(l.events, event)
}

func (l *loginEvents) all() []string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return slices.Clone(l.events)
}

type eventResponseWriter struct {
	http.ResponseWriter
	events *loginEvents
}

func (w eventResponseWriter) Write(b []byte) (int, error) {
	w.events.add("response")
	return w.ResponseWriter.Write(b)
}

type eventTenantStore struct {
	tenant.MemoryStore
	events *loginEvents
}

func (s eventTenantStore) ListProjects(ctx context.Context) ([]tenant.IncusProject, error) {
	s.events.add("list tenants")
	return s.MemoryStore.ListProjects(ctx)
}

type eventMembershipManager struct {
	fakeTenantMembershipManager
	events *loginEvents
}

func (m *eventMembershipManager) RenderTenantProfilesV2(ctx context.Context, prefix string, tenantName string) error {
	m.events.add("render " + tenantName)
	return m.fakeTenantMembershipManager.RenderTenantProfilesV2(ctx, prefix, tenantName)
}

type keyReconcileCall struct {
	tenant, user, key string
}

// gatedSSHKeyReconciler reports every call on entered and, when release is
// set, holds the call until the test sends on release or closes it.
type gatedSSHKeyReconciler struct {
	events  *loginEvents
	entered chan string
	release chan struct{}
	errFor  func(tenantName string) error

	mu        sync.Mutex
	calls     []keyReconcileCall
	active    int
	maxActive int
	ctxErrs   []error
	deadlines []bool
}

func newGatedSSHKeyReconciler(t *testing.T, events *loginEvents) *gatedSSHKeyReconciler {
	r := &gatedSSHKeyReconciler{events: events, entered: make(chan string, 16), release: make(chan struct{})}
	t.Cleanup(func() { close(r.release) })
	return r
}

func (r *gatedSSHKeyReconciler) ReconcileUserSSHKey(ctx context.Context, summary tenant.Summary, userKey string, publicKey string) error {
	r.events.add("reconcile " + summary.Tenant)
	r.mu.Lock()
	r.calls = append(r.calls, keyReconcileCall{tenant: summary.Tenant, user: userKey, key: publicKey})
	r.active++
	r.maxActive = max(r.maxActive, r.active)
	r.mu.Unlock()
	if r.entered != nil {
		r.entered <- publicKey
	}
	if r.release != nil {
		<-r.release
	}
	_, hasDeadline := ctx.Deadline()
	r.mu.Lock()
	r.active--
	r.ctxErrs = append(r.ctxErrs, ctx.Err())
	r.deadlines = append(r.deadlines, hasDeadline)
	r.mu.Unlock()
	if r.errFor != nil {
		return r.errFor(summary.Tenant)
	}
	return nil
}

func (r *gatedSSHKeyReconciler) RevokeUserSSHKey(context.Context, tenant.Summary, string) error {
	return nil
}

func (r *gatedSSHKeyReconciler) snapshot() (calls []keyReconcileCall, maxActive int, ctxErrs []error, deadlines []bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	return slices.Clone(r.calls), r.maxActive, slices.Clone(r.ctxErrs), slices.Clone(r.deadlines)
}

type entrySink struct {
	mu      sync.Mutex
	entries []svclog.Entry
}

func (s *entrySink) Save(_ context.Context, e svclog.Entry) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.entries = append(s.entries, e)
}

func (s *entrySink) all() []svclog.Entry {
	s.mu.Lock()
	defer s.mu.Unlock()
	return slices.Clone(s.entries)
}

type loginKeyFixture struct {
	handler http.Handler
	runs    *loginKeyRuns
	db      *sql.DB
	cookie  *http.Cookie
}

// newLoginKeyFixture builds a handler whose key distribution runs the test
// can wait on. The session user is "admin".
func newLoginKeyFixture(t *testing.T, options HandlerOptions) loginKeyFixture {
	t.Helper()
	db := authDBForTest(t)
	runs := newLoginKeyRuns()
	options.AuthHostname = "auth.example.com"
	options.loginKeys = runs
	if options.Tenants == nil {
		options.Tenants = tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"})}
	}
	return loginKeyFixture{handler: NewHandler(db, options), runs: runs, db: db, cookie: adminSessionCookieForTest(t, db)}
}

func (f loginKeyFixture) approvedDeviceCode(t *testing.T) string {
	t.Helper()
	login, err := CreateDeviceLogin(context.Background(), f.db, "auth.example.com", time.Now())
	if err != nil {
		t.Fatal(err)
	}
	approve := httptest.NewRequest(http.MethodPost, "/device", strings.NewReader("user_code="+login.UserCode+"&action=approve"))
	approve.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	approve.AddCookie(f.cookie)
	f.handler.ServeHTTP(httptest.NewRecorder(), approve)
	return login.DeviceCode
}

func (f loginKeyFixture) pollResponse(ctx context.Context, events *loginEvents, deviceCode string, publicKey string) *httptest.ResponseRecorder {
	body, _ := json.Marshal(map[string]string{"device_code": deviceCode, "ssh_public_key": publicKey})
	request := httptest.NewRequest(http.MethodPost, "/api/device/poll", strings.NewReader(string(body))).WithContext(ctx)
	recorder := httptest.NewRecorder()
	f.handler.ServeHTTP(eventResponseWriter{ResponseWriter: recorder, events: events}, request)
	return recorder
}

func (f loginKeyFixture) poll(t *testing.T, ctx context.Context, events *loginEvents, deviceCode string, publicKey string) devicePollPayloadForTest {
	t.Helper()
	return decodePollForTest(t, f.pollResponse(ctx, events, deviceCode, publicKey))
}

func decodePollForTest(t *testing.T, recorder *httptest.ResponseRecorder) devicePollPayloadForTest {
	t.Helper()
	if recorder.Code != http.StatusOK {
		t.Fatalf("poll = %d %q", recorder.Code, recorder.Body.String())
	}
	var payload devicePollPayloadForTest
	if err := json.Unmarshal(recorder.Body.Bytes(), &payload); err != nil {
		t.Fatal(err)
	}
	return payload
}

func (f loginKeyFixture) runOf(deviceCode string) *loginKeyRun {
	f.runs.mu.Lock()
	defer f.runs.mu.Unlock()
	return f.runs.byCode[deviceCode]
}

func (f loginKeyFixture) awaitRun(t *testing.T, deviceCode string) {
	t.Helper()
	run := f.runOf(deviceCode)
	if run == nil {
		t.Fatalf("no key distribution run was started for device code %s", deviceCode)
	}
	receiveForTest(t, run.done, "the key distribution run to finish")
}

func (f loginKeyFixture) waitingKey(userKey string) string {
	f.runs.mu.Lock()
	defer f.runs.mu.Unlock()
	if queue := f.runs.byUser[userKey]; queue != nil && queue.next != nil {
		return queue.next.publicKey
	}
	return ""
}

func receiveForTest[T any](t *testing.T, ch <-chan T, what string) T {
	t.Helper()
	select {
	case value := <-ch:
		return value
	case <-time.After(10 * time.Second):
		t.Fatalf("timed out waiting for %s", what)
		panic("unreachable")
	}
}

func TestDevicePollReturnsCLITokenWhileKeyDistributionBlocks(t *testing.T) {
	events := &loginEvents{}
	reconciler := newGatedSSHKeyReconciler(t, events)
	f := newLoginKeyFixture(t, HandlerOptions{MachineSSHKeys: reconciler})
	deviceCode := f.approvedDeviceCode(t)
	key := validAuthAuthorizedKeyForTest(t)

	polled := make(chan *httptest.ResponseRecorder, 1)
	go func() { polled <- f.pollResponse(context.Background(), events, deviceCode, key) }()

	receiveForTest(t, reconciler.entered, "the reconciler to be called")
	if got := events.all(); len(got) == 0 || got[0] != "response" {
		t.Fatalf("the reconciler ran before the response was written: events = %v", got)
	}
	approved := decodePollForTest(t, receiveForTest(t, polled, "the poll to return"))
	if approved.Status != DeviceStatusApproved || approved.CLIAuthToken == "" {
		t.Fatalf("approved = %#v", approved)
	}
	if _, err := UserForCLIToken(context.Background(), f.db, approved.CLIAuthToken, time.Now()); err != nil {
		t.Fatalf("the CLI token returned while the reconciler blocks is not valid: %v", err)
	}

	reconciler.release <- struct{}{}
	f.awaitRun(t, deviceCode)
}

func TestDevicePollWritesResponseBeforeAnyKeyDistribution(t *testing.T) {
	events := &loginEvents{}
	reconciler := &gatedSSHKeyReconciler{events: events}
	members := &eventMembershipManager{events: events}
	f := newLoginKeyFixture(t, HandlerOptions{
		MachineSSHKeys: reconciler,
		TenantMembers:  members,
		Tenants: eventTenantStore{events: events, MemoryStore: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"},
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{"admin"}},
		)}},
	})
	deviceCode := f.approvedDeviceCode(t)
	events.mu.Lock()
	events.events = nil
	events.mu.Unlock()

	f.poll(t, context.Background(), events, deviceCode, validAuthAuthorizedKeyForTest(t))
	if got := events.all(); len(got) == 0 || got[0] != "response" {
		t.Fatalf("key distribution started before the response was written: events = %v", got)
	}
	f.awaitRun(t, deviceCode)
	got := events.all()
	for _, want := range []string{"list tenants", "reconcile admin", "render moyn-dev", "reconcile moyn-dev"} {
		if !slices.Contains(got[1:], want) {
			t.Fatalf("events after the response = %v, want %q among them", got[1:], want)
		}
	}
}

func TestDevicePollRunsKeyDistributionOncePerDeviceCode(t *testing.T) {
	reconciler := &gatedSSHKeyReconciler{}
	f := newLoginKeyFixture(t, HandlerOptions{MachineSSHKeys: reconciler})
	deviceCode := f.approvedDeviceCode(t)
	key := validAuthAuthorizedKeyForTest(t)

	f.poll(t, context.Background(), nil, deviceCode, key)
	f.awaitRun(t, deviceCode)
	first := f.runOf(deviceCode)
	f.poll(t, context.Background(), nil, deviceCode, key)
	f.poll(t, context.Background(), nil, deviceCode, key)

	if f.runOf(deviceCode) != first {
		t.Fatal("a repeat poll started key distribution again for the same device code")
	}
	if calls, _, _, _ := reconciler.snapshot(); len(calls) != 1 {
		t.Fatalf("calls = %v, want one", calls)
	}
}

func TestDeviceLoginsOfOneUserDistributeKeysOneAfterTheOther(t *testing.T) {
	reconciler := newGatedSSHKeyReconciler(t, nil)
	f := newLoginKeyFixture(t, HandlerOptions{MachineSSHKeys: reconciler})
	firstCode, secondCode := f.approvedDeviceCode(t), f.approvedDeviceCode(t)
	firstKey, secondKey := validAuthAuthorizedKeyForTest(t), validAuthAuthorizedKeyForTest(t)

	f.poll(t, context.Background(), nil, firstCode, firstKey)
	if got := receiveForTest(t, reconciler.entered, "the first run"); got != firstKey {
		t.Fatalf("first run distributes %q, want the first key", got)
	}
	second := f.poll(t, context.Background(), nil, secondCode, secondKey)
	if second.Status != DeviceStatusApproved || second.CLIAuthToken == "" {
		t.Fatalf("second login = %#v", second)
	}
	if got := f.waitingKey("admin"); got != secondKey {
		t.Fatalf("key waiting behind the first run = %q, want the second key", got)
	}

	reconciler.release <- struct{}{}
	if got := receiveForTest(t, reconciler.entered, "the second run"); got != secondKey {
		t.Fatalf("second run distributes %q, want the second key", got)
	}
	reconciler.release <- struct{}{}
	f.awaitRun(t, firstCode)
	f.awaitRun(t, secondCode)

	calls, maxActive, _, _ := reconciler.snapshot()
	if maxActive != 1 {
		t.Fatalf("runs of one user overlapped: max concurrent reconciler calls = %d", maxActive)
	}
	want := []keyReconcileCall{{tenant: "admin", user: "admin", key: firstKey}, {tenant: "admin", user: "admin", key: secondKey}}
	if !slices.Equal(calls, want) {
		t.Fatalf("calls = %v, want %v", calls, want)
	}
}

func TestDevicePollKeyDistributionOutlivesTheRequest(t *testing.T) {
	reconciler := newGatedSSHKeyReconciler(t, nil)
	f := newLoginKeyFixture(t, HandlerOptions{MachineSSHKeys: reconciler})
	deviceCode := f.approvedDeviceCode(t)

	ctx, cancel := context.WithCancel(context.Background())
	f.poll(t, ctx, nil, deviceCode, validAuthAuthorizedKeyForTest(t))
	cancel()

	receiveForTest(t, reconciler.entered, "the reconciler to be called")
	reconciler.release <- struct{}{}
	f.awaitRun(t, deviceCode)
	_, _, ctxErrs, deadlines := reconciler.snapshot()
	if len(ctxErrs) != 1 || ctxErrs[0] != nil {
		t.Fatalf("the run's context after the request was cancelled: %v, want it alive", ctxErrs)
	}
	if !deadlines[0] {
		t.Fatal("the run's context has no deadline")
	}
}

func TestDevicePollSharedTenantKeyDistributionAtLogin(t *testing.T) {
	reconciler := &gatedSSHKeyReconciler{}
	members := &fakeTenantMembershipManager{}
	f := newLoginKeyFixture(t, HandlerOptions{
		MachineSSHKeys: reconciler,
		TenantMembers:  members,
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"},
			authTestTenant{Tenant: "other", CIDR: "10.248.2.0/24"},
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{"admin", "other"}},
			authTestTenant{Tenant: "elsewhere", CIDR: "10.248.4.0/24", Members: []string{"other"}},
		)},
	})
	deviceCode := f.approvedDeviceCode(t)
	key := validAuthAuthorizedKeyForTest(t)

	f.poll(t, context.Background(), nil, deviceCode, key)
	f.awaitRun(t, deviceCode)

	if !slices.Equal(members.rendered, []string{"moyn-dev"}) {
		t.Fatalf("re-rendered tenants = %v, want only the Shared Tenant the user is a member of", members.rendered)
	}
	calls, _, _, _ := reconciler.snapshot()
	want := []keyReconcileCall{{tenant: "admin", user: "admin", key: key}, {tenant: "moyn-dev", user: "admin", key: key}}
	if !slices.Equal(calls, want) {
		t.Fatalf("calls = %v, want %v", calls, want)
	}
}

func TestDevicePollSharedTenantKeyFailureIsLoggedAndWarned(t *testing.T) {
	reconciler := &gatedSSHKeyReconciler{errFor: func(tenantName string) error {
		if tenantName == "moyn-dev" {
			return errors.New("machine web1: script exited 1")
		}
		return nil
	}}
	f := newLoginKeyFixture(t, HandlerOptions{
		MachineSSHKeys: reconciler,
		Tenants: tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(
			authTestTenant{Tenant: "admin", CIDR: "10.248.1.0/24"},
			authTestTenant{Tenant: "moyn-dev", CIDR: "10.248.3.0/24", Members: []string{"admin"}},
		)},
	})
	sink := &entrySink{}
	f.handler = svclog.New("auth-app", nil, sink).HTTP(f.handler)
	deviceCode := f.approvedDeviceCode(t)
	key := validAuthAuthorizedKeyForTest(t)

	first := f.poll(t, context.Background(), nil, deviceCode, key)
	if first.Status != DeviceStatusApproved || first.Warning != "" {
		t.Fatalf("first poll = %#v, want approved with no warning yet", first)
	}
	f.awaitRun(t, deviceCode)

	assertKeyDistributionFailureLogged(t, sink.all(), "admin", "shared tenant moyn-dev", "script exited 1")
	later := f.poll(t, context.Background(), nil, deviceCode, key)
	if !strings.Contains(later.Warning, "SSH key was saved but not written to every existing machine") || !strings.Contains(later.Warning, "shared tenant moyn-dev") {
		t.Fatalf("warning of a later poll = %q", later.Warning)
	}
}

func assertKeyDistributionFailureLogged(t *testing.T, entries []svclog.Entry, userKey string, details ...string) {
	t.Helper()
	for _, entry := range entries {
		if entry.Level != "ERROR" || entry.UserKey != userKey {
			continue
		}
		if !slices.ContainsFunc(details, func(detail string) bool { return !strings.Contains(entry.Detail, detail) }) {
			return
		}
	}
	t.Fatalf("no ERROR log entry for %s with %q in: %#v", userKey, details, entries)
}

func TestLoginKeyRunsNewerLoginReplacesTheWaitingKey(t *testing.T) {
	runs := newLoginKeyRuns()
	release := make(chan struct{})
	var distributed []string
	distribute := func(key string) func() string {
		return func() string {
			distributed = append(distributed, key)
			<-release
			return "could not write " + key
		}
	}

	runs.start("code-1", "admin", "key-1", distribute("key-1"))
	runs.start("code-1-again", "admin", "key-1", distribute("key-1"))
	runs.start("code-2", "admin", "key-2", distribute("key-2"))
	runs.start("code-3", "admin", "key-3", distribute("key-3"))
	close(release)
	for _, code := range []string{"code-1", "code-1-again", "code-2", "code-3"} {
		runs.mu.Lock()
		done := runs.byCode[code].done
		runs.mu.Unlock()
		receiveForTest(t, done, "the run of "+code)
	}

	if !slices.Equal(distributed, []string{"key-1", "key-3"}) {
		t.Fatalf("distributed = %v, want the key in flight and then only the newest", distributed)
	}
	want := map[string]string{"code-1": "could not write key-1", "code-1-again": "could not write key-1", "code-2": "could not write key-3", "code-3": "could not write key-3"}
	for code, warning := range want {
		if got := runs.warning(code); got != warning {
			t.Fatalf("warning(%s) = %q, want %q", code, got, warning)
		}
	}
	runs.mu.Lock()
	defer runs.mu.Unlock()
	if len(runs.byUser) != 0 {
		t.Fatalf("a user with no run left is still held: %v", runs.byUser)
	}
}

func TestLoginKeyRunsForgetFinishedRuns(t *testing.T) {
	now := time.Date(2026, 12, 11, 12, 0, 0, 0, time.UTC)
	previous := timeNow
	timeNow = func() time.Time { return now }
	t.Cleanup(func() { timeNow = previous })
	runs := newLoginKeyRuns()
	await := func(code string) {
		runs.mu.Lock()
		done := runs.byCode[code].done
		runs.mu.Unlock()
		receiveForTest(t, done, "the run of "+code)
	}

	runs.start("old", "admin", "key", func() string { return "failed" })
	await("old")
	now = now.Add(loginKeyResultTTL)
	runs.start("recent", "admin", "key", func() string { return "" })
	await("recent")
	if got := runs.warning("old"); got != "failed" {
		t.Fatalf("a result inside its lifetime was forgotten: warning = %q", got)
	}

	now = now.Add(time.Second)
	runs.start("new", "admin", "key", func() string { return "" })
	await("new")
	runs.mu.Lock()
	defer runs.mu.Unlock()
	if _, held := runs.byCode["old"]; held {
		t.Fatal("a result past its lifetime is still held")
	}
	if _, held := runs.byCode["recent"]; !held {
		t.Fatal("a result inside its lifetime was forgotten")
	}
}
