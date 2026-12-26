package kitchenmock

import (
	"bufio"
	"bytes"
	"crypto"
	"crypto/hmac"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// TestMain moves the tests into a user and network namespace when the machine allows it, so
// the gh tests can serve the mock on port 443: gh matches a clone's remote to GH_HOST by
// hostname alone, without a port.
func TestMain(m *testing.M) {
	if os.Getenv("KITCHENMOCK_NETNS") == "" {
		if unshare, err := exec.LookPath("unshare"); err == nil && exec.Command(unshare, "-rn", "ip", "link", "set", "lo", "up").Run() == nil {
			cmd := exec.Command(unshare, append([]string{"-rn", os.Args[0]}, os.Args[1:]...)...)
			cmd.Env = append(os.Environ(), "KITCHENMOCK_NETNS=1")
			cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
			if err := cmd.Run(); err != nil {
				if exit, ok := err.(*exec.ExitError); ok {
					os.Exit(exit.ExitCode())
				}
				fmt.Fprintln(os.Stderr, err)
				os.Exit(1)
			}
			os.Exit(0)
		}
	}
	if os.Getenv("KITCHENMOCK_NETNS") == "1" {
		if out, err := exec.Command("ip", "link", "set", "lo", "up").CombinedOutput(); err != nil {
			fmt.Fprintf(os.Stderr, "ip link set lo up: %v: %s\n", err, out)
			os.Exit(1)
		}
	}
	os.Exit(m.Run())
}

func requireGit(t *testing.T) {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not on PATH; the mock needs it for its repositories")
	}
}

func newMock(t *testing.T) (*Mock, *httptest.Server) {
	t.Helper()
	requireGit(t)
	m, err := New(Config{Seed: DefaultSeed(), DataDir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	srv := httptest.NewServer(m)
	t.Cleanup(srv.Close)
	return m, srv
}

var noRedirect = &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}

func call(t *testing.T, method, url, token string, body any) (int, []byte) {
	t.Helper()
	var reader io.Reader
	if body != nil {
		b, _ := json.Marshal(body)
		reader = bytes.NewReader(b)
	}
	req, _ := http.NewRequest(method, url, reader)
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	data, _ := io.ReadAll(resp.Body)
	return resp.StatusCode, data
}

func decode[T any](t *testing.T, data []byte) T {
	t.Helper()
	var v T
	if err := json.Unmarshal(data, &v); err != nil {
		t.Fatalf("%v: %s", err, data)
	}
	return v
}

type tokens struct {
	AccessToken  string `json:"access_token"`
	RefreshToken string `json:"refresh_token"`
	ExpiresIn    int    `json:"expires_in"`
	Error        string `json:"error"`
}

// signIn runs the web flow as the Kitchen does: authorize with state and PKCE, then exchange.
func signIn(t *testing.T, base, login string) tokens {
	t.Helper()
	verifier := random(64)
	sum := sha256.Sum256([]byte(verifier))
	q := url.Values{
		"client_id": {"Iv1.kitchenmock"}, "redirect_uri": {"https://kitchen.test/auth/github/callback"},
		"state": {"st4te"}, "code_challenge": {base64.RawURLEncoding.EncodeToString(sum[:])},
		"code_challenge_method": {"S256"}, "response_type": {"code"},
	}
	if login != "" {
		q.Set("login", login)
	}
	resp, err := noRedirect.Get(base + "/login/oauth/authorize?" + q.Encode())
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusFound {
		t.Fatalf("authorize: HTTP %d", resp.StatusCode)
	}
	back, _ := url.Parse(resp.Header.Get("Location"))
	if back.Host != "kitchen.test" || back.Query().Get("state") != "st4te" || back.Query().Get("code") == "" {
		t.Fatalf("authorize sent the browser to %s", back)
	}
	return exchange(t, base, url.Values{
		"grant_type": {"authorization_code"}, "code": {back.Query().Get("code")},
		"redirect_uri": {"https://kitchen.test/auth/github/callback"}, "code_verifier": {verifier},
	})
}

func exchange(t *testing.T, base string, form url.Values) tokens {
	t.Helper()
	form.Set("client_id", "Iv1.kitchenmock")
	form.Set("client_secret", "kitchenmock-secret")
	req, _ := http.NewRequest(http.MethodPost, base+"/login/oauth/access_token", strings.NewReader(form.Encode()))
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("Accept", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	data, _ := io.ReadAll(resp.Body)
	return decode[tokens](t, data)
}

func TestWebFlowSignsInAndRefreshRotatesTokens(t *testing.T) {
	_, srv := newMock(t)
	tok := signIn(t, srv.URL, "bob")
	if !strings.HasPrefix(tok.AccessToken, "ghu_") || !strings.HasPrefix(tok.RefreshToken, "ghr_") || tok.ExpiresIn != 28800 {
		t.Fatalf("tokens %+v", tok)
	}

	status, body := call(t, "GET", srv.URL+"/api/v3/user", tok.AccessToken, nil)
	if user := decode[map[string]any](t, body); status != 200 || user["login"] != "bob" {
		t.Fatalf("/user: %d %s", status, body)
	}
	_, body = call(t, "GET", srv.URL+"/user/emails", tok.AccessToken, nil)
	if emails := decode[[]map[string]any](t, body); emails[0]["email"] != "bob@example.com" || emails[0]["primary"] != true {
		t.Fatalf("/user/emails: %s", body)
	}
	status, body = call(t, "GET", srv.URL+"/user/memberships/orgs/acme", tok.AccessToken, nil)
	if status != 200 || decode[map[string]any](t, body)["state"] != "active" {
		t.Fatalf("membership: %d %s", status, body)
	}

	renewed := exchange(t, srv.URL, url.Values{"grant_type": {"refresh_token"}, "refresh_token": {tok.RefreshToken}})
	if renewed.AccessToken == "" || renewed.RefreshToken == tok.RefreshToken {
		t.Fatalf("refresh: %+v", renewed)
	}
	if status, _ := call(t, "GET", srv.URL+"/user", tok.AccessToken, nil); status != 401 {
		t.Fatalf("the old token still works after a refresh: HTTP %d", status)
	}
	if again := exchange(t, srv.URL, url.Values{"grant_type": {"refresh_token"}, "refresh_token": {tok.RefreshToken}}); again.Error != "bad_refresh_token" {
		t.Fatalf("the old refresh token was accepted again: %+v", again)
	}
	if status, _ := call(t, "GET", srv.URL+"/user", renewed.AccessToken, nil); status != 200 {
		t.Fatalf("the renewed token: HTTP %d", status)
	}

	call(t, "POST", srv.URL+"/_mock/tokens/expire", "", map[string]string{"login": "bob"})
	if status, _ := call(t, "GET", srv.URL+"/user", renewed.AccessToken, nil); status != 401 {
		t.Fatalf("an expired token works: HTTP %d", status)
	}
	if again := exchange(t, srv.URL, url.Values{"grant_type": {"refresh_token"}, "refresh_token": {renewed.RefreshToken}}); again.AccessToken == "" {
		t.Fatalf("an expired access token's refresh token was refused: %+v", again)
	}
}

func TestWebFlowRefusesAWrongVerifierAndAReusedCode(t *testing.T) {
	_, srv := newMock(t)
	q := url.Values{"client_id": {"Iv1.kitchenmock"}, "redirect_uri": {"https://kitchen.test/cb"}, "code_challenge": {"abc"}, "code_challenge_method": {"S256"}}
	resp, _ := noRedirect.Get(srv.URL + "/login/oauth/authorize?" + q.Encode())
	resp.Body.Close()
	back, _ := url.Parse(resp.Header.Get("Location"))
	code := back.Query().Get("code")
	if got := exchange(t, srv.URL, url.Values{"code": {code}, "code_verifier": {"wrong"}}); got.Error != "bad_verification_code" {
		t.Fatalf("a wrong verifier: %+v", got)
	}
	if got := exchange(t, srv.URL, url.Values{"code": {code}, "code_verifier": {"wrong"}}); got.Error != "bad_verification_code" {
		t.Fatalf("a used code: %+v", got)
	}
	resp, _ = noRedirect.Get(srv.URL + "/login/oauth/authorize?client_id=someone-else&redirect_uri=https://x.test/")
	resp.Body.Close()
	if resp.StatusCode != 404 {
		t.Fatalf("an unknown client: HTTP %d", resp.StatusCode)
	}
}

func TestRepositoryAccessFollowsTheSeedAndTheControlAPI(t *testing.T) {
	_, srv := newMock(t)
	alice, bob, mallory := signIn(t, srv.URL, ""), signIn(t, srv.URL, "bob"), signIn(t, srv.URL, "mallory")

	perms := func(token string) (int, map[string]any) {
		status, body := call(t, "GET", srv.URL+"/repos/acme/widgets", token, nil)
		if status != 200 {
			return status, nil
		}
		return status, decode[map[string]any](t, body)["permissions"].(map[string]any)
	}
	if _, p := perms(alice.AccessToken); p["admin"] != true {
		t.Fatalf("alice is admin in the seed: %v", p)
	}
	for _, path := range []string{"/repos/acme/widgets", "/repos/acme/widgets/issues/1", "/api/v3/repos/acme/widgets/pulls/2"} {
		if status, _ := call(t, "GET", srv.URL+path, mallory.AccessToken, nil); status != 404 {
			t.Fatalf("mallory reads %s: HTTP %d", path, status)
		}
	}
	if status, _ := call(t, "GET", srv.URL+"/user/memberships/orgs/acme", mallory.AccessToken, nil); status != 404 {
		t.Fatalf("mallory is no member: HTTP %d", status)
	}

	status, body := call(t, "GET", srv.URL+"/repos/acme/widgets/pulls/2", alice.AccessToken, nil)
	pull := decode[map[string]any](t, body)
	if status != 200 || pull["head"].(map[string]any)["ref"] != "feature/better" || len(pull["head"].(map[string]any)["sha"].(string)) != 40 {
		t.Fatalf("pull 2: %d %s", status, body)
	}
	status, body = call(t, "GET", srv.URL+"/repos/acme/widgets/issues/2", alice.AccessToken, nil)
	if status != 200 || decode[map[string]any](t, body)["pull_request"] == nil {
		t.Fatalf("issue 2 is a pull request: %d %s", status, body)
	}
	if status, _ := call(t, "GET", srv.URL+"/repos/acme/widgets/pulls/1", alice.AccessToken, nil); status != 404 {
		t.Fatalf("issue 1 is no pull request: HTTP %d", status)
	}

	status, body = call(t, "GET", srv.URL+"/repos/acme/widgets/contents/kitchen-setup.toml?ref=main", alice.AccessToken, nil)
	content, _ := base64.StdEncoding.DecodeString(decode[map[string]any](t, body)["content"].(string))
	if status != 200 || !strings.Contains(string(content), "features") {
		t.Fatalf("contents: %d %s", status, body)
	}
	req, _ := http.NewRequest("GET", srv.URL+"/api/v3/repos/acme/widgets/contents/better.txt?ref=feature/better", nil)
	req.Header.Set("Authorization", "token "+alice.AccessToken)
	req.Header.Set("Accept", "application/vnd.github.raw")
	resp, _ := http.DefaultClient.Do(req)
	raw, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if string(raw) != "better\n" {
		t.Fatalf("raw contents: %q", raw)
	}
	if status, _ := call(t, "GET", srv.URL+"/repos/acme/widgets/contents/better.txt?ref=main", alice.AccessToken, nil); status != 404 {
		t.Fatalf("a file on another branch: HTTP %d", status)
	}

	call(t, "POST", srv.URL+"/_mock/access", "", map[string]string{"repository": "acme/widgets", "login": "alice", "permission": "none"})
	if status, _ := perms(alice.AccessToken); status != 404 {
		t.Fatalf("alice after losing access: HTTP %d", status)
	}
	call(t, "POST", srv.URL+"/_mock/membership", "", map[string]any{"login": "alice", "member": false})
	if status, _ := call(t, "GET", srv.URL+"/user/memberships/orgs/acme", alice.AccessToken, nil); status != 404 {
		t.Fatalf("alice after leaving the organization: HTTP %d", status)
	}
	call(t, "POST", srv.URL+"/_mock/issue", "", map[string]any{"repository": "acme/widgets", "number": 1, "state": "closed"})
	_, body = call(t, "GET", srv.URL+"/repos/acme/widgets/issues/1", bob.AccessToken, nil)
	if decode[map[string]any](t, body)["state"] != "closed" {
		t.Fatalf("issue 1 after closing: %s", body)
	}
}

func TestARenamedRepositoryKeepsItsIDAndLeavesItsOldName(t *testing.T) {
	_, srv := newMock(t)
	alice := signIn(t, srv.URL, "")
	repository := func(name string) (int, map[string]any) {
		status, body := call(t, "GET", srv.URL+"/repos/acme/"+name, alice.AccessToken, nil)
		if status != 200 {
			return status, nil
		}
		return status, decode[map[string]any](t, body)
	}
	_, before := repository("widgets")
	id, ok := before["id"].(float64)
	if !ok || id == 0 {
		t.Fatalf("the repository has no id: %v", before)
	}
	if before["created_at"] != DefaultRepoCreatedAt {
		t.Fatalf("a seeded repository that names no created_at: %v", before["created_at"])
	}

	status, body := call(t, "POST", srv.URL+"/_mock/rename", "", map[string]string{"repository": "acme/widgets", "name": "gadgets"})
	if answer := decode[map[string]any](t, body); status != 200 || answer["repository"] != "acme/gadgets" || answer["id"] != id {
		t.Fatalf("rename: %d %s", status, body)
	}
	status, after := repository("gadgets")
	if status != 200 || after["id"] != id || after["full_name"] != "acme/gadgets" || after["name"] != "gadgets" ||
		after["created_at"] != DefaultRepoCreatedAt {
		t.Fatalf("the repository under its new name: %d %v", status, after)
	}
	if after["permissions"].(map[string]any)["admin"] != true {
		t.Fatalf("alice is still its admin: %v", after["permissions"])
	}
	if status, _ := repository("widgets"); status != 404 {
		t.Fatalf("the old name: HTTP %d", status)
	}
	if status, _ := call(t, "GET", srv.URL+"/repos/acme/gadgets/issues/1", alice.AccessToken, nil); status != 200 {
		t.Fatalf("its issue under the new name: HTTP %d", status)
	}
	dir := t.TempDir()
	if out, err := git(t, dir, "clone", "-q", "http://x:"+alice.AccessToken+"@"+strings.TrimPrefix(srv.URL, "http://")+"/acme/gadgets.git", "work"); err != nil {
		t.Fatalf("clone under the new name: %v: %s", err, out)
	}

	if status, _ := call(t, "POST", srv.URL+"/_mock/rename", "", map[string]string{"repository": "acme/widgets", "name": "other"}); status != 404 {
		t.Fatalf("renaming a name that is gone: HTTP %d", status)
	}
	if status, _ := call(t, "POST", srv.URL+"/_mock/rename", "", map[string]string{"repository": "acme/gadgets", "name": "a/b"}); status != 400 {
		t.Fatalf("a name with an owner: HTTP %d", status)
	}

	call(t, "POST", srv.URL+"/_mock/reset", "", nil)
	alice = signIn(t, srv.URL, "")
	if status, again := repository("widgets"); status != 200 || again["id"] != id {
		t.Fatalf("after a reset the seed's name has the same id: %d %v", status, again)
	}
}

func git(t *testing.T, dir string, args ...string) (string, error) {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_TERMINAL_PROMPT=0", "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL=/dev/null",
		"GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@example.com", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@example.com")
	out, err := cmd.CombinedOutput()
	return strings.TrimSpace(string(out)), err
}

func TestGitClonePushAndReadBack(t *testing.T) {
	_, srv := newMock(t)
	alice, bob, mallory := signIn(t, srv.URL, "alice"), signIn(t, srv.URL, "bob"), signIn(t, srv.URL, "mallory")
	remote := func(token string) string {
		u, _ := url.Parse(srv.URL + "/acme/widgets.git")
		u.User = url.UserPassword("x-access-token", token)
		return u.String()
	}
	dir := t.TempDir()
	if out, err := git(t, dir, "clone", "-q", remote(alice.AccessToken), "w"); err != nil {
		t.Fatalf("clone: %v: %s", err, out)
	}
	work := filepath.Join(dir, "w")
	if err := os.WriteFile(filepath.Join(work, "fix.txt"), []byte("fixed\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"switch", "-q", "-c", "issues/1"}, {"add", "fix.txt"}, {"commit", "-qm", "fix"}, {"push", "-q", "origin", "issues/1"}} {
		if out, err := git(t, work, args...); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	head, _ := git(t, work, "rev-parse", "HEAD")

	_, body := call(t, "GET", srv.URL+"/_mock/refs/acme/widgets", "", nil)
	if refs := decode[map[string]string](t, body); refs["refs/heads/issues/1"] != head {
		t.Fatalf("refs after the push: %s, want issues/1 at %s", body, head)
	}
	_, body = call(t, "GET", srv.URL+"/_mock/pushes", "", nil)
	pushes := decode[[]Push](t, body)
	if len(pushes) != 1 || pushes[0].Who != "alice" || pushes[0].Updates[0].Ref != "refs/heads/issues/1" {
		t.Fatalf("pushes: %s", body)
	}
	if status, body := call(t, "GET", srv.URL+"/_mock/file/acme/widgets/fix.txt?ref=issues/1", "", nil); status != 200 || string(body) != "fixed\n" {
		t.Fatalf("the pushed file: %d %q", status, body)
	}

	if out, err := git(t, work, "push", "-q", remote(bob.AccessToken), "HEAD:refs/heads/bob"); err == nil || !strings.Contains(out, "403") {
		t.Fatalf("bob reads only, yet pushed: %v: %s", err, out)
	}
	if out, err := git(t, dir, "clone", "-q", remote(mallory.AccessToken), "m"); err == nil || !strings.Contains(out, "not found") {
		t.Fatalf("mallory cloned: %v: %s", err, out)
	}
	if out, err := git(t, dir, "ls-remote", srv.URL+"/acme/widgets.git"); err == nil {
		t.Fatalf("an anonymous clone of a private repository worked: %s", out)
	}
}

func TestManifestFlowAndInstallationToken(t *testing.T) {
	_, srv := newMock(t)
	mf, _ := json.Marshal(map[string]any{
		"name": "Kitchen Test", "url": "https://kitchen.test", "redirect_url": "https://kitchen.test/setup/app",
		"hook_attributes":     map[string]any{"url": "https://kitchen.test/webhooks/github"},
		"default_permissions": map[string]string{"contents": "write", "issues": "read"},
		"default_events":      []string{"issues", "pull_request"},
	})
	resp, err := noRedirect.PostForm(srv.URL+"/organizations/acme/settings/apps/new?state=abc", url.Values{"manifest": {string(mf)}})
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	back, _ := url.Parse(resp.Header.Get("Location"))
	if resp.StatusCode != 302 || back.Host != "kitchen.test" || back.Query().Get("state") != "abc" {
		t.Fatalf("manifest: HTTP %d to %s", resp.StatusCode, back)
	}
	status, body := call(t, "POST", srv.URL+"/api/v3/app-manifests/"+back.Query().Get("code")+"/conversions", "", nil)
	app := decode[map[string]any](t, body)
	if status != 201 || app["slug"] != "kitchen-test" || app["client_id"] == "" || app["webhook_secret"] == "" {
		t.Fatalf("conversion: %d %s", status, body)
	}
	if status, _ := call(t, "POST", srv.URL+"/app-manifests/"+back.Query().Get("code")+"/conversions", "", nil); status != 404 {
		t.Fatalf("a code converted twice: HTTP %d", status)
	}
	block, _ := pem.Decode([]byte(app["pem"].(string)))
	key, err := x509.ParsePKCS1PrivateKey(block.Bytes)
	if err != nil {
		t.Fatal(err)
	}
	id := int64(app["id"].(float64))

	status, body = call(t, "GET", srv.URL+"/app/installations", signJWT(key, id), nil)
	installs := decode[[]map[string]any](t, body)
	if status != 200 || len(installs) != 1 {
		t.Fatalf("installations: %d %s", status, body)
	}
	inst := int64(installs[0]["id"].(float64))
	status, body = call(t, "POST", fmt.Sprintf("%s/app/installations/%d/access_tokens", srv.URL, inst), signJWT(key, id), nil)
	token := decode[map[string]any](t, body)["token"].(string)
	if status != 201 || !strings.HasPrefix(token, "ghs_") {
		t.Fatalf("installation token: %d %s", status, body)
	}
	status, body = call(t, "GET", srv.URL+"/installation/repositories", token, nil)
	if status != 200 || !strings.Contains(string(body), `"full_name":"acme/widgets"`) {
		t.Fatalf("installation repositories: %d %s", status, body)
	}

	status, body = call(t, "GET", srv.URL+"/orgs/acme/memberships/alice", token, nil)
	if status != 200 || !strings.Contains(string(body), `"state":"active"`) || !strings.Contains(string(body), `"login":"alice"`) {
		t.Fatalf("a member's membership, asked by the installation: %d %s", status, body)
	}
	// An account by its id, which is how a renamed login is found again.
	status, body = call(t, "GET", srv.URL+"/user/1001", token, nil)
	if status != 200 || !strings.Contains(string(body), `"login":"alice"`) {
		t.Fatalf("an account by its id: %d %s", status, body)
	}
	if status, _ := call(t, "GET", srv.URL+"/user/999999", token, nil); status != 404 {
		t.Fatalf("an account nobody has: HTTP %d", status)
	}
	if status, _ := call(t, "GET", srv.URL+"/orgs/acme/memberships/alice", "", nil); status != 403 {
		t.Fatalf("a membership asked by nobody: HTTP %d", status)
	}
	call(t, "POST", srv.URL+"/_mock/membership", "", map[string]any{"login": "alice", "member": false})
	if status, _ := call(t, "GET", srv.URL+"/orgs/acme/memberships/alice", token, nil); status != 404 {
		t.Fatalf("the membership of a person who left: HTTP %d", status)
	}

	// A Box's token: one repository, the permissions asked for, and no more than the App was granted.
	mint := fmt.Sprintf("%s/app/installations/%d/access_tokens", srv.URL, inst)
	status, body = call(t, "POST", mint, signJWT(key, id), map[string]any{
		"repositories": []string{"widgets"}, "permissions": map[string]string{"contents": "read", "issues": "read"}})
	narrowed := decode[map[string]any](t, body)
	if status != 201 || narrowed["repository_selection"] != "selected" ||
		narrowed["permissions"].(map[string]any)["contents"] != "read" {
		t.Fatalf("a narrowed installation token: %d %s", status, body)
	}
	if status, body := call(t, "POST", mint, signJWT(key, id), map[string]any{"permissions": map[string]string{"issues": "write"}}); status != 422 {
		t.Fatalf("a permission the App was not granted: %d %s", status, body)
	}
	if status, body := call(t, "POST", mint, signJWT(key, id), map[string]any{"repositories": []string{"nope"}}); status != 422 {
		t.Fatalf("a repository the installation cannot reach: %d %s", status, body)
	}
	if status, body := call(t, "GET", srv.URL+"/user", narrowed["token"].(string), nil); status != 403 ||
		!strings.Contains(string(body), "Resource not accessible by integration") {
		t.Fatalf("an installation token asked who it is: %d %s", status, body)
	}

	// A token is in GitHub's stateless format, ghs_<app id>_<JWT>: long, with dots in it.
	if parts := strings.Split(token, "."); len(token) < 400 || len(parts) != 3 || !strings.HasPrefix(token, fmt.Sprintf("ghs_%d_", id)) {
		t.Fatalf("an installation token of %d characters is not in the stateless format", len(token))
	}

	// A Box's renewal: a token for one repository by its id, which names the repository in its
	// answer, and what a person may do there, asked with a token for the metadata alone.
	_, body = call(t, "GET", srv.URL+"/installation/repositories", token, nil)
	widgets := int64(decode[map[string]any](t, body)["repositories"].([]any)[0].(map[string]any)["id"].(float64))
	status, body = call(t, "POST", mint, signJWT(key, id), map[string]any{
		"repository_ids": []int64{widgets}, "permissions": map[string]string{"metadata": "read"}})
	asker := decode[map[string]any](t, body)
	if status != 201 {
		t.Fatalf("a token by repository id: %d %s", status, body)
	}
	named := asker["repositories"].([]any)
	if len(named) != 1 || named[0].(map[string]any)["full_name"] != "acme/widgets" || int64(named[0].(map[string]any)["id"].(float64)) != widgets {
		t.Fatalf("the repositories of a token by id: %s", body)
	}
	if status, body := call(t, "POST", mint, signJWT(key, id), map[string]any{"repository_ids": []int64{widgets + 1000}}); status != 422 {
		t.Fatalf("a repository id the installation does not have: %d %s", status, body)
	}
	may := func(login string) (int, string) {
		status, body := call(t, "GET", srv.URL+"/repos/acme/widgets/collaborators/"+login+"/permission", asker["token"].(string), nil)
		if status != 200 {
			return status, ""
		}
		return status, decode[map[string]any](t, body)["permission"].(string)
	}
	call(t, "POST", srv.URL+"/_mock/access", "", map[string]string{"repository": "acme/widgets", "login": "bob", "permission": "write"})
	if _, permission := may("alice"); permission != "admin" {
		t.Fatalf("alice's permission, asked by the installation: %q", permission)
	}
	if _, permission := may("bob"); permission != "write" {
		t.Fatalf("bob's permission: %q", permission)
	}
	call(t, "POST", srv.URL+"/_mock/access", "", map[string]string{"repository": "acme/widgets", "login": "bob", "permission": "read"})
	if _, permission := may("bob"); permission != "read" {
		t.Fatalf("bob's permission after a downgrade: %q", permission)
	}
	call(t, "POST", srv.URL+"/_mock/access", "", map[string]string{"repository": "acme/widgets", "login": "bob", "permission": "none"})
	if status, permission := may("bob"); status != 200 || permission != "none" {
		t.Fatalf("bob's permission after he was removed: %d %q", status, permission)
	}
	if status, _ := may("nobody-has-this-login"); status != 404 {
		t.Fatalf("the permission of a login nobody has: HTTP %d", status)
	}
	// The token for the metadata alone reads nothing else of the repository.
	if status, _ := call(t, "GET", srv.URL+"/repos/acme/widgets/contents/README.md", asker["token"].(string), nil); status != 404 {
		t.Fatalf("a token for the metadata read the contents: HTTP %d", status)
	}
	if status, _ := call(t, "GET", srv.URL+"/repos/acme/widgets/collaborators/alice/permission", "", nil); status == 200 {
		t.Fatalf("a permission asked by nobody was answered")
	}

	other, _ := rsa.GenerateKey(rand.Reader, 2048)
	if status, _ := call(t, "GET", srv.URL+"/app/installations", signJWT(other, id), nil); status != 401 {
		t.Fatalf("a JWT from another key: HTTP %d", status)
	}
}

func signJWT(key *rsa.PrivateKey, appID int64) string {
	enc := func(v any) string { b, _ := json.Marshal(v); return base64.RawURLEncoding.EncodeToString(b) }
	now := time.Now().Unix()
	unsigned := enc(map[string]string{"alg": "RS256", "typ": "JWT"}) + "." + enc(map[string]any{"iss": appID, "iat": now - 60, "exp": now + 540})
	sum := sha256.Sum256([]byte(unsigned))
	sig, _ := rsa.SignPKCS1v15(rand.Reader, key, crypto.SHA256, sum[:])
	return unsigned + "." + base64.RawURLEncoding.EncodeToString(sig)
}

func TestWebhooksAreSignedWithTheAppsSecret(t *testing.T) {
	_, srv := newMock(t)
	type received struct {
		event string
		valid bool
	}
	got := make(chan received, 2)
	var secret string
	hook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		mac := hmac.New(sha256.New, []byte(secret))
		mac.Write(body)
		valid := hmac.Equal([]byte(r.Header.Get("X-Hub-Signature-256")), []byte("sha256="+hex.EncodeToString(mac.Sum(nil))))
		got <- received{r.Header.Get("X-GitHub-Event"), valid}
		if !valid {
			w.WriteHeader(http.StatusUnauthorized)
		}
	}))
	defer hook.Close()

	mf, _ := json.Marshal(map[string]any{"name": "Hooks", "redirect_url": "https://kitchen.test/", "hook_attributes": map[string]string{"url": hook.URL}})
	resp, _ := noRedirect.PostForm(srv.URL+"/organizations/acme/settings/apps/new", url.Values{"manifest": {string(mf)}})
	resp.Body.Close()
	back, _ := url.Parse(resp.Header.Get("Location"))
	_, body := call(t, "POST", srv.URL+"/app-manifests/"+back.Query().Get("code")+"/conversions", "", nil)
	secret = decode[map[string]any](t, body)["webhook_secret"].(string)

	status, body := call(t, "POST", srv.URL+"/_mock/webhooks", "", map[string]any{"event": "pull_request", "action": "opened", "repository": "acme/widgets", "number": 2})
	if status != 200 || decode[Delivery](t, body).Status != 200 {
		t.Fatalf("signed webhook: %d %s", status, body)
	}
	if r := <-got; r.event != "pull_request" || !r.valid {
		t.Fatalf("the receiver got %+v", r)
	}
	status, body = call(t, "POST", srv.URL+"/_mock/webhooks", "", map[string]any{"event": "issues", "action": "closed", "repository": "acme/widgets", "number": 1, "badly_signed": true})
	if status != 200 || decode[Delivery](t, body).Status != 401 {
		t.Fatalf("badly signed webhook: %d %s", status, body)
	}
	if r := <-got; r.valid {
		t.Fatal("a badly signed webhook verified")
	}
	_, body = call(t, "GET", srv.URL+"/_mock/webhooks", "", nil)
	if n := len(decode[[]Delivery](t, body)); n != 2 {
		t.Fatalf("%d deliveries recorded", n)
	}
}

func TestModelAnswersWholeAndStreamed(t *testing.T) {
	_, srv := newMock(t)
	reply := DefaultSeed().Model.Reply
	ask := func(stream bool) *http.Response {
		b, _ := json.Marshal(map[string]any{"model": "claude-test", "max_tokens": 100, "stream": stream,
			"messages": []any{map[string]any{"role": "user", "content": "Summarize the sessions."}}})
		req, _ := http.NewRequest("POST", srv.URL+"/v1/messages", bytes.NewReader(b))
		req.Header.Set("x-api-key", "anything")
		req.Header.Set("anthropic-version", "2023-06-01")
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		return resp
	}
	resp := ask(false)
	var whole struct {
		Content    []struct{ Type, Text string }
		StopReason string `json:"stop_reason"`
	}
	_ = json.NewDecoder(resp.Body).Decode(&whole)
	resp.Body.Close()
	if whole.StopReason != "end_turn" || len(whole.Content) != 1 || whole.Content[0].Text != reply {
		t.Fatalf("whole answer: %+v", whole)
	}

	resp = ask(true)
	var text strings.Builder
	var last string
	scanner := bufio.NewScanner(resp.Body)
	for scanner.Scan() {
		data, ok := strings.CutPrefix(scanner.Text(), "data: ")
		if !ok {
			continue
		}
		var ev struct {
			Type  string
			Delta struct{ Text string }
		}
		_ = json.Unmarshal([]byte(data), &ev)
		last = ev.Type
		if ev.Type == "content_block_delta" {
			text.WriteString(ev.Delta.Text)
		}
	}
	resp.Body.Close()
	if text.String() != reply || last != "message_stop" {
		t.Fatalf("streamed %q, last event %s", text.String(), last)
	}
	_, body := call(t, "GET", srv.URL+"/_mock/model", "", nil)
	if calls := decode[[]ModelCall](t, body); len(calls) != 2 || calls[0].Prompt != "Summarize the sessions." {
		t.Fatalf("model calls: %s", body)
	}
}

func TestBrainRecordsPutPage(t *testing.T) {
	_, srv := newMock(t)
	post := func(session string, msg map[string]any) (*http.Response, map[string]any) {
		b, _ := json.Marshal(msg)
		req, _ := http.NewRequest("POST", srv.URL+"/mcp", bytes.NewReader(b))
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Accept", "application/json, text/event-stream")
		if session != "" {
			req.Header.Set("Mcp-Session-Id", session)
		}
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		var out map[string]any
		_ = json.NewDecoder(resp.Body).Decode(&out)
		return resp, out
	}
	resp, _ := post("", map[string]any{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": map[string]any{"protocolVersion": "2025-06-18"}})
	session := resp.Header.Get("Mcp-Session-Id")
	if session == "" {
		t.Fatal("initialize named no session")
	}
	if resp, _ := post(session, map[string]any{"jsonrpc": "2.0", "method": "notifications/initialized"}); resp.StatusCode != 202 {
		t.Fatalf("notification: HTTP %d", resp.StatusCode)
	}
	_, answer := post(session, map[string]any{"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": map[string]any{
		"name": "put_page", "arguments": map[string]any{"slug": "boxes/acme-widgets-1", "content": "# done", "source_id": "sessions"}}})
	if result, _ := answer["result"].(map[string]any); result == nil || result["isError"] != false {
		t.Fatalf("put_page: %v", answer)
	}
	_, body := call(t, "GET", srv.URL+"/_mock/pages", "", nil)
	if pages := decode[[]Page](t, body); len(pages) != 1 || pages[0].Slug != "boxes/acme-widgets-1" || pages[0].Arguments["source_id"] != "sessions" {
		t.Fatalf("pages: %s", body)
	}
}

// The App installs on a person's account beside the organization (#407): each installation
// says its account's type, and one granted less than the App asks for mints no more.
func TestTheAppInstallsOnAPersonsAccountBesideTheOrganization(t *testing.T) {
	_, srv := newMock(t)
	mf, _ := json.Marshal(map[string]any{
		"name": "Any Owner", "redirect_url": "https://kitchen.test/",
		"default_permissions": map[string]string{"contents": "write", "packages": "read"},
	})
	resp, _ := noRedirect.PostForm(srv.URL+"/organizations/acme/settings/apps/new", url.Values{"manifest": {string(mf)}})
	resp.Body.Close()
	back, _ := url.Parse(resp.Header.Get("Location"))
	_, body := call(t, "POST", srv.URL+"/app-manifests/"+back.Query().Get("code")+"/conversions", "", nil)
	app := decode[map[string]any](t, body)
	block, _ := pem.Decode([]byte(app["pem"].(string)))
	key, _ := x509.ParsePKCS1PrivateKey(block.Bytes)
	jwt := signJWT(key, int64(app["id"].(float64)))

	status, body := call(t, "POST", srv.URL+"/_mock/installations", "", map[string]any{
		"account": "alice", "permissions": map[string]string{"contents": "write"},
	})
	installed := decode[map[string]any](t, body)
	if status != 200 || installed["account"] != "alice" || installed["type"] != "User" {
		t.Fatalf("install on alice: %d %s", status, body)
	}
	if status, again := call(t, "POST", srv.URL+"/_mock/installations", "", map[string]any{"account": "alice"}); status != 200 ||
		decode[map[string]any](t, again)["id"] != installed["id"] {
		t.Fatalf("installing again on alice is another installation: %d %s", status, again)
	}
	call(t, "POST", srv.URL+"/_mock/installations", "", map[string]any{"account": "alice", "permissions": map[string]string{"contents": "write"}})

	status, body = call(t, "GET", srv.URL+"/app/installations", jwt, nil)
	types := map[string]string{}
	for _, inst := range decode[[]map[string]any](t, body) {
		account := inst["account"].(map[string]any)
		types[account["login"].(string)] = account["type"].(string)
	}
	if status != 200 || types["acme"] != "Organization" || types["alice"] != "User" || len(types) != 2 {
		t.Fatalf("installations: %d %v", status, types)
	}
	if status, _ := call(t, "POST", fmt.Sprintf("%s/app/installations/%v/access_tokens", srv.URL, installed["id"]), jwt,
		map[string]any{"permissions": map[string]string{"packages": "read"}}); status != 422 {
		t.Fatalf("a permission alice's installation did not grant was minted: HTTP %d", status)
	}

	alice := signIn(t, srv.URL, "alice")
	for login, want := range map[string]string{"acme": "Organization", "alice": "User"} {
		status, body := call(t, "GET", srv.URL+"/users/"+login, alice.AccessToken, nil)
		if status != 200 || decode[map[string]any](t, body)["type"] != want {
			t.Errorf("/users/%s: %d %s", login, status, body)
		}
	}
}

func TestWebhooksTellOfInstallationsAndWhenAnIssueChanged(t *testing.T) {
	_, srv := newMock(t)
	got := make(chan map[string]any, 4)
	hook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var payload map[string]any
		_ = json.NewDecoder(r.Body).Decode(&payload)
		payload["event"] = r.Header.Get("X-GitHub-Event")
		got <- payload
	}))
	defer hook.Close()
	mf, _ := json.Marshal(map[string]any{"name": "Hooks", "redirect_url": "https://kitchen.test/", "hook_attributes": map[string]string{"url": hook.URL}})
	resp, _ := noRedirect.PostForm(srv.URL+"/organizations/acme/settings/apps/new", url.Values{"manifest": {string(mf)}})
	resp.Body.Close()

	send := func(req map[string]any) map[string]any {
		t.Helper()
		if status, body := call(t, "POST", srv.URL+"/_mock/webhooks", "", req); status != 200 {
			t.Fatalf("%v: %d %s", req, status, body)
		}
		return <-got
	}
	created := send(map[string]any{"event": "installation", "action": "created", "repositories": []string{"acme/widgets"}})
	installation, _ := created["installation"].(map[string]any)
	account, _ := installation["account"].(map[string]any)
	repositories, _ := created["repositories"].([]any)
	if created["event"] != "installation" || account["login"] != "acme" || installation["repository_selection"] != "selected" ||
		installation["suspended_at"] != nil || len(repositories) != 1 || repositories[0].(map[string]any)["full_name"] != "acme/widgets" {
		t.Errorf("installation created: %v", created)
	}
	if suspended := send(map[string]any{"event": "installation", "action": "suspend"}); suspended["installation"].(map[string]any)["suspended_at"] == nil {
		t.Errorf("installation suspend names no time: %v", suspended)
	}
	removed := send(map[string]any{"event": "installation_repositories", "action": "removed", "repositories": []string{"acme/widgets"}})
	if gone, _ := removed["repositories_removed"].([]any); len(gone) != 1 || len(removed["repositories_added"].([]any)) != 0 {
		t.Errorf("installation_repositories removed: %v", removed)
	}
	opened := send(map[string]any{"event": "issues", "action": "opened", "repository": "acme/widgets", "number": 1})
	if at, _ := opened["issue"].(map[string]any)["updated_at"].(string); at == "" {
		t.Errorf("an issue event names no updated_at: %v", opened["issue"])
	}
}

func TestBrainAndModelFailOnDemand(t *testing.T) {
	_, srv := newMock(t)
	status := func(path, body string) int {
		resp, err := http.Post(srv.URL+path, "application/json", strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		return resp.StatusCode
	}
	initialize := `{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}`
	message := `{"model":"m","max_tokens":1,"messages":[{"role":"user","content":"hi"}]}`
	for _, c := range []struct{ control, path, body string }{{"/_mock/brain", "/mcp", initialize}, {"/_mock/model", "/v1/messages", message}} {
		if got := status(c.control, `{"fail": 503}`); got != 200 {
			t.Fatalf("%s: HTTP %d", c.control, got)
		}
		if got := status(c.path, c.body); got != 503 {
			t.Errorf("%s told to fail: HTTP %d, want 503", c.path, got)
		}
		if got := status(c.control, `{"fail": 0}`); got != 200 {
			t.Fatalf("%s: HTTP %d", c.control, got)
		}
		if got := status(c.path, c.body); got != 200 {
			t.Errorf("%s after the failure was turned off: HTTP %d", c.path, got)
		}
		if got := status(c.control, `{"fail": 200}`); got != 400 {
			t.Errorf("%s with a status that is no failure: HTTP %d, want 400", c.control, got)
		}
	}
}

func TestOnePortServesTLSAndPlainHTTP(t *testing.T) {
	m, _ := newMock(t)
	cert, ca, err := Certificates(t.TempDir(), []string{"localhost", "127.0.0.1"})
	if err != nil {
		t.Fatal(err)
	}
	m.SetCA(ca)
	ln, _ := net.Listen("tcp", "127.0.0.1:0")
	dual := DualListener(ln, &tls.Config{Certificates: []tls.Certificate{cert}})
	srv := &http.Server{Handler: m}
	go func() { _ = srv.Serve(dual) }()
	defer srv.Close()

	pool := x509.NewCertPool()
	pool.AppendCertsFromPEM(ca)
	secure := &http.Client{Transport: &http.Transport{TLSClientConfig: &tls.Config{RootCAs: pool}}}
	port := ln.Addr().(*net.TCPAddr).Port
	for _, c := range []struct {
		client *http.Client
		url    string
	}{{secure, fmt.Sprintf("https://localhost:%d/_mock/ca.pem", port)}, {http.DefaultClient, fmt.Sprintf("http://127.0.0.1:%d/_mock/ca.pem", port)}} {
		resp, err := c.client.Get(c.url)
		if err != nil {
			t.Fatalf("%s: %v", c.url, err)
		}
		body, _ := io.ReadAll(resp.Body)
		resp.Body.Close()
		if !bytes.Equal(body, ca) {
			t.Fatalf("%s served %q", c.url, body)
		}
	}
}

func TestJotIdentity(t *testing.T) {
	_, server := newMock(t)
	for token, id := range map[string]string{"example-jot-value-388": "alice-jot", "alice-mcp-415": "alice-jot", "bob-mcp-415": "bob-jot"} {
		status, body := call(t, "POST", server.URL+"/_api/auth/automation-token", "", map[string]string{"token": token})
		var answer map[string]string
		if status != 200 || json.Unmarshal(body, &answer) != nil {
			t.Fatalf("exchange: %d %s", status, body)
		}
		status, body = call(t, "GET", server.URL+"/_api/whoami", answer["access_token"], nil)
		if status != 200 || json.Unmarshal(body, &answer) != nil || answer["id"] != id {
			t.Fatalf("whoami: %d %s", status, body)
		}
	}
}

func TestARepositorySeededAsAForkNamesItsParent(t *testing.T) {
	requireGit(t)
	seed := DefaultSeed()
	seed.Repositories = append(seed.Repositories, SeedRepo{
		FullName: "alice/widgets", ForkOf: "acme/widgets",
		Branches: []SeedBranch{{Name: "main", Files: map[string]string{"README.md": "# widgets\n"}}},
		Access:   map[string]string{"alice": "admin"},
	})
	m, err := New(Config{Seed: seed, DataDir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	srv := httptest.NewServer(m)
	t.Cleanup(srv.Close)
	alice := signIn(t, srv.URL, "")

	status, body := call(t, "GET", srv.URL+"/repos/alice/widgets", alice.AccessToken, nil)
	fork := decode[map[string]any](t, body)
	parent, _ := fork["parent"].(map[string]any)
	source, _ := fork["source"].(map[string]any)
	if status != 200 || fork["fork"] != true || parent["full_name"] != "acme/widgets" || source["full_name"] != "acme/widgets" {
		t.Fatalf("a fork: %d %s", status, body)
	}
	_, body = call(t, "GET", srv.URL+"/repos/acme/widgets", alice.AccessToken, nil)
	if upstream := decode[map[string]any](t, body); upstream["fork"] != false || upstream["parent"] != nil {
		t.Fatalf("the upstream: %s", body)
	}

	seed.Repositories[len(seed.Repositories)-1].ForkOf = "widgets"
	if err := seed.validate(); err == nil {
		t.Fatal("a fork_of that is not owner/name was accepted")
	}
}

// Keep this (#613): an empty repository, as GitHub makes one without a README, is found by its id,
// answers 409 for its refs until a push makes the first ones, and takes that push.
func TestAnEmptyRepositoryIsFoundByIDAndTakesItsFirstPush(t *testing.T) {
	requireGit(t)
	seed := DefaultSeed()
	seed.Repositories = append(seed.Repositories, SeedRepo{FullName: "acme/kept", Empty: true, Access: map[string]string{"alice": "admin"}})
	m, err := New(Config{Seed: seed, DataDir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	srv := httptest.NewServer(m)
	t.Cleanup(srv.Close)
	alice, mallory := signIn(t, srv.URL, "alice"), signIn(t, srv.URL, "mallory")

	_, body := call(t, "GET", srv.URL+"/api/v3/repos/acme/kept", alice.AccessToken, nil)
	repo := decode[map[string]any](t, body)
	id := fmt.Sprint(int64(repo["id"].(float64)))
	status, body := call(t, "GET", srv.URL+"/api/v3/repositories/"+id, alice.AccessToken, nil)
	if byID := decode[map[string]any](t, body); status != 200 || byID["full_name"] != "acme/kept" || byID["private"] != true {
		t.Fatalf("GET /repositories/%s: %d %s", id, status, body)
	}
	if status, _ := call(t, "GET", srv.URL+"/api/v3/repositories/"+id, mallory.AccessToken, nil); status != 404 {
		t.Fatalf("mallory found the repository by its id: %d", status)
	}
	if status, body := call(t, "GET", srv.URL+"/api/v3/repos/acme/kept/git/matching-refs/heads", alice.AccessToken, nil); status != 409 {
		t.Fatalf("an empty repository's refs: %d %s, want 409", status, body)
	}

	work := t.TempDir()
	for _, args := range [][]string{{"init", "-q", "-b", "main"}, {"commit", "-q", "--allow-empty", "-m", "first"}, {"tag", "v1"}} {
		if out, err := git(t, work, args...); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	u, _ := url.Parse(srv.URL + "/acme/kept.git")
	u.User = url.UserPassword("x-access-token", alice.AccessToken)
	if out, err := git(t, work, "push", "-q", "--atomic", u.String(), "refs/heads/main", "refs/tags/v1"); err != nil {
		t.Fatalf("the first push into an empty repository: %v: %s", err, out)
	}
	head, _ := git(t, work, "rev-parse", "HEAD")

	_, body = call(t, "GET", srv.URL+"/api/v3/repos/acme/kept/git/matching-refs/heads", alice.AccessToken, nil)
	heads := decode[[]map[string]any](t, body)
	if len(heads) != 1 || heads[0]["ref"] != "refs/heads/main" || heads[0]["object"].(map[string]any)["sha"] != head {
		t.Fatalf("heads after the push: %s", body)
	}
	_, body = call(t, "GET", srv.URL+"/api/v3/repos/acme/kept/git/matching-refs/tags", alice.AccessToken, nil)
	if tags := decode[[]map[string]any](t, body); len(tags) != 1 || tags[0]["ref"] != "refs/tags/v1" {
		t.Fatalf("tags after the push: %s", body)
	}
}

func TestASeedRepositoryIsEmptyExactlyWhenItHasNoBranches(t *testing.T) {
	seed := DefaultSeed()
	seed.Repositories[0].Empty = true
	if err := seed.validate(); err == nil {
		t.Fatal("a repository marked empty with branches was accepted")
	}
	seed = DefaultSeed()
	seed.Repositories[0].Branches = nil
	if err := seed.validate(); err == nil {
		t.Fatal("a repository with no branches and not marked empty was accepted")
	}
}
