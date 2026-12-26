package cli

import (
	"context"
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"slices"
	"sort"
	"strings"
	"testing"

	"github.com/spf13/cobra"
	"github.com/spf13/pflag"
)

func (r *kitchenRun) client() kitchenClient {
	r.t.Helper()
	client, err := kitchenFor(context.Background(), r.config)
	if err != nil {
		r.t.Fatal(err)
	}
	return client
}

func TestKitchenCallSignsInOnFirstUseAndNeedsNoTenantAccess(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/me", func(fakeKitchenCall) (int, any) {
		return 200, map[string]string{"login": "alice"}
	})
	run := newKitchenRun(t, kitchen)

	var me struct{ Login string }
	status, err := run.client().call(context.Background(), http.MethodGet, "/api/cli/me", nil, &me)

	if err != nil || status != 200 || me.Login != "alice" {
		t.Fatalf("call: %d %v %+v", status, err, me)
	}
	if len(run.opened) != 1 || len(kitchen.signIns) != 1 {
		t.Fatalf("sign-ins: opened %v, started %v", run.opened, kitchen.signIns)
	}
	if _, err := run.client().call(context.Background(), http.MethodGet, "/api/cli/me", nil, &me); err != nil || len(run.opened) != 1 {
		t.Fatalf("the second call signed in again: %v, opened %v", err, run.opened)
	}
}

func TestKitchenCallRenewsTheGrantOn428AndAsksAgainOnce(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/boxes", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]string{"view": call.Query.Get("view")}
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	var boxes struct{ View string }
	_, err := run.client().call(context.Background(), http.MethodGet, "/api/cli/boxes?view=others", nil, &boxes)

	if err != nil || boxes.View != "others" {
		t.Fatalf("call: %v %+v", err, boxes)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token {
		t.Fatalf("the renewal did not present the token it renews: %v", kitchen.signIns)
	}
	if len(kitchen.calls) != 1 || kitchen.minted != 1 {
		t.Fatalf("answered calls %v, tokens minted %d; want one answered call with the same token", kitchen.calls, kitchen.minted)
	}
	if got := readKitchenToken(kitchenTokenPath(run.config), kitchen.server.URL); got != token {
		t.Fatalf("sc holds %q after the renewal, want %q", got, token)
	}
}

func TestKitchenCallSignsInAgainOn401(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/me", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]string{"token": call.Token}
	})
	run := newKitchenRun(t, kitchen)
	revoked := run.signedIn()
	delete(kitchen.tokens, revoked)

	var me struct{ Token string }
	_, err := run.client().call(context.Background(), http.MethodGet, "/api/cli/me", nil, &me)

	if err != nil || me.Token == "" || me.Token == revoked {
		t.Fatalf("call: %v, answered for token %q", err, me.Token)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" {
		t.Fatalf("want one new sign-in, got %v", kitchen.signIns)
	}
}

func TestKitchenCallGivesUpOnAKitchenThatKeepsAsking(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/boxes", func(fakeKitchenCall) (int, any) {
		return 428, map[string]string{"error": "github_token_needed"}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, err := run.client().call(context.Background(), http.MethodGet, "/api/cli/boxes", nil, nil)

	if err == nil || !strings.Contains(err.Error(), "sc kitchen sign-out") || len(kitchen.signIns) != 3 {
		t.Fatalf("err = %v after %d renewals", err, len(kitchen.signIns))
	}
}

func TestKitchenCallHandsBackARefusalWithWhatItCarries(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("POST", "/cli/boxes/{box}/stop", func(call fakeKitchenCall) (int, any) {
		return 409, map[string]any{"error": call.Params["box"] + " has an unfinished job already.", "job": 7, "kind": "delete"}
	})
	kitchen.handle("PUT", "/cli/cleanup/mode", func(call fakeKitchenCall) (int, any) {
		return 422, map[string]any{"error": "There is no mode " + call.Body["mode"].(string) + ".", "field": "mode"}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	status, err := run.client().call(context.Background(), http.MethodPost, "/api/cli/boxes/alice-kitchen-12/stop", nil, nil)
	var refusal *kitchenError
	if status != 409 || !errors.As(err, &refusal) || refusal.busy == nil {
		t.Fatalf("stop: %d %v", status, err)
	}
	if *refusal.busy != (kitchenJobRef{Job: 7, Kind: "delete", Machine: "alice-kitchen-12"}) {
		t.Fatalf("busy job = %+v", *refusal.busy)
	}

	status, err = run.client().call(context.Background(), http.MethodPut, "/api/cli/cleanup/mode", map[string]string{"mode": "loud"}, nil)
	if status != 422 || !errors.As(err, &refusal) || refusal.field != "mode" || refusal.message != "There is no mode loud." {
		t.Fatalf("set-mode: %d %v", status, err)
	}
}

func TestKitchenCallSendsAPostOnceWhenTheKitchenFails(t *testing.T) {
	kitchen := newFakeKitchen(t)
	posts := 0
	kitchen.handle("POST", "/cli/cleanup/runs", func(fakeKitchenCall) (int, any) {
		posts++
		return 500, map[string]string{"message": "Server Error"}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	status, err := run.client().call(context.Background(), http.MethodPost, "/api/cli/cleanup/runs", nil, nil)

	if status != 500 || err == nil || posts != 1 {
		t.Fatalf("status %d, err %v, sent %d times", status, err, posts)
	}
}

func TestKitchenFollowSpeaksOfTheJobsKind(t *testing.T) {
	for kind, want := range map[string][]string{
		"launch": {"Launching Box alice-kitchen-12.", "Box alice-kitchen-12 is ready."},
		"stop":   {"Stopping Box alice-kitchen-12.", "Box alice-kitchen-12 is stopped."},
		"delete": {"Deleting Box alice-kitchen-12.", "Box alice-kitchen-12 is deleted."},
	} {
		kitchen := newFakeKitchen(t)
		kitchen.handle("GET", "/cli/jobs/{job}", func(call fakeKitchenCall) (int, any) {
			job := map[string]any{"id": 9, "kind": kind, "machine": "alice-kitchen-12", "state": "done", "exit": 0,
				"phases": []map[string]any{{"n": 1, "name": "check", "outcome": "done"}}, "lines": []map[string]any{}}
			if call.Query.Get("after") == "0" {
				job["state"] = "running"
				job["lines"] = []map[string]any{{"id": 4, "phase": 1, "text": "work all pushed"}}
			}
			return 200, job
		})
		run := newKitchenRun(t, kitchen)
		run.signedIn()

		job, err := run.client().follow(context.Background(), kitchenJobRef{Job: 9, Kind: kind, Machine: "alice-kitchen-12"})

		if err != nil || job.ID != 9 || job.Kind != kind || job.State != "done" || len(job.Lines) != 0 {
			t.Fatalf("%s: %v %+v", kind, err, job)
		}
		out := run.config.stderr.(interface{ String() string }).String()
		for _, line := range append(want, "== 1. check", "work all pushed") {
			if !strings.Contains(out, line) {
				t.Fatalf("%s: progress lacks %q:\n%s", kind, line, out)
			}
		}
	}
}

func TestKitchenFollowReportsAFailedJobByItsKind(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/jobs/{job}", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"id": 9, "kind": "stop", "state": "failed", "failure": "the Box did not answer", "lines": []map[string]any{}}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, err := run.client().follow(context.Background(), kitchenJobRef{Job: 9, Kind: "stop", Machine: "alice-kitchen-12"})

	if err == nil || !strings.Contains(err.Error(), "the stop of Box alice-kitchen-12 failed: the Box did not answer") || !strings.Contains(err.Error(), "/jobs/9") {
		t.Fatalf("err = %v", err)
	}
}

func TestKitchenDownloadStreamsToTheNamedFileOrTheKitchensName(t *testing.T) {
	kitchen := newFakeKitchen(t)
	archive := []byte(strings.Repeat("zstd bytes ", 1000))
	kitchen.handleNeedingGitHub("GET", "/cli/archives/{archive}/download", func(fakeKitchenCall) (int, any) {
		return 200, fakeKitchenFile{Name: "../../alice-kitchen-12.tar.zst", Data: archive}
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)
	dir := t.TempDir()
	t.Chdir(dir)

	named, err := run.client().download(context.Background(), "/api/cli/archives/3/download", filepath.Join(dir, "mine.tar.zst"), io.Discard)
	if err != nil || named != filepath.Join(dir, "mine.tar.zst") {
		t.Fatalf("download to a named file: %q %v", named, err)
	}
	unnamed, err := run.client().download(context.Background(), "/api/cli/archives/3/download", "", io.Discard)
	if err != nil || unnamed != "alice-kitchen-12.tar.zst" {
		t.Fatalf("download to the Kitchen's name: %q %v", unnamed, err)
	}
	for _, file := range []string{named, filepath.Join(dir, unnamed)} {
		if got, err := os.ReadFile(file); err != nil || string(got) != string(archive) {
			t.Fatalf("%s holds %d bytes, want %d: %v", file, len(got), len(archive), err)
		}
	}
	if len(kitchen.signIns) != 1 {
		t.Fatalf("the 428 was renewed %d times, want once", len(kitchen.signIns))
	}
	if _, err := run.client().download(context.Background(), "/api/cli/archives/3/download", "", io.Discard); err == nil || !strings.Contains(err.Error(), "exists already") {
		t.Fatalf("a second download to the Kitchen's name replaced the file: %v", err)
	}
	for header, want := range map[string]string{`attachment; filename=".bashrc"`: "", `attachment; filename="../.."`: "", `attachment; filename="a/b.tar.zst"`: "b.tar.zst", "": ""} {
		if got := attachmentName(header); got != want {
			t.Errorf("attachmentName(%q) = %q, want %q", header, got, want)
		}
	}
}

func TestKitchenDownloadLeavesNoFileWhenTheKitchenRefuses(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/archives/{archive}/download", func(fakeKitchenCall) (int, any) {
		return 404, map[string]string{"error": "There is no such thing, or you may not see it."}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	dir := t.TempDir()

	_, err := run.client().download(context.Background(), "/api/cli/archives/3/download", filepath.Join(dir, "mine.tar.zst"), io.Discard)

	var refusal *kitchenError
	if !errors.As(err, &refusal) || refusal.status != 404 {
		t.Fatalf("err = %v", err)
	}
	if left, _ := os.ReadDir(dir); len(left) != 0 {
		t.Fatalf("a refused download left %v", left)
	}
}

func TestKitchenForSaysWhenTheInstallHasNoKitchen(t *testing.T) {
	run := newConnectTargetRun(t, nil)

	_, err := kitchenFor(context.Background(), run.config)

	if err == nil || !strings.Contains(err.Error(), "no Kitchen") {
		t.Fatalf("err = %v", err)
	}
}

// The tree of issue #302: every command with its flags, as the issue writes
// them. `sc box archive download` has --force beyond the issue; see
// implementation-notes.md.
var kitchenCommandTree = map[string][]string{
	"update-jot-login":     {"expires-in", "status", "remove"},
	"box list":             {"others", "deleted"},
	"box show":             {},
	"box log":              {"follow"},
	"box launch":           {"detach", "message", "title", "model", "new", "link-to", "yes"},
	"box stop":             {"detach"},
	"box delete":           {"yes", "detach"},
	"box pair":             {"qr"},
	"box changes":          {"changelog"},
	"box history":          {},
	"box session list":     {},
	"box session show":     {"agent", "follow", "from"},
	"box archive show":     {},
	"box archive session":  {"agent"},
	"box archive download": {"file", "force"},

	"kitchen status":           {},
	"kitchen mcp connect":      {"expires-in", "yes"},
	"kitchen mcp status":       {},
	"kitchen mcp disconnect":   {},
	"kitchen sign-in":          {},
	"kitchen sign-out":         {},
	"kitchen token list":       {"login", "all"},
	"kitchen token revoke":     {"login", "yes"},
	"kitchen job list":         {},
	"kitchen job show":         {"follow"},
	"kitchen secret list":      {"repo"},
	"kitchen secret set":       {"repo", "from-file"},
	"kitchen secret unset":     {"repo", "yes"},
	"kitchen cleanup show":     {},
	"kitchen cleanup set-mode": {"yes"},
	"kitchen cleanup run":      {"yes"},
	"kitchen github-app":       {},
	"kitchen image rebuild":    {},
	"kitchen tools":            {"others"},
}

// builtKitchenTree walks the Kitchen commands and returns each command
// that runs, by its path, with its own flags. It fails on a hidden command
// and on two commands of one group with the same name.
func builtKitchenTree(t *testing.T) map[string][]string {
	t.Helper()
	root := NewRootCommand(commandConfig{name: "sc"})
	built := map[string][]string{}
	var walk func(command *cobra.Command)
	walk = func(command *cobra.Command) {
		path := strings.TrimPrefix(command.CommandPath(), "sc ")
		if command.Hidden {
			t.Errorf("sc %s is hidden", path)
		}
		names := map[string]bool{}
		for _, child := range command.Commands() {
			if names[child.Name()] {
				t.Errorf("sc %s has two commands named %s", path, child.Name())
			}
			names[child.Name()] = true
			walk(child)
		}
		if len(command.Commands()) > 0 {
			return
		}
		flags := []string{}
		command.LocalNonPersistentFlags().VisitAll(func(flag *pflag.Flag) {
			if flag.Hidden {
				t.Errorf("sc %s hides --%s", path, flag.Name)
			}
			flags = append(flags, flag.Name)
		})
		sort.Strings(flags)
		built[path] = flags
	}
	for _, group := range []string{"box", "kitchen", "update-jot-login"} {
		command, _, err := root.Find([]string{group})
		if err != nil || command.Name() != group {
			t.Fatalf("sc %s is not wired: %v", group, err)
		}
		walk(command)
	}
	return built
}

func TestTheKitchenCommandTreeIsTheIssuesTree(t *testing.T) {
	want := map[string][]string{}
	for path, flags := range kitchenCommandTree {
		sorted := append([]string{}, flags...)
		sort.Strings(sorted)
		want[path] = sorted
	}

	if built := builtKitchenTree(t); !reflect.DeepEqual(built, want) {
		t.Errorf("the built tree is not the issue's.\nbuilt: %v\nwant:  %v", built, want)
	}
}

// Help prints what the tree holds: each command of a group once.
func TestKitchenHelpListsEveryCommandOnce(t *testing.T) {
	groups := map[string][]string{}
	for path := range kitchenCommandTree {
		words := strings.Fields(path)
		for depth := 1; depth < len(words); depth++ {
			group := strings.Join(words[:depth], " ")
			if !slices.Contains(groups[group], words[depth]) {
				groups[group] = append(groups[group], words[depth])
			}
		}
	}
	for group, names := range groups {
		help, err := executeForTestWithConfig(t, commandConfig{}, append(strings.Fields(group), "--help")...)
		if err != nil {
			t.Fatal(err)
		}
		_, listed, _ := strings.Cut(help, "Available Commands:")
		listed, _, _ = strings.Cut(listed, "\n\n")
		for _, name := range names {
			if count := len(regexp.MustCompile(`(?m)^  `+regexp.QuoteMeta(name)+` `).FindAllString(listed, -1)); count != 1 {
				t.Errorf("sc %s --help lists %s %d times:\n%s", group, name, count, help)
			}
		}
		if lines := strings.Count(strings.TrimSpace(listed), "\n") + 1; lines != len(names) {
			t.Errorf("sc %s --help lists %d commands, the issue has %d:\n%s", group, lines, len(names), help)
		}
	}
}

func TestKitchenDownloadFollowsNoRedirectWithTheToken(t *testing.T) {
	var elsewhere []string
	kitchen := newFakeKitchen(t)
	inner := kitchen.server.Config.Handler
	kitchen.server.Config.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/api/cli/archives/3/download":
			http.Redirect(w, r, "/elsewhere", http.StatusFound)
		case "/elsewhere":
			elsewhere = append(elsewhere, r.Header.Get("Authorization"))
		default:
			inner.ServeHTTP(w, r)
		}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	dir := t.TempDir()

	_, err := run.client().download(context.Background(), "/api/cli/archives/3/download", filepath.Join(dir, "mine.tar.zst"), io.Discard)

	if err == nil || !strings.Contains(err.Error(), "302") || len(elsewhere) != 0 {
		t.Fatalf("err = %v, requests that followed the redirect: %v", err, elsewhere)
	}
	if left, _ := os.ReadDir(dir); len(left) != 0 {
		t.Fatalf("a redirect left %v", left)
	}
}
