package cli

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"
)

func fakeBoxRow(machine string, mine bool) map[string]any {
	return map[string]any{
		"machine": machine, "path": "/sc2/moyn-dev/boxes/" + machine,
		"target": map[string]any{"label": "moyn-dev/kitchen#12", "noun": "issue", "path": "/moyn-dev/kitchen/issues/12", "github_url": "https://github.com/moyn-dev/kitchen/issues/12"},
		"title":  "Fix the oven", "issue_state": "open", "launcher": "alice", "mine": mine, "reach": mine,
		"state": "running", "launched_at": "2026-12-01T10:00:00Z", "last_launch": "done", "paired_at": nil,
		"work": "not_pushed", "job": map[string]any{"id": 7, "kind": "launch", "state": "done"}, "herdr_link": nil,
	}
}

func decodeJSON(t *testing.T, text string) map[string]any {
	t.Helper()
	var value map[string]any
	if err := json.Unmarshal([]byte(text), &value); err != nil {
		t.Fatalf("stdout is no JSON object: %v\n%s", err, text)
	}
	return value
}

// roundTrip is what a value becomes as JSON, so it compares with decoded output.
func roundTrip(t *testing.T, value any) map[string]any {
	t.Helper()
	data, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	return decodeJSON(t, string(data))
}

func TestBoxListSignsInOnFirstUseAndPrintsTheKitchensAnswer(t *testing.T) {
	kitchen := newFakeKitchen(t)
	answer := map[string]any{"view": "mine", "boxes": []any{fakeBoxRow("alice-kitchen-12", true)}, "archives": []any{}, "sandcastle_error": nil, "github_error": nil}
	kitchen.handle("GET", "/cli/boxes", func(fakeKitchenCall) (int, any) { return 200, answer })
	run := newKitchenRun(t, kitchen)

	stdout, _, err := run.sc("box", "list", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if got := decodeJSON(t, stdout); !reflect.DeepEqual(got, roundTrip(t, answer)) {
		t.Fatalf("--json printed %v, want the Kitchen's answer %v", got, answer)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" || len(run.opened) != 1 {
		t.Fatalf("want one new sign-in on first use, got %q, opened %q", kitchen.signIns, run.opened)
	}

	stdout, _, err = run.sc("box", "list")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"BOX", "alice-kitchen-12", "running", "moyn-dev/kitchen#12", "not pushed", "launch done", "Fix the oven"} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("the list lacks %q:\n%s", want, stdout)
		}
	}
	if want := []string{"GET /api/cli/boxes?view=mine", "GET /api/cli/boxes?view=mine"}; !reflect.DeepEqual(kitchen.calls, want) {
		t.Fatalf("calls %q, want %q", kitchen.calls, want)
	}
}

func TestBoxListOthersRenewsTheGrantOn428(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/boxes", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]any{"view": call.Query.Get("view"), "boxes": []any{}, "archives": []any{}, "sandcastle_error": nil, "github_error": "GitHub did not answer."}
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	stdout, stderr, err := run.sc("box", "list", "--others")
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(kitchen.signIns, []string{token}) {
		t.Fatalf("want one renewal of %s, got sign-ins %q", token, kitchen.signIns)
	}
	if !strings.Contains(stdout, "No Boxes of other people") || !strings.Contains(stderr, "GitHub did not answer.") {
		t.Fatalf("stdout %q stderr %q", stdout, stderr)
	}
	if !reflect.DeepEqual(kitchen.calls, []string{"GET /api/cli/boxes?view=others"}) {
		t.Fatalf("calls %q", kitchen.calls)
	}
}

func TestBoxListDeletedListsArchives(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/boxes", func(fakeKitchenCall) (int, any) {
		archive := map[string]any{"id": 31, "machine": "bob-kitchen-3", "target": map[string]any{"label": "moyn-dev/kitchen#3"}, "login": "bob", "deleted_at": "2026-12-02T09:00:00Z", "title": nil, "download": false}
		return 200, map[string]any{"view": "deleted", "boxes": []any{}, "archives": []any{archive}}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "list", "--deleted")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"ARCHIVE", "31", "bob-kitchen-3", "moyn-dev/kitchen#3", "bob"} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("the list lacks %q:\n%s", want, stdout)
		}
	}
	if !reflect.DeepEqual(kitchen.calls, []string{"GET /api/cli/boxes?view=deleted"}) {
		t.Fatalf("calls %q", kitchen.calls)
	}

	if _, _, err := run.sc("box", "list", "--others", "--deleted"); err == nil {
		t.Fatal("--others with --deleted ran")
	}
}

func TestBoxShowPrintsTheBoxWithItsWaysIn(t *testing.T) {
	kitchen := newFakeKitchen(t)
	shown := fakeBoxRow("alice-kitchen-12", true)
	shown["launch_job"] = 7
	shown["pairing"] = map[string]any{"pairing_url": "https://alice-kitchen-12.example/pair#token=x", "app_link": "t3code://pair?token=x", "minutes_left": 9}
	kitchen.handleNeedingGitHub("GET", "/cli/boxes/{box}", func(call fakeKitchenCall) (int, any) {
		if call.Params["box"] != "alice-kitchen-12" {
			return 404, map[string]any{"error": "There is no such thing, or you may not see it."}
		}
		return 200, shown
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()

	stdout, _, err := run.sc("box", "show", "alice-kitchen-12", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if got := decodeJSON(t, stdout); !reflect.DeepEqual(got, roundTrip(t, shown)) {
		t.Fatalf("--json printed %v, want %v", got, shown)
	}

	delete(kitchen.grants, token)
	stdout, _, err = run.sc("box", "show", "alice-kitchen-12")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"alice (you)", "work not pushed", "sc box log alice-kitchen-12",
		kitchen.server.URL + "/boxes/alice-kitchen-12/terminal",
		"https://alice-kitchen-12.example/pair#token=x (9 minutes left)", "t3code://pair?token=x",
	} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("show lacks %q:\n%s", want, stdout)
		}
	}
	if !reflect.DeepEqual(kitchen.signIns, []string{token}) {
		t.Fatalf("want one renewal after the 428, got %q", kitchen.signIns)
	}

	_, _, err = run.sc("box", "show", "bob-kitchen-3")
	if err == nil || !strings.Contains(err.Error(), "404: There is no such thing, or you may not see it.") {
		t.Fatalf("want the Kitchen's 404, got %v", err)
	}
}

func TestBoxShowOfABoxThePersonOnlySeesOffersNoWayIn(t *testing.T) {
	kitchen := newFakeKitchen(t)
	shown := fakeBoxRow("bob-kitchen-3", false)
	shown["launch_job"], shown["pairing"] = nil, nil
	kitchen.handle("GET", "/cli/boxes/{box}", func(fakeKitchenCall) (int, any) { return 200, shown })
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "show", "bob-kitchen-3")
	if err != nil {
		t.Fatal(err)
	}
	for _, unwanted := range []string{"Terminal", "Pairing", "(you)", "sc box log"} {
		if strings.Contains(stdout, unwanted) {
			t.Fatalf("show of a Box the person does not reach says %q:\n%s", unwanted, stdout)
		}
	}
}

func fakeLaunchedBox(kitchen *fakeKitchen, job any) {
	kitchen.handle("GET", "/cli/boxes/{box}", func(call fakeKitchenCall) (int, any) {
		shown := fakeBoxRow(call.Params["box"], false)
		shown["launch_job"], shown["pairing"] = job, nil
		return 200, shown
	})
}

func TestBoxLogPrintsEveryLineOfTheLaunch(t *testing.T) {
	kitchen := newFakeKitchen(t)
	fakeLaunchedBox(kitchen, 41)
	kitchen.handle("GET", "/cli/jobs/{job}", func(call fakeKitchenCall) (int, any) {
		job := map[string]any{"id": 41, "kind": "launch", "state": "failed", "failure": "the checkout failed", "machine": "bob-kitchen-3",
			"phases": []any{map[string]any{"n": 1, "name": "create"}, map[string]any{"n": 2, "name": "checkout"}}}
		switch call.Query.Get("after") {
		case "0":
			job["lines"] = []any{map[string]any{"id": 5, "phase": 1, "text": "created bob-kitchen-3"}}
		case "5":
			job["lines"] = []any{map[string]any{"id": 6, "phase": 2, "text": "fatal: no such branch"}}
		default:
			job["lines"] = []any{}
		}
		return 200, job
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "log", "bob-kitchen-3")
	if err != nil {
		t.Fatal(err)
	}
	want := "== 1. create\ncreated bob-kitchen-3\n== 2. checkout\nfatal: no such branch\nThe launch of Box bob-kitchen-3 failed: the checkout failed.\n"
	if stdout != want {
		t.Fatalf("log printed\n%s\nwant\n%s", stdout, want)
	}

	stdout, _, err = run.sc("box", "log", "bob-kitchen-3", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var job kitchenJob
	if err := json.Unmarshal([]byte(stdout), &job); err != nil || len(job.Lines) != 2 || job.State != "failed" {
		t.Fatalf("--json printed %s (%v), want the job with both lines", stdout, err)
	}
}

func TestBoxLogFollowsALaunchUnderWay(t *testing.T) {
	kitchen := newFakeKitchen(t)
	fakeLaunchedBox(kitchen, 7)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("box", "log", "alice-kitchen-12", "--follow", "--json")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"== 1. create", "created alice-kitchen-12", "on branch issues/12", "Box alice-kitchen-12 is ready."} {
		if !strings.Contains(stderr, want) {
			t.Fatalf("stderr lacks %q:\n%s", want, stderr)
		}
	}
	if got := decodeJSON(t, stdout); got["state"] != "done" || got["id"] != float64(7) {
		t.Fatalf("--json printed %v, want the job as it ended", got)
	}
}

func TestBoxLogOfABoxWithoutALaunchJob(t *testing.T) {
	kitchen := newFakeKitchen(t)
	fakeLaunchedBox(kitchen, nil)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("box", "log", "bob-kitchen-3")
	if err == nil || !strings.Contains(err.Error(), "Box bob-kitchen-3 has no launch job") {
		t.Fatalf("want a refusal, got %v", err)
	}
}
