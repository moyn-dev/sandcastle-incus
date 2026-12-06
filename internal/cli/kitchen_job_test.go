package cli

import (
	"encoding/json"
	"reflect"
	"strconv"
	"strings"
	"testing"
)

func fakeJobList() map[string]any {
	return map[string]any{
		"running": []any{
			map[string]any{"id": 21.0, "kind": "stop", "state": "running", "machine": "bob-widgets-3", "repository": "acme/widgets", "login": "bob", "started_at": "2026-12-06T10:00:00Z", "seconds": 40.0},
		},
		"past": []any{
			map[string]any{"id": 20.0, "kind": "launch", "state": "done", "machine": "alice-kitchen-12", "repository": "moyn-dev/kitchen", "login": "alice", "started_at": nil, "seconds": nil},
		},
		"github_error": nil,
	}
}

func TestKitchenJobListSignsInOnFirstUseAndPrintsTheKitchensRows(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/jobs", func(fakeKitchenCall) (int, any) {
		return 200, fakeJobList()
	})
	run := newKitchenRun(t, kitchen)

	stdout, _, err := run.sc("kitchen", "job", "list", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if len(run.opened) != 1 || len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" {
		t.Fatalf("sign-in on first use: opened %v, sign-ins %v", run.opened, kitchen.signIns)
	}
	var printed map[string]any
	if err := json.Unmarshal([]byte(stdout), &printed); err != nil {
		t.Fatalf("--json printed no JSON: %v\n%s", err, stdout)
	}
	if !reflect.DeepEqual(printed, fakeJobList()) {
		t.Fatalf("--json printed\n%s\nwant the Kitchen's answer %v", stdout, fakeJobList())
	}

	text, _, err := run.sc("kitchen", "job", "list")
	if err != nil {
		t.Fatal(err)
	}
	lines := strings.Split(text, "\n")
	if !strings.HasPrefix(lines[0], "JOB") || !strings.HasPrefix(lines[1], "21 ") || !strings.HasPrefix(lines[2], "20 ") {
		t.Fatalf("the table does not list the running job first:\n%s", text)
	}
	for _, want := range []string{"bob-widgets-3", "acme/widgets", "40s", "alice-kitchen-12"} {
		if !strings.Contains(text, want) {
			t.Fatalf("the table lacks %q:\n%s", want, text)
		}
	}
	if len(run.opened) != 1 {
		t.Fatalf("the second command signed in again: %v", run.opened)
	}
}

func TestKitchenJobListRenewsTheGrantOn428(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/jobs", func(fakeKitchenCall) (int, any) {
		return 200, fakeJobList()
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	stdout, _, err := run.sc("kitchen", "job", "list")
	if err != nil {
		t.Fatal(err)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token {
		t.Fatalf("the renewal did not present the token it renews: %v", kitchen.signIns)
	}
	if !strings.Contains(stdout, "bob-widgets-3") {
		t.Fatalf("no rows after the renewal:\n%s", stdout)
	}
}

func TestKitchenJobListSaysWhenGitHubLeftRowsOut(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/jobs", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"running": []any{}, "past": []any{}, "github_error": "GitHub did not answer."}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "job", "list")
	if err != nil || strings.TrimSpace(stdout) != "No jobs." || !strings.Contains(stderr, "GitHub did not answer.") {
		t.Fatalf("err %v, stdout %q, stderr %q", err, stdout, stderr)
	}
}

// fakeJobPages answers job 21 with its log in pages of two lines, as the
// Kitchen answers a long log in pages of 500.
func fakeJobPages(call fakeKitchenCall) (int, any) {
	if call.Params["job"] != "21" {
		return 404, map[string]any{"error": "There is no such thing, or you may not see it."}
	}
	all := []map[string]any{
		{"id": 1, "phase": 1, "text": "created alice-kitchen-12"},
		{"id": 2, "phase": 1, "text": "started"},
		{"id": 5, "phase": 2, "text": "on branch issues/12"},
	}
	lines := []map[string]any{}
	after, _ := strconv.Atoi(call.Query.Get("after"))
	for _, line := range all {
		if len(lines) < 2 && line["id"].(int) > after {
			lines = append(lines, line)
		}
	}
	return 200, map[string]any{
		"id": 21, "kind": "launch", "state": "done", "machine": "alice-kitchen-12", "exit": 0,
		"phases": []map[string]any{{"n": 1, "name": "create"}, {"n": 2, "name": "checkout"}},
		"lines":  lines,
		"links":  map[string]any{"pairing_url": "https://p.example/pair#t", "app_link": "t3code://pair", "minutes_left": 9},
	}
}

func TestKitchenJobShowPrintsTheWholeLogByPhase(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/jobs/{job}", fakeJobPages)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "job", "show", "21")
	if err != nil {
		t.Fatal(err)
	}
	want := "Job 21, launch of Box alice-kitchen-12: done.\n== 1. create\ncreated alice-kitchen-12\nstarted\n== 2. checkout\non branch issues/12\nPairing URL: https://p.example/pair#t\nApp link: t3code://pair\nThe pairing link is valid for 9 more minutes.\n"
	if stdout != want {
		t.Fatalf("stdout:\n%s\nwant:\n%s", stdout, want)
	}

	stdout, _, err = run.sc("kitchen", "job", "show", "21", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var job kitchenJob
	if err := json.Unmarshal([]byte(stdout), &job); err != nil {
		t.Fatalf("--json printed no job: %v\n%s", err, stdout)
	}
	if len(job.Lines) != 3 || job.Lines[2].Text != "on branch issues/12" || job.Kind != "launch" || len(job.Links) == 0 {
		t.Fatalf("--json lacks the whole log or the links: %+v", job)
	}
}

func TestKitchenJobShowFollowsAJobToItsEnd(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/jobs/{job}", func(call fakeKitchenCall) (int, any) {
		job := map[string]any{"id": 22, "kind": "stop", "machine": "bob-widgets-3", "state": "running", "phases": []map[string]any{{"n": 1, "name": "stop"}}, "lines": []map[string]any{{"id": 4, "phase": 1, "text": "stopping"}}}
		if call.Query.Get("after") == "4" {
			job["state"], job["lines"] = "done", []any{}
		}
		return 200, job
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "job", "show", "22", "--follow", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(stderr, "Stopping Box bob-widgets-3.") || !strings.Contains(stderr, "stopping") || !strings.Contains(stderr, "Box bob-widgets-3 is stopped.") {
		t.Fatalf("the log did not go to stderr by the job's kind:\n%s", stderr)
	}
	var job kitchenJob
	if err := json.Unmarshal([]byte(stdout), &job); err != nil || job.State != "done" || job.ID != 22 {
		t.Fatalf("stdout is not the job as it ended: %v\n%s", err, stdout)
	}
}

func TestKitchenJobShowFollowFailsWithAFailedJob(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/jobs/{job}", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"id": 23, "kind": "delete", "machine": "bob-widgets-3", "state": "failed", "failure": "the archive failed", "phases": []any{}, "lines": []any{}}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "job", "show", "23", "--follow")
	if err == nil || !strings.Contains(err.Error(), "the delete of Box bob-widgets-3 failed: the archive failed") {
		t.Fatalf("err = %v", err)
	}

	stdout, _, err := run.sc("kitchen", "job", "show", "23")
	if err != nil || !strings.HasPrefix(stdout, "Job 23, delete of Box bob-widgets-3: failed (the archive failed).") {
		t.Fatalf("show without --follow is a read: err %v, stdout %q", err, stdout)
	}
}

func TestKitchenJobShowSaysWhatTheKitchenRefused(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/jobs/{job}", fakeJobPages)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "job", "show", "99")
	if err == nil || !strings.Contains(err.Error(), "There is no such thing, or you may not see it.") {
		t.Fatalf("err = %v", err)
	}
	_, _, err = run.sc("kitchen", "job", "show", "alice-kitchen-12")
	if err == nil || !strings.Contains(err.Error(), "is no job number") || len(kitchen.calls) != 1 {
		t.Fatalf("err = %v, calls %v", err, kitchen.calls)
	}
}
