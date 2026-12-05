package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

func TestLaunchTargetIsRecognisedOnlyWhereNoMachineCanBeMeant(t *testing.T) {
	for arg, want := range map[string]bool{
		"web":                       false,
		"web-2":                     false,
		"default:web":               false,
		"moyn:default:web":          false,
		"alice@moyn:default:web":    false,
		"web-*":                     false,
		"/sc2/moyn-dev/boxes/web":   false,
		"./web":                     false,
		"../default/web":            false,
		"~":                         false,
		"~/web":                     false,
		"-":                         false,
		"":                          false,
		"+12":                       false,
		"12":                        true,
		"https://github.com/o/r":    true,
		"github.com/o/r/issues/12":  true,
		"moyn-dev/kitchen":          true,
		"moyn-dev/kitchen#12":       true,
		"kitchen#12":                true,
		"[o/r#1](https://x/o/r/1)":  true,
		"http://github.com/o/r/1/x": true,
	} {
		if got := isLaunchTarget(arg); got != want {
			t.Errorf("isLaunchTarget(%q) = %v, want %v", arg, got, want)
		}
	}
}

func TestGitHubRepositoryOfEveryRemoteForm(t *testing.T) {
	for remote, want := range map[string]string{
		"https://github.com/moyn-dev/kitchen.git":      "moyn-dev/kitchen",
		"https://github.com/moyn-dev/kitchen":          "moyn-dev/kitchen",
		"https://github.com/moyn-dev/kitchen/":         "moyn-dev/kitchen",
		"ssh://git@github.com:22/moyn-dev/kitchen.git": "moyn-dev/kitchen",
		"git@github.com:moyn-dev/sandcastle.incus.git": "moyn-dev/sandcastle.incus",
		"git@github.com:moyn-dev":                      "",
		"/srv/git/kitchen.git":                         "",
		"https://github.com/a/b/c":                     "",
	} {
		got, ok := githubRepositoryOf(remote)
		if got != want || ok != (want != "") {
			t.Errorf("githubRepositoryOf(%q) = %q, %v, want %q", remote, got, ok, want)
		}
	}
}

// fakeKitchenTenants is the Auth App's GET /api/tenants with its Kitchen field.
type fakeKitchenTenants struct {
	kitchen *authapp.KitchenAddress
	calls   int
}

func (f *fakeKitchenTenants) ListTenants(context.Context) ([]authapp.TenantAccessSummary, error) {
	return nil, nil
}

func (f *fakeKitchenTenants) TenantAccess(context.Context) (authapp.TenantAccessListResult, error) {
	f.calls++
	return authapp.TenantAccessListResult{Kitchen: f.kitchen}, nil
}

// fakeKitchen answers the Kitchen's CLI API as kitchen/AGENTS.md describes it:
// one sign-in at a time, approved by the test, a grant per approval that one
// launch consumes, and a launch whose job ends after one poll.
type fakeKitchen struct {
	mu        sync.Mutex
	server    *httptest.Server
	approve   bool
	signIns   []string // the bearer each sign-in started with
	tokens    map[string]bool
	grants    map[string]bool
	boxes     map[string]bool
	launches  []string
	revoked   []string
	jobPolls  int
	failJob   bool
	boxPath   string
	throttle  int // poll answers 429 this many times first
	minted    int
	pending   map[string]string // secret -> renewal token ("" for a new one)
	approved  map[string]bool
	jobAfters []string
	// revokeOnSignIn revokes this token when a sign-in starts with it, so the
	// Kitchen treats the sign-in as a new one.
	revokeOnSignIn string
	// faults are answered first, in order, per route ("launch", "job",
	// "sign-in-poll"): a status, or 0 to drop the connection without an answer.
	faults   map[string][]int
	requests map[string]int
}

// faultRoute names the routes a test can make fail.
func faultRoute(r *http.Request) string {
	switch {
	case r.Method == http.MethodPost && r.URL.Path == "/api/cli/launches":
		return "launch"
	case r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/api/cli/jobs/"):
		return "job"
	case r.Method == http.MethodPost && r.URL.Path == "/api/cli/sign-ins/poll":
		return "sign-in-poll"
	}
	return ""
}

func newFakeKitchen(t *testing.T) *fakeKitchen {
	k := &fakeKitchen{boxPath: "/sc2/moyn-dev/boxes/alice-kitchen-12", approve: true, tokens: map[string]bool{}, grants: map[string]bool{}, boxes: map[string]bool{}, pending: map[string]string{}, approved: map[string]bool{}, faults: map[string][]int{}, requests: map[string]int{}}
	k.server = httptest.NewServer(http.HandlerFunc(k.serve))
	t.Cleanup(k.server.Close)
	return k
}

func (k *fakeKitchen) bearer(r *http.Request) string {
	return strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer ")
}

func (k *fakeKitchen) serve(w http.ResponseWriter, r *http.Request) {
	k.mu.Lock()
	defer k.mu.Unlock()
	answer := func(status int, body any) {
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(body)
	}
	route := faultRoute(r)
	k.requests[route]++
	if pending := k.faults[route]; len(pending) > 0 {
		k.faults[route] = pending[1:]
		if pending[0] == 0 {
			if conn, _, err := w.(http.Hijacker).Hijack(); err == nil {
				_ = conn.Close()
			}
			return
		}
		// What the framework answers when a handler fails or times out.
		answer(pending[0], map[string]string{"message": http.StatusText(pending[0])})
		return
	}
	var body map[string]string
	_ = json.NewDecoder(r.Body).Decode(&body)
	bearer := k.bearer(r)
	switch {
	case r.Method == http.MethodPost && r.URL.Path == "/api/cli/sign-ins":
		renew := ""
		if bearer != "" && bearer == k.revokeOnSignIn {
			delete(k.tokens, bearer)
		}
		if k.tokens[bearer] {
			renew = bearer
		}
		k.signIns = append(k.signIns, renew)
		secret := fmt.Sprintf("secret-%d", len(k.signIns))
		k.pending[secret] = renew
		answer(201, map[string]any{"user_code": "ABCD-EFGH", "secret": secret, "url": k.server.URL + "/cli", "interval": 0, "expires_in": 600})
	case r.Method == http.MethodPost && r.URL.Path == "/api/cli/sign-ins/poll":
		if k.throttle > 0 {
			k.throttle--
			answer(429, map[string]string{"message": "Too Many Attempts."})
			return
		}
		renew, ok := k.pending[body["secret"]]
		if !ok {
			answer(404, map[string]string{"error": "unknown"})
			return
		}
		if !k.approve {
			answer(410, map[string]string{"error": "expired"})
			return
		}
		if !k.approved[body["secret"]] {
			k.approved[body["secret"]] = true
			answer(200, map[string]string{"state": "pending"})
			return
		}
		delete(k.pending, body["secret"])
		if renew != "" {
			k.grants[renew] = true
			answer(200, map[string]string{"state": "approved", "login": "alice"})
			return
		}
		k.minted++
		token := "kct_" + strconv.Itoa(k.minted)
		k.tokens[token], k.grants[token] = true, true
		answer(200, map[string]string{"state": "approved", "login": "alice", "token": token})
	case r.Method == http.MethodDelete && r.URL.Path == "/api/cli/token":
		if !k.tokens[bearer] {
			answer(401, map[string]string{"message": "Unauthenticated."})
			return
		}
		delete(k.tokens, bearer)
		k.revoked = append(k.revoked, bearer)
		w.WriteHeader(204)
	case r.Method == http.MethodPost && r.URL.Path == "/api/cli/launches":
		if !k.tokens[bearer] {
			answer(401, map[string]string{"message": "Unauthenticated."})
			return
		}
		k.launches = append(k.launches, body["target"])
		box := map[string]any{"machine": "alice-kitchen-12", "path": k.boxPath, "url": k.server.URL + "/moyn-dev/kitchen/issues/12"}
		if k.boxes[body["target"]] {
			box["state"] = "ready"
			answer(200, box)
			return
		}
		if !k.grants[bearer] {
			answer(428, map[string]string{"error": "github_token_needed"})
			return
		}
		delete(k.grants, bearer)
		box["state"], box["job"] = "launching", 7
		if !k.failJob {
			k.boxes[body["target"]] = true
		}
		answer(202, box)
	case r.Method == http.MethodGet && r.URL.Path == "/api/cli/jobs/7":
		if !k.tokens[bearer] {
			answer(401, map[string]string{"message": "Unauthenticated."})
			return
		}
		k.jobAfters = append(k.jobAfters, r.URL.Query().Get("after"))
		k.jobPolls++
		job := map[string]any{"id": 7, "machine": "alice-kitchen-12", "phases": []map[string]any{{"n": 1, "name": "create"}, {"n": 2, "name": "checkout"}}}
		switch {
		case k.jobPolls == 1:
			job["state"] = "running"
			job["lines"] = []map[string]any{{"id": 3, "phase": 1, "text": "created alice-kitchen-12"}}
		case k.failJob:
			job["state"], job["failure"] = "failed", "the checkout failed"
			job["lines"] = []map[string]any{}
			// The Kitchen sends at most 500 lines a poll, so a job that has
			// ended can still have lines sc has not seen.
			switch r.URL.Query().Get("after") {
			case "3":
				job["lines"] = []map[string]any{{"id": 9, "phase": 2, "text": "error: checkout"}}
			case "9":
				job["lines"] = []map[string]any{{"id": 10, "phase": 2, "text": "fatal: no such branch"}}
			}
		default:
			job["state"] = "done"
			job["lines"] = []map[string]any{}
			if r.URL.Query().Get("after") == "3" {
				job["lines"] = []map[string]any{{"id": 4, "phase": 2, "text": "on branch issues/12"}}
			}
		}
		answer(200, job)
	default:
		answer(404, map[string]string{"error": "no route " + r.Method + " " + r.URL.Path})
	}
}

type connectTargetRun struct {
	config    commandConfig
	tenants   *fakeKitchenTenants
	stderr    *bytes.Buffer
	opened    []string
	connected []string
}

func newConnectTargetRun(t *testing.T, kitchen *authapp.KitchenAddress) *connectTargetRun {
	t.Helper()
	t.Setenv("HOME", t.TempDir())
	interval, backoff, poll, launch := kitchenPollInterval, kitchenRetryBackoff, kitchenPollPatience, kitchenLaunchPatience
	kitchenPollInterval, kitchenRetryBackoff = time.Millisecond, time.Millisecond
	t.Cleanup(func() {
		kitchenPollInterval, kitchenRetryBackoff, kitchenPollPatience, kitchenLaunchPatience = interval, backoff, poll, launch
	})
	run := &connectTargetRun{tenants: &fakeKitchenTenants{kitchen: kitchen}, stderr: &bytes.Buffer{}}
	run.config = commandConfig{adminConfig: testAdminConfig(), authTenants: run.tenants, stdout: &bytes.Buffer{}, stderr: run.stderr}
	run.config.openBrowser = func(url string) { run.opened = append(run.opened, url) }
	return run
}

func (r *connectTargetRun) connect(target string) error {
	return connectTarget(context.Background(), r.config, target, func(path string) error {
		r.connected = append(r.connected, path)
		return nil
	})
}

func TestConnectTargetSignsInOnceLaunchesAndConnectsThenConnectsAtOnce(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	target := "https://github.com/moyn-dev/kitchen/issues/12"

	if err := run.connect(target); err != nil {
		t.Fatalf("first connect: %v\n%s", err, run.stderr)
	}
	if len(run.connected) != 1 || run.connected[0] != "/sc2/moyn-dev/boxes/alice-kitchen-12" {
		t.Fatalf("connected to %v", run.connected)
	}
	if len(run.opened) != 1 || run.opened[0] != kitchen.server.URL+"/cli" {
		t.Fatalf("browser opened %v", run.opened)
	}
	out := run.stderr.String()
	for _, want := range []string{"ABCD-EFGH", "Signed in to the Kitchen as alice.", "== 1. create", "created alice-kitchen-12", "== 2. checkout", "on branch issues/12", "Box alice-kitchen-12 is ready."} {
		if !strings.Contains(out, want) {
			t.Fatalf("progress lacks %q:\n%s", want, out)
		}
	}
	if strings.Join(kitchen.jobAfters, ",") != "0,3,4" {
		t.Fatalf("job polls asked after %v; a poll must not repeat lines it has shown", kitchen.jobAfters)
	}
	if kitchen.launches[0] != target {
		t.Fatalf("the Kitchen got %q, not what the person typed", kitchen.launches[0])
	}
	stored := filepath.Join(os.Getenv("HOME"), ".config", "sandcastle", run.config.adminConfig.Remote, "kitchen-token.json")
	info, err := os.Stat(stored)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("token file %s: %v %v", stored, info, err)
	}

	run.opened, run.connected = nil, nil
	run.stderr.Reset()
	if err := run.connect(target); err != nil {
		t.Fatalf("second connect: %v", err)
	}
	if len(run.opened) != 0 || len(kitchen.signIns) != 1 || len(run.connected) != 1 || strings.Contains(run.stderr.String(), "Launching") {
		t.Fatalf("second run signed in or launched: opened=%v signIns=%v stderr=%s", run.opened, kitchen.signIns, run.stderr)
	}
}

func TestConnectTargetRenewsTheGitHubGrantWithTheSameToken(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatal(err)
	}
	if err := run.connect("moyn-dev/kitchen#13"); err != nil {
		t.Fatalf("second target: %v\n%s", err, run.stderr)
	}
	if len(kitchen.signIns) != 2 || kitchen.signIns[1] != "kct_1" || kitchen.minted != 1 {
		t.Fatalf("the renewal should present the held token and mint none: signIns=%v minted=%d", kitchen.signIns, kitchen.minted)
	}
	if !strings.Contains(run.stderr.String(), "needs your GitHub access once more") {
		t.Fatalf("stderr = %s", run.stderr)
	}
}

func TestConnectTargetSignsInAgainWhenTheTokenWasRevoked(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatal(err)
	}
	delete(kitchen.tokens, "kct_1")
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatalf("after revoke: %v", err)
	}
	if kitchen.minted != 2 || kitchen.signIns[1] != "" {
		t.Fatalf("a revoked token must lead to a fresh sign-in: minted=%d signIns=%v", kitchen.minted, kitchen.signIns)
	}
}

func TestConnectTargetNeverSendsAKitchenTokenToAnotherKitchen(t *testing.T) {
	first := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: first.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatal(err)
	}
	moved := newFakeKitchen(t)
	moved.tokens["kct_1"] = true
	run.tenants.kitchen = &authapp.KitchenAddress{URL: moved.server.URL, Member: true}
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatal(err)
	}
	if len(moved.signIns) != 1 || moved.signIns[0] != "" {
		t.Fatalf("the moved Kitchen got the old token: %v", moved.signIns)
	}
}

func TestConnectTargetReportsAFailedLaunchWithItsLog(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.failJob = true
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil || !strings.Contains(err.Error(), "the checkout failed") || !strings.Contains(err.Error(), kitchen.server.URL+"/jobs/7") {
		t.Fatalf("err = %v", err)
	}
	if !strings.Contains(run.stderr.String(), "fatal: no such branch") {
		t.Fatalf("the last lines of a failed launch were not shown:\n%s", run.stderr)
	}
	if len(run.connected) != 0 {
		t.Fatalf("connected after a failed launch: %v", run.connected)
	}
}

func TestConnectTargetStopsWhenTheSignInExpires(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.approve = false
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil || !strings.Contains(err.Error(), "expired") {
		t.Fatalf("err = %v", err)
	}
	if len(kitchen.launches) != 0 {
		t.Fatalf("launched without a sign-in: %v", kitchen.launches)
	}
}

func TestConnectTargetOnAnInstallWithoutAKitchen(t *testing.T) {
	run := newConnectTargetRun(t, nil)
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil || !strings.Contains(err.Error(), "this install has no Kitchen") || !strings.Contains(err.Error(), "A machine name starts with a letter") {
		t.Fatalf("err = %v", err)
	}
}

func TestConnectTargetTellsANonMemberWhyAndPointsAtTheWeb(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: false})
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil {
		t.Fatal("a non-member connected")
	}
	for _, want := range []string{"not a member", "Tenant Access", kitchen.server.URL + "/go?url=moyn-dev%2Fkitchen%2312"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("message lacks %q: %v", want, err)
		}
	}
	if len(kitchen.signIns) != 0 || len(kitchen.launches) != 0 {
		t.Fatalf("a non-member's run signed in or launched: %v %v", kitchen.signIns, kitchen.launches)
	}
}

func TestConnectTargetResolvesABareNumberFromTheClone(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	previous := gitOriginURL
	t.Cleanup(func() { gitOriginURL = previous })
	gitOriginURL = func(context.Context) (string, error) { return "git@github.com:moyn-dev/kitchen.git", nil }
	if err := run.connect("12"); err != nil {
		t.Fatal(err)
	}
	if kitchen.launches[0] != "moyn-dev/kitchen#12" {
		t.Fatalf("sent %q", kitchen.launches[0])
	}
	gitOriginURL = func(context.Context) (string, error) { return "", errors.New("exit status 1") }
	if err := run.connect("12"); err == nil || !strings.Contains(err.Error(), "not a git clone") {
		t.Fatalf("outside a clone: %v", err)
	}
}

func TestConnectWithAMachineNameNeverAsksForTheKitchen(t *testing.T) {
	tenants := &fakeKitchenTenants{}
	t.Setenv("HOME", t.TempDir())
	_, _, _ = executeForTestWithConfigAndStderr(t, commandConfig{authTenants: tenants}, "connect", "web", "--", "true")
	if tenants.calls != 0 {
		t.Fatalf("sc connect <machine> asked the Auth App for the Kitchen %d times", tenants.calls)
	}
}

func TestKitchenSignOutRevokesAndForgetsTheToken(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatal(err)
	}
	out, err := executeForTestWithConfig(t, commandConfig{adminConfig: run.config.adminConfig}, "kitchen", "sign-out")
	if err != nil || !strings.Contains(out, "Signed out of the Kitchen at "+kitchen.server.URL) {
		t.Fatalf("sign-out: %q %v", out, err)
	}
	if len(kitchen.revoked) != 1 || kitchen.revoked[0] != "kct_1" {
		t.Fatalf("revoked %v", kitchen.revoked)
	}
	if _, err := os.Stat(kitchenTokenPath(run.config)); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("token file still there: %v", err)
	}
	out, err = executeForTestWithConfig(t, commandConfig{adminConfig: run.config.adminConfig}, "kitchen", "sign-out")
	if err != nil || !strings.Contains(out, "Not signed in") {
		t.Fatalf("second sign-out: %q %v", out, err)
	}
}

func TestConnectTargetRefusesAPathThatIsNoSandcastlePath(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.boxPath = "sc2/moyn-dev/boxes/alice-kitchen-12"
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil || !strings.Contains(err.Error(), "KITCHEN_LAUNCH_PROJECT must start with /") || len(run.connected) != 0 {
		t.Fatalf("err = %v connected = %v", err, run.connected)
	}
}

func TestConnectTargetUsesTheTokenARenewalMintsWhenTheOldOneWasRevoked(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatal(err)
	}
	// The grant is spent, and the token is revoked between the 428 and the renewal.
	kitchen.revokeOnSignIn = "kct_1"
	if err := run.connect("moyn-dev/kitchen#13"); err != nil {
		t.Fatalf("second target: %v\n%s", err, run.stderr)
	}
	if kitchen.minted != 2 || len(kitchen.signIns) != 2 {
		t.Fatalf("a third sign-in or a lost token: minted=%d signIns=%v", kitchen.minted, kitchen.signIns)
	}
	if got := readKitchenToken(kitchenTokenPath(run.config), kitchen.server.URL); got != "kct_2" {
		t.Fatalf("stored token = %q", got)
	}
}

func TestConnectTargetWaitsOutAThrottledPoll(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.throttle = 2
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatalf("a 429 on the poll ended the sign-in: %v", err)
	}
}

func TestConnectTargetRidesOutAKitchenThatFailsWhileTheJobIsFollowed(t *testing.T) {
	kitchen := newFakeKitchen(t)
	// A 500, a dropped connection and the framework's 503 for a request that
	// ran out of time, before the first poll and again in the middle.
	kitchen.faults["job"] = []int{500, 0, 503}
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})

	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatalf("a Kitchen that failed three polls ended a launch that went well: %v\n%s", err, run.stderr)
	}
	if len(run.connected) != 1 {
		t.Fatalf("connected to %v", run.connected)
	}
	out := run.stderr.String()
	for _, want := range []string{"created alice-kitchen-12", "on branch issues/12", "Box alice-kitchen-12 is ready."} {
		if !strings.Contains(out, want) {
			t.Fatalf("progress lacks %q:\n%s", want, out)
		}
	}
	if got := strings.Count(out, "The Kitchen failed a request"); got != 1 {
		t.Fatalf("one outage is said once, not %d times:\n%s", got, out)
	}
	if strings.Join(kitchen.jobAfters, ",") != "0,3,4" {
		t.Fatalf("job polls asked after %v; a repeated poll must not skip or repeat lines", kitchen.jobAfters)
	}
	if len(kitchen.launches) != 1 {
		t.Fatalf("the launch was asked for %d times", len(kitchen.launches))
	}
}

func TestConnectTargetRidesOutAFailureInTheMiddleOfTheLog(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatal(err)
	}
	// A second target on the same fake: its first poll works, the next fail.
	kitchen.mu.Lock()
	kitchen.jobPolls, kitchen.jobAfters = 0, nil
	kitchen.mu.Unlock()
	polled := 0
	kitchen.server.Config.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		kitchen.mu.Lock()
		if faultRoute(r) == "job" {
			polled++
		}
		fail := faultRoute(r) == "job" && (polled == 2 || polled == 3)
		kitchen.mu.Unlock()
		if fail {
			w.WriteHeader(http.StatusBadGateway)
			return
		}
		kitchen.serve(w, r)
	})
	run.stderr.Reset()
	if err := run.connect("moyn-dev/kitchen#13"); err != nil {
		t.Fatalf("two failed polls in the middle ended the launch: %v\n%s", err, run.stderr)
	}
	if strings.Join(kitchen.jobAfters, ",") != "0,3,4" {
		t.Fatalf("job polls asked after %v", kitchen.jobAfters)
	}
}

func TestConnectTargetStopsAtOnceWhenTheKitchenRefusesTheJob(t *testing.T) {
	for _, status := range []int{http.StatusForbidden, http.StatusNotFound} {
		kitchen := newFakeKitchen(t)
		kitchen.faults["job"] = []int{status}
		run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
		err := run.connect("moyn-dev/kitchen#12")
		if err == nil || !strings.Contains(err.Error(), fmt.Sprintf("the Kitchen answered %d", status)) {
			t.Fatalf("%d: err = %v", status, err)
		}
		if kitchen.requests["job"] != 1 || len(run.connected) != 0 {
			t.Fatalf("%d: asked %d times, connected %v", status, kitchen.requests["job"], run.connected)
		}
	}

	// A token revoked while the job is followed is a 401.
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	kitchen.server.Config.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if faultRoute(r) == "job" {
			kitchen.mu.Lock()
			kitchen.tokens = map[string]bool{}
			kitchen.mu.Unlock()
		}
		kitchen.serve(w, r)
	})
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil || !strings.Contains(err.Error(), "the Kitchen answered 401") || kitchen.requests["job"] != 1 {
		t.Fatalf("401: err = %v after %d polls", err, kitchen.requests["job"])
	}
}

func TestConnectTargetStopsAtOnceWhenTheJobFailedAfterAnOutage(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.failJob = true
	kitchen.faults["job"] = []int{500, 0}
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil || !strings.Contains(err.Error(), "the checkout failed") {
		t.Fatalf("err = %v", err)
	}
	// Two failed polls, then one per answer of the fake's failed job.
	if kitchen.requests["job"] != 2+4 {
		t.Fatalf("a failed job was asked about %d times", kitchen.requests["job"])
	}
}

func TestConnectTargetGivesUpOnAKitchenThatStaysDownAndSaysWhereTheJobIs(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	kitchenPollPatience = 30 * time.Millisecond
	faults := make([]int, 10000)
	for i := range faults {
		faults[i] = 500
	}
	kitchen.faults["job"] = faults

	started := time.Now()
	err := run.connect("moyn-dev/kitchen#12")
	if err == nil {
		t.Fatal("connected although the Kitchen never answered about the job")
	}
	for _, want := range []string{"the Kitchen answered 500", "may still be running", kitchen.server.URL + "/jobs/7"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("message lacks %q: %v", want, err)
		}
	}
	if elapsed := time.Since(started); elapsed > 5*time.Second {
		t.Fatalf("gave up after %s, not after the patience of %s", elapsed, kitchenPollPatience)
	}
	if kitchen.requests["job"] < 3 || len(run.connected) != 0 {
		t.Fatalf("asked %d times, connected %v", kitchen.requests["job"], run.connected)
	}
}

func TestConnectTargetRepeatsALaunchRequestTheKitchenFailedToAnswer(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.faults["launch"] = []int{500, 0}
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatalf("a launch request the Kitchen failed twice ended the command: %v\n%s", err, run.stderr)
	}
	if kitchen.requests["launch"] != 3 || len(kitchen.launches) != 1 || len(kitchen.signIns) != 1 {
		t.Fatalf("requests=%d launches=%v signIns=%v", kitchen.requests["launch"], kitchen.launches, kitchen.signIns)
	}

	// A refusal is an answer: it is not asked again.
	refusing := newFakeKitchen(t)
	refusing.faults["launch"] = []int{http.StatusUnprocessableEntity}
	run = newConnectTargetRun(t, &authapp.KitchenAddress{URL: refusing.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err == nil || refusing.requests["launch"] != 1 {
		t.Fatalf("err = %v after %d requests", err, refusing.requests["launch"])
	}
}

func TestConnectTargetRidesOutAFailedSignInPoll(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.faults["sign-in-poll"] = []int{500, 0}
	run := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: true})
	if err := run.connect("moyn-dev/kitchen#12"); err != nil {
		t.Fatalf("a failed sign-in poll ended the sign-in: %v\n%s", err, run.stderr)
	}
	if kitchen.minted != 1 || len(kitchen.signIns) != 1 {
		t.Fatalf("minted=%d signIns=%v", kitchen.minted, kitchen.signIns)
	}
}
