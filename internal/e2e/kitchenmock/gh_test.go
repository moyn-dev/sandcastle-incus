package kitchenmock

import (
	"crypto/tls"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// ghEnv starts the mock on localhost:443 with TLS and returns the environment a Box needs to
// use it with gh and git, as README.md describes.
func ghEnv(t *testing.T) ([]string, string) {
	t.Helper()
	t.Setenv("PATH", withoutBoxWrappers(os.Getenv("PATH")))
	if _, err := exec.LookPath("gh"); err != nil {
		t.Skip("gh is not on PATH")
	}
	if os.Getenv("KITCHENMOCK_NETNS") != "1" {
		t.Skip("gh needs the mock on port 443, and this machine gives the test no network namespace (unshare -rn)")
	}
	m, _ := newMock(t)
	dir := t.TempDir()
	cert, ca, err := Certificates(filepath.Join(dir, "tls"), []string{"localhost", "127.0.0.1"})
	if err != nil {
		t.Fatal(err)
	}
	m.SetCA(ca)
	ln, err := net.Listen("tcp", "127.0.0.1:443")
	if err != nil {
		t.Fatal(err)
	}
	srv := &http.Server{Handler: m}
	go func() { _ = srv.Serve(DualListener(ln, &tls.Config{Certificates: []tls.Certificate{cert}})) }()
	t.Cleanup(func() { srv.Close() })

	token := signIn(t, "http://127.0.0.1:443", "alice").AccessToken
	home := filepath.Join(dir, "home")
	caFile := filepath.Join(dir, "tls", "ca.pem")
	env := append(os.Environ(),
		"HOME="+home, "GH_CONFIG_DIR="+filepath.Join(home, "gh"), "XDG_CONFIG_HOME="+filepath.Join(home, ".config"),
		"GH_HOST=localhost", "GH_ENTERPRISE_TOKEN="+token, "GH_PROMPT_DISABLED=1", "GH_NO_UPDATE_NOTIFIER=1",
		"SSL_CERT_FILE="+caFile, "GIT_SSL_CAINFO="+caFile, "GIT_TERMINAL_PROMPT=0", "GIT_CONFIG_NOSYSTEM=1",
		"GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@example.com", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@example.com",
	)
	env = withoutVars(env, "GH_TOKEN", "GITHUB_TOKEN", "GIT_CONFIG_GLOBAL")
	if err := os.MkdirAll(home, 0o700); err != nil {
		t.Fatal(err)
	}
	return env, home
}

// withoutBoxWrappers drops the Kitchen Box's wrapper directories (~/.kitchen-setup/box/bin) from a PATH. The
// Box's gh wrapper needs $HOME/.kitchen-setup, which the tests' scratch HOME lacks (#496); the tests must reach
// the real gh, both directly and through git's credential helper.
func withoutBoxWrappers(path string) string {
	var kept []string
	for _, dir := range filepath.SplitList(path) {
		if !strings.Contains(filepath.ToSlash(dir), "/.kitchen-setup/") {
			kept = append(kept, dir)
		}
	}
	return strings.Join(kept, string(os.PathListSeparator))
}

func withoutVars(env []string, names ...string) []string {
	out := env[:0:0]
	for _, kv := range env {
		name, _, _ := strings.Cut(kv, "=")
		drop := false
		for _, n := range names {
			drop = drop || name == n
		}
		if !drop {
			out = append(out, kv)
		}
	}
	return out
}

func run(t *testing.T, env []string, dir, name string, args ...string) string {
	t.Helper()
	cmd := exec.Command(name, args...)
	cmd.Dir, cmd.Env = dir, env
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("%s %s: %v\n%s", name, strings.Join(args, " "), err, out)
	}
	return strings.TrimSpace(string(out))
}

// TestBoxCommandsWithGh runs what a Box runs: gh api user, gh repo clone, gh pr view, gh pr
// checkout, and git push through gh's credential helper.
func TestBoxCommandsWithGh(t *testing.T) {
	env, home := ghEnv(t)

	if got := run(t, env, home, "gh", "api", "user", "--jq", `"\(.id)+\(.login)@users.noreply.github.com"`); !strings.HasSuffix(got, "+alice@users.noreply.github.com") {
		t.Fatalf("gh api user: %q", got)
	}
	run(t, env, home, "git", "config", "--global", "credential.https://localhost.helper", "!gh auth git-credential")
	run(t, env, home, "gh", "repo", "clone", "acme/widgets", "widgets")
	work := filepath.Join(home, "widgets")

	if got := run(t, env, work, "gh", "pr", "view", "2", "--json", "isCrossRepository", "--jq", ".isCrossRepository"); got != "false" {
		t.Fatalf("gh pr view: %q", got)
	}
	run(t, env, work, "gh", "pr", "checkout", "2")
	if got := run(t, env, work, "git", "rev-parse", "--abbrev-ref", "HEAD"); got != "feature/better" {
		t.Fatalf("after gh pr checkout: on %q", got)
	}

	run(t, env, work, "git", "switch", "-q", "-c", "issues/1", "origin/HEAD")
	if err := os.WriteFile(filepath.Join(work, "fix.txt"), []byte("fixed\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	run(t, env, work, "git", "add", "fix.txt")
	run(t, env, work, "git", "commit", "-qm", "fix")
	run(t, env, work, "git", "push", "-q", "origin", "issues/1")
	head := run(t, env, work, "git", "rev-parse", "HEAD")
	if got := run(t, env, work, "git", "ls-remote", "origin", "refs/heads/issues/1"); !strings.HasPrefix(got, head) {
		t.Fatalf("the pushed branch reads back as %q, want %s", got, head)
	}
}

func TestGhSeesNoRepositoryWithoutAccess(t *testing.T) {
	env, home := ghEnv(t)
	resp, err := http.Post("http://127.0.0.1:443/_mock/access", "application/json",
		strings.NewReader(`{"repository":"acme/widgets","login":"alice","permission":"none"}`))
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	cmd := exec.Command("gh", "repo", "clone", "acme/widgets", "widgets")
	cmd.Dir, cmd.Env = home, env
	out, err := cmd.CombinedOutput()
	if err == nil || !strings.Contains(string(out), "Could not resolve to a Repository") {
		t.Fatalf("gh repo clone without access: %v: %s", err, out)
	}
}
