package cli

import (
	"context"
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/spf13/cobra"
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

	named, err := run.client().download(context.Background(), "/api/cli/archives/3/download", filepath.Join(dir, "mine.tar.zst"))
	if err != nil || named != filepath.Join(dir, "mine.tar.zst") {
		t.Fatalf("download to a named file: %q %v", named, err)
	}
	unnamed, err := run.client().download(context.Background(), "/api/cli/archives/3/download", "")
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
	if _, err := run.client().download(context.Background(), "/api/cli/archives/3/download", ""); err == nil || !strings.Contains(err.Error(), "exists already") {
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

	_, err := run.client().download(context.Background(), "/api/cli/archives/3/download", filepath.Join(dir, "mine.tar.zst"))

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

// The tree of #302. A slice makes its commands visible by building them; the
// wiring in box.go and kitchen_user.go already holds every one.
var kitchenCommandTree = []string{
	"box list", "box show", "box log", "box launch", "box stop", "box delete", "box pair",
	"box session list", "box session show",
	"box archive show", "box archive session", "box archive download",
	"kitchen status", "kitchen sign-in", "kitchen sign-out",
	"kitchen job list", "kitchen job show",
	"kitchen secret list", "kitchen secret set", "kitchen secret unset",
	"kitchen cleanup show", "kitchen cleanup set-mode", "kitchen cleanup run",
	"kitchen github-app",
}

func TestEveryCommandOfTheKitchenTreeIsWired(t *testing.T) {
	root := NewRootCommand(commandConfig{name: "sc"})
	for _, path := range kitchenCommandTree {
		command, rest, err := root.Find(strings.Fields(path))
		if err != nil || len(rest) != 0 || command.CommandPath() != "sc "+path {
			t.Errorf("sc %s is not wired: found %q, rest %v, err %v", path, command.CommandPath(), rest, err)
		}
	}
}

func TestACommandThatIsNotBuiltIsHiddenAndSaysSo(t *testing.T) {
	root := NewRootCommand(commandConfig{name: "sc"})
	for _, path := range kitchenCommandTree {
		command, _, _ := root.Find(strings.Fields(path))
		if !command.Hidden {
			continue
		}
		_, _, err := executeForTestWithConfigAndStderr(t, commandConfig{}, append(strings.Fields(path), "--json", "anything")...)
		if err == nil || !strings.Contains(err.Error(), " "+path+"` is not built yet") {
			t.Errorf("sc %s: err = %v", path, err)
		}
	}
}

func TestAGroupIsHiddenOnlyWhileNothingInItIsBuilt(t *testing.T) {
	group := &cobra.Command{Use: "box"}
	group.AddCommand(kitchenStub("list", "List Boxes"), kitchenStub("session", "Sessions", kitchenStub("list", "List sessions")))
	hideWhileUnbuilt(group)
	if !group.Hidden {
		t.Fatal("a group of stubs shows in help")
	}

	group.AddCommand(&cobra.Command{Use: "stop", Run: func(*cobra.Command, []string) {}})
	hideWhileUnbuilt(group)
	if group.Hidden {
		t.Fatal("a group with a built command is hidden")
	}
}

// Until a slice builds a second `sc kitchen` command, its help is what it
// was before #302.
func TestKitchenHelpIsUnchangedWhileSignOutIsItsOnlyBuiltCommand(t *testing.T) {
	root := NewRootCommand(commandConfig{name: "sc"})
	kitchen, _, _ := root.Find([]string{"kitchen"})
	if builtCommands(kitchen) != 1 {
		t.Skip("a slice has built an `sc kitchen` command")
	}
	out, err := executeForTestWithConfig(t, commandConfig{}, "kitchen", "--help")
	if err != nil {
		t.Fatal(err)
	}
	want := "The Kitchen sign-in that `sc connect <target>` uses\n\nUsage:\n  sandcastle kitchen [flags]\n  sandcastle kitchen [command]\n\nAvailable Commands:\n  sign-out    Revoke the Kitchen token sc holds for the current remote, and forget it\n\nFlags:"
	if !strings.HasPrefix(out, want) {
		t.Fatalf("sc kitchen --help changed:\n%s", out)
	}
	if box, _, _ := root.Find([]string{"box"}); builtCommands(box) == 0 {
		help, _ := executeForTestWithConfig(t, commandConfig{}, "--help")
		if strings.Contains(help, "\n  box ") {
			t.Fatalf("sc --help lists box, which has no built command:\n%s", help)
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

	_, err := run.client().download(context.Background(), "/api/cli/archives/3/download", filepath.Join(dir, "mine.tar.zst"))

	if err == nil || !strings.Contains(err.Error(), "302") || len(elsewhere) != 0 {
		t.Fatalf("err = %v, requests that followed the redirect: %v", err, elsewhere)
	}
	if left, _ := os.ReadDir(dir); len(left) != 0 {
		t.Fatalf("a redirect left %v", left)
	}
}
