package cli

import (
	"encoding/json"
	"io"
	"maps"
	"slices"
	"strings"
	"testing"
)

const lifecycleBox = "alice-kitchen-12"

// boxJobs answers the stop of lifecycleBox with job 9 and its delete with
// job 10, and each job as done with one line of log.
func boxJobs(kitchen *fakeKitchen) {
	started := func(job int, kind string) func(fakeKitchenCall) (int, any) {
		return func(call fakeKitchenCall) (int, any) {
			return 202, map[string]any{"job": job, "kind": kind, "machine": call.Params["box"]}
		}
	}
	kitchen.handle("POST", "/cli/boxes/{box}/stop", started(9, "stop"))
	kitchen.handle("DELETE", "/cli/boxes/{box}", started(10, "delete"))
	kitchen.handle("GET", "/cli/jobs/{job}", func(call fakeKitchenCall) (int, any) {
		kind := map[string]string{"9": "stop", "10": "delete", "5": "delete"}[call.Params["job"]]
		lines := []any{map[string]any{"id": 1, "phase": 1, "text": "work: all pushed"}}
		if call.Query.Get("after") != "0" {
			lines = []any{}
		}
		return 200, map[string]any{
			"id": json.Number(call.Params["job"]), "kind": kind, "state": "done", "machine": lifecycleBox,
			"phases": []any{map[string]any{"n": 1, "name": "work"}}, "lines": lines,
		}
	})
}

func decodedObject(t *testing.T, stdout string) map[string]any {
	t.Helper()
	var answer map[string]any
	if err := json.Unmarshal([]byte(stdout), &answer); err != nil {
		t.Fatalf("stdout is no JSON object: %v\n%s", err, stdout)
	}
	return answer
}

func TestBoxStopSignsInFollowsTheJobAndPrintsIt(t *testing.T) {
	kitchen := newFakeKitchen(t)
	boxJobs(kitchen)
	run := newKitchenRun(t, kitchen)

	stdout, stderr, err := run.sc("box", "stop", lifecycleBox, "--json")
	if err != nil {
		t.Fatalf("sc box stop: %v\n%s", err, stderr)
	}
	if len(kitchen.signIns) != 1 || len(run.opened) != 1 {
		t.Fatalf("the first use signed in %d times, opened %v", len(kitchen.signIns), run.opened)
	}
	job := decodedObject(t, stdout)
	if job["id"] != float64(9) || job["kind"] != "stop" || job["state"] != "done" {
		t.Fatalf("printed %v, not the stop job as it ended", job)
	}
	for _, want := range []string{"Stopping Box alice-kitchen-12.", "== 1. work", "work: all pushed", "Box alice-kitchen-12 is stopped."} {
		if !strings.Contains(stderr, want) {
			t.Fatalf("stderr lacks %q:\n%s", want, stderr)
		}
	}
	if !slices.Contains(kitchen.calls, "POST /api/cli/boxes/alice-kitchen-12/stop") {
		t.Fatalf("calls: %v", kitchen.calls)
	}

	stdout, _, err = run.sc("box", "stop", lifecycleBox)
	if err != nil || strings.TrimSpace(stdout) != "Box alice-kitchen-12 is stopped." {
		t.Fatalf("text output %q, %v", stdout, err)
	}
}

func TestBoxStopDetachPrintsTheJobWithoutFollowing(t *testing.T) {
	kitchen := newFakeKitchen(t)
	boxJobs(kitchen)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "stop", lifecycleBox, "--detach", "--json")
	if err != nil {
		t.Fatal(err)
	}
	started := decodedObject(t, stdout)
	if started["job"] != float64(9) || started["kind"] != "stop" || started["machine"] != lifecycleBox {
		t.Fatalf("printed %v", started)
	}
	if slices.ContainsFunc(kitchen.calls, func(call string) bool { return strings.HasPrefix(call, "GET /api/cli/jobs/") }) {
		t.Fatalf("--detach followed the job: %v", kitchen.calls)
	}
}

func TestBoxStopFollowsTheUnfinishedJobInTheWay(t *testing.T) {
	kitchen := newFakeKitchen(t)
	boxJobs(kitchen)
	kitchen.handle("POST", "/cli/boxes/{box}/stop", func(call fakeKitchenCall) (int, any) {
		return 409, map[string]any{"error": call.Params["box"] + " has an unfinished job already.", "job": 5, "kind": "delete"}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("box", "stop", lifecycleBox, "--json")
	if err != nil {
		t.Fatalf("a busy Box is no error: %v", err)
	}
	if job := decodedObject(t, stdout); job["id"] != float64(5) || job["kind"] != "delete" {
		t.Fatalf("followed %v, not the job in the way", job)
	}
	if !strings.Contains(stderr, "sc follows that delete job instead.") || !strings.Contains(stderr, "Box alice-kitchen-12 is deleted.") {
		t.Fatalf("stderr:\n%s", stderr)
	}
}

func TestBoxStopRenewsTheGrantOn428(t *testing.T) {
	kitchen := newFakeKitchen(t)
	boxJobs(kitchen)
	kitchen.handleNeedingGitHub("POST", "/cli/boxes/{box}/stop", func(call fakeKitchenCall) (int, any) {
		return 202, map[string]any{"job": 9, "kind": "stop", "machine": call.Params["box"]}
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	_, stderr, err := run.sc("box", "stop", lifecycleBox, "--detach")
	if err != nil {
		t.Fatalf("sc box stop: %v\n%s", err, stderr)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token {
		t.Fatalf("the 428 renewed %v, not the token sc held", kitchen.signIns)
	}
	if !strings.Contains(stderr, "needs your GitHub access once more") {
		t.Fatalf("no word about the renewal:\n%s", stderr)
	}
}

func TestBoxDeleteRefusesWithoutYesAndWithoutATerminal(t *testing.T) {
	kitchen := newFakeKitchen(t)
	boxJobs(kitchen)
	run := newKitchenRun(t, kitchen)
	run.config.stdin = strings.NewReader("y\n")
	run.config.stdinIsTerminal = func(io.Reader) bool { return false }

	_, _, err := run.sc("box", "delete", lifecycleBox)
	if err == nil || !strings.Contains(err.Error(), "refusing to delete Box alice-kitchen-12 without --yes") {
		t.Fatalf("err = %v", err)
	}
	if len(kitchen.calls) != 0 || len(kitchen.signIns) != 0 {
		t.Fatalf("a refused delete reached the Kitchen: calls %v, sign-ins %v", kitchen.calls, kitchen.signIns)
	}
}

func TestBoxDeleteAsksWithTheLastWorkCheck(t *testing.T) {
	for work, words := range map[string]string{
		`"clean"`:      "(work all pushed)",
		`"not_pushed"`: "(work not pushed)",
		`null`:         "(no work check since the last launch (`sc box stop` runs one))",
	} {
		t.Run(work, func(t *testing.T) {
			kitchen := newFakeKitchen(t)
			boxJobs(kitchen)
			kitchen.handle("GET", "/cli/boxes/{box}", func(call fakeKitchenCall) (int, any) {
				return 200, json.RawMessage(`{"machine":"` + call.Params["box"] + `","mine":true,"work":` + work + `}`)
			})
			run := newKitchenRun(t, kitchen)
			run.signedIn()
			run.config.stdin = strings.NewReader("y\n")
			run.config.stdinIsTerminal = func(io.Reader) bool { return true }

			stdout, stderr, err := run.sc("box", "delete", lifecycleBox, "--json")
			if err != nil {
				t.Fatalf("sc box delete: %v\n%s", err, stderr)
			}
			prompt := "Delete alice-kitchen-12? Its agent sessions are archived first. Commits that are not pushed are lost. " + words + " [y/N]"
			if !strings.Contains(stderr, prompt) {
				t.Fatalf("the question was not %q:\n%s", prompt, stderr)
			}
			if job := decodedObject(t, stdout); job["kind"] != "delete" || job["state"] != "done" {
				t.Fatalf("printed %v", job)
			}
			if want := []string{"GET /api/cli/boxes/alice-kitchen-12", "DELETE /api/cli/boxes/alice-kitchen-12"}; !slices.Equal(kitchen.calls[:2], want) {
				t.Fatalf("calls %v, want %v first", kitchen.calls, want)
			}
		})
	}
}

func TestBoxDeleteAnsweredNoDeletesNothing(t *testing.T) {
	kitchen := newFakeKitchen(t)
	boxJobs(kitchen)
	kitchen.handle("GET", "/cli/boxes/{box}", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"machine": lifecycleBox, "work": "not_pushed"}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	run.config.stdin = strings.NewReader("n\n")
	run.config.stdinIsTerminal = func(io.Reader) bool { return true }

	if _, _, err := run.sc("box", "delete", lifecycleBox); err == nil {
		t.Fatal("a delete answered no succeeded")
	}
	if slices.ContainsFunc(kitchen.calls, func(call string) bool { return strings.HasPrefix(call, "DELETE") }) {
		t.Fatalf("deleted after a no: %v", kitchen.calls)
	}
}

func TestBoxDeleteWithYesAsksNothing(t *testing.T) {
	kitchen := newFakeKitchen(t)
	boxJobs(kitchen)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	run.config.stdinIsTerminal = func(io.Reader) bool { return false }

	stdout, _, err := run.sc("box", "delete", lifecycleBox, "--yes", "--detach", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if started := decodedObject(t, stdout); started["kind"] != "delete" || started["job"] != float64(10) {
		t.Fatalf("printed %v", started)
	}
	if !slices.Equal(kitchen.calls, []string{"DELETE /api/cli/boxes/alice-kitchen-12"}) {
		t.Fatalf("calls %v", kitchen.calls)
	}
}

func TestBoxDeleteSaysWhyTheKitchenRefused(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("DELETE", "/cli/boxes/{box}", func(fakeKitchenCall) (int, any) {
		return 403, map[string]any{"error": "You see this, and you may not do that to it."}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("box", "delete", "bob-kitchen-3", "--yes")
	if err == nil || !strings.Contains(err.Error(), "403: You see this, and you may not do that to it.") {
		t.Fatalf("err = %v", err)
	}
}

func TestBoxLaunchFollowsTheLaunchWithoutTenantAccess(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newKitchenRun(t, kitchen)

	stdout, stderr, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--json")
	if err != nil {
		t.Fatalf("sc box launch: %v\n%s", err, stderr)
	}
	if len(kitchen.signIns) != 1 || !slices.Equal(kitchen.launches, []string{"moyn-dev/kitchen#12"}) {
		t.Fatalf("sign-ins %v, launches %v", kitchen.signIns, kitchen.launches)
	}
	box := decodedObject(t, stdout)
	if box["state"] != "ready" || box["machine"] != lifecycleBox || box["path"] != kitchen.boxPath || box["job"] != float64(7) {
		t.Fatalf("printed %v", box)
	}
	if !strings.Contains(stderr, "Launching Box alice-kitchen-12.") || !strings.Contains(stderr, "on branch issues/12") {
		t.Fatalf("the launch log is not on stderr:\n%s", stderr)
	}

	stdout, _, err = run.sc("box", "launch", "moyn-dev/kitchen#12")
	if err != nil || strings.TrimSpace(stdout) != "Box alice-kitchen-12 is ready. Connect with `sc connect "+kitchen.boxPath+"`." {
		t.Fatalf("a ready Box: %q, %v", stdout, err)
	}
}

func TestBoxLaunchSendsTheFirstThread(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	if _, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--detach", "--message", "Fix the flaky test", "--model", "gpt-5.5"); err != nil {
		t.Fatal(err)
	}
	want := map[string]string{"target": "moyn-dev/kitchen#12", "message": "Fix the flaky test", "model": "gpt-5.5"}
	if len(kitchen.launchBodies) != 1 || !maps.Equal(kitchen.launchBodies[0], want) {
		t.Fatalf("sent %v, want %v", kitchen.launchBodies, want)
	}

	if _, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--title", "Flaky"); err == nil || !strings.Contains(err.Error(), "--message") {
		t.Fatalf("a title without a message: %v", err)
	}
	if len(kitchen.launchBodies) != 1 {
		t.Fatalf("a title without a message was sent: %v", kitchen.launchBodies)
	}
}

func TestBoxLaunchNewAsksForAnotherBoxAndRetriesWithItsRequestID(t *testing.T) {
	kitchen := newFakeKitchen(t)
	// The first request gets no answer, so sc sends it again.
	kitchen.faults["launch"] = []int{0}
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	if _, stderr, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--new"); err != nil {
		t.Fatalf("sc box launch --new: %v\n%s", err, stderr)
	}
	if len(kitchen.launchNews) != 2 || kitchen.launchNews[0] == "" || kitchen.launchNews[0] != kitchen.launchNews[1] {
		t.Fatalf("a retry must carry the request ID of its run: %q", kitchen.launchNews)
	}

	run.signedIn()
	if _, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--new", "--detach"); err != nil {
		t.Fatal(err)
	}
	if len(kitchen.launchNews) != 3 || kitchen.launchNews[2] == kitchen.launchNews[0] {
		t.Fatalf("each run asks for its own Box: %q", kitchen.launchNews)
	}
	if _, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12"); err != nil || len(kitchen.launchNews) != 3 {
		t.Fatalf("a launch without --new asked for another Box: %q, %v", kitchen.launchNews, err)
	}
}

func TestBoxLaunchNewRefusesAKitchenTooOldForIt(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.beforeNew = true
	run := newKitchenRun(t, kitchen)

	for _, args := range [][]string{
		{"box", "launch", "moyn-dev/kitchen#12", "--new"},
		{"box", "launch", "moyn-dev/kitchen#12", "--new", "--detach"},
	} {
		run.signedIn()
		_, stderr, err := run.sc(args...)
		if err == nil || !strings.Contains(err.Error()+stderr, "this Kitchen is too old for --new") ||
			!strings.Contains(err.Error()+stderr, lifecycleBox) {
			t.Fatalf("%v: want the too-old refusal naming %s, got %v\n%s", args, lifecycleBox, err, stderr)
		}
	}
	if kitchen.jobPolls != 0 {
		t.Fatalf("sc followed the first Box's launch %d times", kitchen.jobPolls)
	}

	// A launch without --new is what the old Kitchen knows.
	run.signedIn()
	if _, stderr, err := run.sc("box", "launch", "moyn-dev/kitchen#12"); err != nil {
		t.Fatalf("sc box launch: %v\n%s", err, stderr)
	}
}

func TestBoxLaunchSaysWhatTheKitchenFound(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("POST", "/cli/launches", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{
			"state": "ready", "machine": lifecycleBox, "path": kitchen.boxPath, "existing": true, "started": false,
			"note": "Box alice-kitchen-12 is ready already, so nothing was launched. Ask for a new Box to get another one.",
		}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--detach")
	if err != nil {
		t.Fatal(err)
	}
	want := "Box alice-kitchen-12 is ready already, so nothing was launched. Ask for a new Box to get another one.\n" +
		"Box alice-kitchen-12 is ready. Connect with `sc connect " + kitchen.boxPath + "`."
	if strings.TrimSpace(stdout) != want {
		t.Fatalf("printed %q", stdout)
	}
	stdout, _, err = run.sc("box", "launch", "moyn-dev/kitchen#12", "--detach", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if box := decodedObject(t, stdout); box["existing"] != true || box["started"] != false || box["note"] == nil {
		t.Fatalf("printed %v", box)
	}
}

func TestBoxLaunchDetachPrintsTheLaunchJob(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--detach", "--json")
	if err != nil {
		t.Fatal(err)
	}
	box := decodedObject(t, stdout)
	if box["state"] != "launching" || box["job"] != float64(7) || box["machine"] != lifecycleBox {
		t.Fatalf("printed %v", box)
	}
	if kitchen.jobPolls != 0 {
		t.Fatalf("--detach followed the launch %d times", kitchen.jobPolls)
	}
}
