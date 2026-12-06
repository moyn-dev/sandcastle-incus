package cli

import (
	"encoding/json"
	"io"
	"strings"
	"testing"
)

func cleanupAnswer(mode string) map[string]any {
	return map[string]any{
		"mode":           mode,
		"mode_set_by":    "ada",
		"mode_set_at":    "2026-12-01 10:00:00",
		"can_administer": true,
		"rules":          map[string]any{"idle_days": "3", "stopped_days": "30", "closed_days": "7", "every_hours": "24", "error": nil},
		"running":        false,
		"runs": []any{map[string]any{
			"id": 4, "mode": "report", "by": nil, "state": "done", "summary": "1 Box: 1 would stop.", "started_at": "2026-12-05 09:00",
			"notes": []any{map[string]any{"id": 1, "machine": "alice-kitchen-12", "what": "would stop", "why": "unused for 4 days"}},
		}},
		"boxes": []any{map[string]any{
			"machine": "alice-kitchen-12", "state": "running", "last_used": "2026-12-01 09:00", "action": "stop",
			"due": "2026-12-04 09:00", "is_due": true, "why": "Nobody used it for 3 days", "needs_person": true, "note": nil,
		}},
		"sandcastle_error": nil,
	}
}

// handleCleanup answers GET /cli/cleanup with mode, and records the starts.
func handleCleanup(kitchen *fakeKitchen, mode string) {
	kitchen.handle("GET", "/cli/cleanup", func(fakeKitchenCall) (int, any) { return 200, cleanupAnswer(mode) })
	kitchen.handle("POST", "/cli/cleanup/runs", func(fakeKitchenCall) (int, any) {
		return 202, map[string]any{"started": "run"}
	})
	kitchen.handle("POST", "/cli/cleanup/boxes/{box}/runs", func(fakeKitchenCall) (int, any) {
		return 202, map[string]any{"started": "busy"}
	})
}

func TestKitchenCleanupShowPrintsThePageAndItsJSON(t *testing.T) {
	kitchen := newFakeKitchen(t)
	handleCleanup(kitchen, "report")
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "cleanup", "show")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"Mode: report. Cleanup only reports",
		"Set by ada at 2026-12-01 10:00:00.",
		"Rules: every 24 hours. Unused for 3 days: stopped. Stopped for 30 days, or 7 when",
		"2026-12-05 09:00  report only, by the scheduler: done: 1 Box: 1 would stop.",
		"    alice-kitchen-12: would stop (unused for 4 days)",
		"  alice-kitchen-12 (running, last used 2026-12-01 09:00): would be stopped after 2026-12-04 09:00, unless someone works on it. Nobody used it for 3 days. Needs a person: `sc kitchen cleanup run alice-kitchen-12` asks it again",
	} {
		if !strings.Contains(stdout, want) {
			t.Errorf("stdout lacks %q:\n%s", want, stdout)
		}
	}

	stdout, _, err = run.sc("kitchen", "cleanup", "show", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var printed map[string]any
	if err := json.Unmarshal([]byte(stdout), &printed); err != nil {
		t.Fatalf("--json printed no JSON: %v\n%s", err, stdout)
	}
	want, _ := json.Marshal(cleanupAnswer("report"))
	got, _ := json.Marshal(printed)
	if string(got) != string(want) {
		t.Fatalf("--json is not the Kitchen's answer:\n got %s\nwant %s", got, want)
	}
}

func TestKitchenCleanupShowSignsInOnFirstUseAndRenewsOn428(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/cleanup", func(fakeKitchenCall) (int, any) { return 200, cleanupAnswer("off") })
	run := newKitchenRun(t, kitchen)

	if _, _, err := run.sc("kitchen", "cleanup", "show", "--json"); err != nil {
		t.Fatal(err)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" || len(run.opened) != 1 {
		t.Fatalf("first use: sign-ins %q, opened %q", kitchen.signIns, run.opened)
	}

	token := readKitchenToken(kitchenTokenPath(run.config), kitchen.server.URL)
	delete(kitchen.grants, token)
	_, stderr, err := run.sc("kitchen", "cleanup", "show", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if len(kitchen.signIns) != 2 || kitchen.signIns[1] != token || !strings.Contains(stderr, kitchenReadRenewal) {
		t.Fatalf("renewal: sign-ins %q, stderr %q", kitchen.signIns, stderr)
	}
	if n := strings.Count(strings.Join(kitchen.calls, "\n"), "GET /api/cli/cleanup"); n != 2 {
		t.Fatalf("GET /api/cli/cleanup was answered %d times, want 2: %q", n, kitchen.calls)
	}
}

func TestKitchenCleanupSetModeSendsTheModeAndPrintsTheAnswer(t *testing.T) {
	kitchen := newFakeKitchen(t)
	var sent []any
	kitchen.handle("PUT", "/cli/cleanup/mode", func(call fakeKitchenCall) (int, any) {
		sent = append(sent, call.Body["mode"])
		return 200, map[string]any{"mode": call.Body["mode"]}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "cleanup", "set-mode", "report")
	if err != nil || strings.TrimSpace(stdout) != kitchenCleanupModes["report"] {
		t.Fatalf("stdout %q, err %v", stdout, err)
	}
	stdout, _, err = run.sc("kitchen", "cleanup", "set-mode", "off", "--json")
	if err != nil || strings.TrimSpace(stdout) != "{\n  \"mode\": \"off\"\n}" {
		t.Fatalf("--json: stdout %q, err %v", stdout, err)
	}
	if _, _, err := run.sc("kitchen", "cleanup", "set-mode", "loud"); err == nil || !strings.Contains(err.Error(), "off, report or act") {
		t.Fatalf("a mode that is none: err %v", err)
	}
	if len(sent) != 2 || sent[0] != "report" || sent[1] != "off" {
		t.Fatalf("the Kitchen got %v", sent)
	}
}

func TestKitchenCleanupSetModeActAsksFirst(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("PUT", "/cli/cleanup/mode", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]any{"mode": call.Body["mode"]}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	if _, _, err := run.sc("kitchen", "cleanup", "set-mode", "act"); err == nil || !strings.Contains(err.Error(), "without --yes") {
		t.Fatalf("without a terminal and without --yes: err %v", err)
	}
	run.config.stdin = strings.NewReader("n\n")
	run.config.stdinIsTerminal = func(io.Reader) bool { return true }
	if _, stderr, err := run.sc("kitchen", "cleanup", "set-mode", "act"); err == nil || !strings.Contains(stderr, "Stop and delete unused Boxes") {
		t.Fatalf("declined: stderr %q, err %v", stderr, err)
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("a refused or declined act reached the Kitchen: %q", kitchen.calls)
	}

	run.config.stdin = strings.NewReader("y\n")
	if _, _, err := run.sc("kitchen", "cleanup", "set-mode", "act"); err != nil {
		t.Fatal(err)
	}
	run.config.stdinIsTerminal = nil
	if _, _, err := run.sc("kitchen", "cleanup", "set-mode", "act", "--yes"); err != nil {
		t.Fatal(err)
	}
	if len(kitchen.calls) != 2 {
		t.Fatalf("calls %q", kitchen.calls)
	}
}

func TestKitchenCleanupRunAsksOnlyInModeAct(t *testing.T) {
	kitchen := newFakeKitchen(t)
	handleCleanup(kitchen, "report")
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "cleanup", "run", "--json")
	if err != nil || strings.TrimSpace(stdout) != "{\n  \"started\": \"run\"\n}" {
		t.Fatalf("report: stdout %q, err %v", stdout, err)
	}

	handleCleanup(kitchen, "act")
	kitchen.calls = nil
	if _, _, err := run.sc("kitchen", "cleanup", "run"); err == nil || !strings.Contains(err.Error(), "without --yes") {
		t.Fatalf("act without a terminal and without --yes: err %v", err)
	}
	if strings.Contains(strings.Join(kitchen.calls, "\n"), "POST") {
		t.Fatalf("a refused run reached the Kitchen: %q", kitchen.calls)
	}

	stdout, _, err = run.sc("kitchen", "cleanup", "run", "alice-kitchen-12", "--yes")
	if err != nil || strings.TrimSpace(stdout) != "A run of Cleanup is going on already. It or the next one asks alice-kitchen-12 again." {
		t.Fatalf("one Box: stdout %q, err %v", stdout, err)
	}
	last := kitchen.calls[len(kitchen.calls)-1]
	if last != "POST /api/cli/cleanup/boxes/alice-kitchen-12/runs" {
		t.Fatalf("last call %q", last)
	}
}

func TestKitchenCleanupRunSaysTheKitchensRefusal(t *testing.T) {
	kitchen := newFakeKitchen(t)
	handleCleanup(kitchen, "report")
	kitchen.handle("POST", "/cli/cleanup/runs", func(fakeKitchenCall) (int, any) {
		return 403, map[string]any{"error": "Only a Kitchen admin may change Cleanup's mode or run it."}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "cleanup", "run")
	if err == nil || !strings.Contains(err.Error(), "403: Only a Kitchen admin") {
		t.Fatalf("err %v", err)
	}
}
