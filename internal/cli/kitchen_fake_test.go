package cli

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

// fakeKitchen answers the Kitchen's CLI API as kitchen/AGENTS.md describes it:
// one sign-in at a time, approved by the test, a grant per approval that one
// launch consumes, and a launch whose job ends after one poll. A test of an
// `sc box` or `sc kitchen` command adds the routes it calls with handle.
type fakeKitchen struct {
	routes   []fakeKitchenRoute
	mu       sync.Mutex
	server   *httptest.Server
	approve  bool
	signIns  []string // the bearer each sign-in started with
	tokens   map[string]bool
	grants   map[string]bool
	boxes    map[string]bool
	launches []string
	// launchBodies are the bodies of the launches, a first thread included.
	launchBodies []map[string]string
	// launchNews are the request IDs of the launches that asked for another
	// Box (new), failed ones included.
	launchNews []string
	// beforeNew makes it a Kitchen from before #547: its launch answer has
	// no existing, started or note.
	beforeNew bool
	revoked   []string
	jobPolls  int
	failJob   bool
	boxPath   string
	throttle  int // poll answers 429 this many times first
	// rateLimited is the sentence the poll answers once the approval ran into
	// GitHub's rate limit; the sign-in is gone after it.
	rateLimited string
	minted      int
	pending     map[string]string // secret -> renewal token ("" for a new one)
	approved    map[string]bool
	jobAfters   []string
	// revokeOnSignIn revokes this token when a sign-in starts with it, so the
	// Kitchen treats the sign-in as a new one.
	revokeOnSignIn string
	// withoutCodeLink answers a sign-in as a Kitchen from before url_complete.
	withoutCodeLink bool
	// faults are answered first, in order, per route ("launch", "job",
	// "sign-in-poll"): a status, or 0 to drop the connection without an answer.
	faults map[string][]int
	// faultOn answers one request of a route, counted from 1, with a status,
	// or drops it with 0: {"job": {2: 428}} fails the second request for a job.
	faultOn  map[string]map[int]int
	requests map[string]int
	// calls are the requests that reached a route a test added with handle,
	// as "METHOD /api/cli/path?query".
	calls []string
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
	drop := func() {
		if conn, _, err := w.(http.Hijacker).Hijack(); err == nil {
			_ = conn.Close()
		}
	}
	raw, _ := io.ReadAll(r.Body)
	if route == "launch" {
		// A launch that fails is noted too: its retry must carry the same request ID.
		var another struct {
			New       bool   `json:"new"`
			RequestID string `json:"request_id"`
		}
		if json.Unmarshal(raw, &another) == nil && another.New {
			k.launchNews = append(k.launchNews, another.RequestID)
		}
	}
	pending := k.faults[route]
	if fault, ok := k.faultOn[route][k.requests[route]]; ok {
		pending = []int{fault}
	} else if len(pending) > 0 {
		k.faults[route] = pending[1:]
	}
	if len(pending) > 0 {
		if pending[0] == 0 {
			drop()
			return
		}
		// What the framework answers when a handler fails or times out.
		answer(pending[0], map[string]string{"message": http.StatusText(pending[0])})
		return
	}
	var body map[string]string
	_ = json.Unmarshal(raw, &body)
	bearer := k.bearer(r)
	if route, params := k.routed(r); route != nil {
		if !k.tokens[bearer] {
			answer(401, map[string]string{"message": "Unauthenticated."})
			return
		}
		if route.needsGitHub && !k.grants[bearer] {
			answer(428, map[string]string{"error": "github_token_needed"})
			return
		}
		call := fakeKitchenCall{Token: bearer, Params: params, Query: r.URL.Query()}
		_ = json.Unmarshal(raw, &call.Body)
		k.calls = append(k.calls, r.Method+" "+r.URL.RequestURI())
		status, result := route.answer(call)
		if status == 0 {
			drop()
			return
		}
		if stream, ok := result.(fakeKitchenStream); ok {
			stream(w, r)
			return
		}
		if file, ok := result.(fakeKitchenFile); ok {
			w.Header().Set("Content-Type", "application/zstd")
			w.Header().Set("Content-Disposition", `attachment; filename="`+file.Name+`"`)
			w.WriteHeader(status)
			_, _ = w.Write(file.Data)
			return
		}
		if result == nil {
			w.WriteHeader(status)
			return
		}
		answer(status, result)
		return
	}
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
		started := map[string]any{"user_code": "ABCD-EFGH", "secret": secret, "url": k.server.URL + "/cli", "interval": 0, "expires_in": 600}
		if !k.withoutCodeLink {
			started["url_complete"] = k.server.URL + "/cli?code=ABCD-EFGH"
		}
		answer(201, started)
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
		if k.rateLimited != "" {
			delete(k.pending, body["secret"])
			answer(424, map[string]string{"error": k.rateLimited})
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
		k.launchBodies = append(k.launchBodies, body)
		box := map[string]any{"machine": "alice-kitchen-12", "path": k.boxPath, "url": k.server.URL + "/moyn-dev/kitchen/issues/12"}
		if !k.beforeNew {
			box["existing"], box["started"] = k.boxes[body["target"]], !k.boxes[body["target"]]
		}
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

// fakeKitchenCall is a request to a route a test added with handle.
type fakeKitchenCall struct {
	// Token is the bearer, which the fake has checked: an unknown one got 401.
	Token string
	// Params are the {name} segments of the route's path.
	Params map[string]string
	Query  url.Values
	// Body is the JSON object the request carried, if it carried one.
	Body map[string]any
}

// fakeKitchenFile is an answer that is a download and not JSON.
type fakeKitchenFile struct {
	Name string
	Data []byte
}

// fakeKitchenStream is an answer the test writes itself, piece by piece.
type fakeKitchenStream func(http.ResponseWriter, *http.Request)

type fakeKitchenRoute struct {
	method      string
	segments    []string
	needsGitHub bool
	answer      func(fakeKitchenCall) (int, any)
}

// handle adds a route under /api, as kitchen/src/routes/api.rs writes it:
// handle("GET", "/cli/boxes/{box}", ...). The function returns the status and
// the body: a value to send as JSON, a fakeKitchenFile, a fakeKitchenStream,
// or nil for no body. With the status 0, the fake drops the connection after
// the function ran: the request got through and its answer is lost.
// A bearer the fake did not mint gets 401 before the function runs, so a test
// of a revoked token deletes it from k.tokens.
func (k *fakeKitchen) handle(method, path string, answer func(fakeKitchenCall) (int, any)) {
	k.add(fakeKitchenRoute{method: method, segments: strings.Split(strings.Trim(path, "/"), "/"), answer: answer})
}

// handleNeedingGitHub is handle for a route that asks GitHub: it answers
// 428 {"error":"github_token_needed"} while the token has no grant. A read
// does not use the grant up; delete(k.grants, token) takes it away.
func (k *fakeKitchen) handleNeedingGitHub(method, path string, answer func(fakeKitchenCall) (int, any)) {
	k.add(fakeKitchenRoute{method: method, segments: strings.Split(strings.Trim(path, "/"), "/"), needsGitHub: true, answer: answer})
}

func (k *fakeKitchen) add(route fakeKitchenRoute) {
	k.mu.Lock()
	defer k.mu.Unlock()
	k.routes = append(k.routes, route)
}

// routed finds the route a test added for the request. The newest wins, so a
// test can replace a route it added earlier.
func (k *fakeKitchen) routed(r *http.Request) (*fakeKitchenRoute, map[string]string) {
	rest, ok := strings.CutPrefix(r.URL.Path, "/api/")
	if !ok {
		return nil, nil
	}
	segments := strings.Split(strings.Trim(rest, "/"), "/")
	for at := len(k.routes) - 1; at >= 0; at-- {
		route := &k.routes[at]
		if route.method != r.Method || len(route.segments) != len(segments) {
			continue
		}
		params := map[string]string{}
		matches := true
		for i, want := range route.segments {
			if strings.HasPrefix(want, "{") && strings.HasSuffix(want, "}") {
				params[strings.Trim(want, "{}")] = segments[i]
			} else if want != segments[i] {
				matches = false
				break
			}
		}
		if matches {
			return route, params
		}
	}
	return nil, nil
}

// kitchenRun runs `sc box` and `sc kitchen` commands against a fakeKitchen,
// as a person who is not a member of the Shared Tenant unless the test says
// otherwise: these commands ask for no Tenant Access.
type kitchenRun struct {
	t *testing.T
	// config is what each command runs with. A test sets stdin and
	// stdinIsTerminal on it for a command that asks.
	config  commandConfig
	kitchen *fakeKitchen
	// opened are the URLs sc opened a browser at: one per sign-in or renewal.
	opened []string
}

func newKitchenRun(t *testing.T, kitchen *fakeKitchen) *kitchenRun {
	t.Helper()
	base := newConnectTargetRun(t, &authapp.KitchenAddress{URL: kitchen.server.URL, Member: false})
	run := &kitchenRun{t: t, config: base.config, kitchen: kitchen}
	run.config.openBrowser = func(url string) { run.opened = append(run.opened, url) }
	return run
}

// sc runs one command and returns what it wrote to stdout and to stderr.
func (r *kitchenRun) sc(args ...string) (string, string, error) {
	r.t.Helper()
	return executeForTestWithConfigAndStderr(r.t, r.config, args...)
}

// signedIn has sc hold a Kitchen token with a GitHub grant already, so a test
// that is not about the sign-in sees no browser trip.
func (r *kitchenRun) signedIn() string {
	r.t.Helper()
	r.kitchen.mu.Lock()
	r.kitchen.minted++
	token := "kct_" + strconv.Itoa(r.kitchen.minted)
	r.kitchen.tokens[token], r.kitchen.grants[token] = true, true
	r.kitchen.mu.Unlock()
	if err := writeKitchenToken(kitchenTokenPath(r.config), kitchenToken{Kitchen: r.kitchen.server.URL, Token: token, Login: "alice"}); err != nil {
		r.t.Fatal(err)
	}
	return token
}
