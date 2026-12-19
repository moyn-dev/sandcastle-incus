package cli

import (
	"strings"
	"testing"
)

const agySession = "6b83cb4a-0605-4735-9a6c-0a813c4ea44f"

func TestBoxSessionListNamesEachSessionsAgent(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/boxes/{box}/sessions", func(fakeKitchenCall) (int, any) {
		listed := listedSessions("running")
		listed["sessions"] = []any{
			map[string]any{"agent": "agy", "id": agySession, "path": agySession + ".db", "bytes": 4096, "modified": 1765000100, "parent": nil, "subagent": false},
			map[string]any{"agent": "codex", "id": "rollout-2026-12-16T19-35-36-01a2", "path": "2026/12/16/rollout-2026-12-16T19-35-36-01a2.jsonl", "bytes": 10, "modified": 1765000050, "parent": nil, "subagent": false},
			map[string]any{"id": testSession, "path": "-home-dev-widgets/" + testSession + ".jsonl", "bytes": 2048, "modified": 1765000000, "parent": nil, "subagent": false},
		}
		return 200, listed
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "session", "list", "alice-widgets-3")

	if err != nil {
		t.Fatalf("list: %v", err)
	}
	lines := strings.Split(stdout, "\n")
	if !strings.HasPrefix(lines[0], "SESSION") || !strings.Contains(lines[0], "AGENT") {
		t.Fatalf("header: %q", lines[0])
	}
	// A Kitchen from before agents were listed names none: its sessions are Claude Code's.
	for at, agent := range map[int]string{1: "agy", 2: "codex", 3: "claude"} {
		if fields := strings.Fields(lines[at]); len(fields) < 2 || fields[1] != agent {
			t.Fatalf("line %d %q: want agent %s", at, lines[at], agent)
		}
	}
}

func TestBoxSessionShowAsksForTheAgentItIsGiven(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/boxes/{box}/sessions/{session}", func(fakeKitchenCall) (int, any) {
		read := sessionRead(0, 4, "hello")
		read["agent"] = "agy"
		return 200, read
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	if _, _, err := run.sc("box", "session", "show", "alice-widgets-3", agySession, "--agent", "agy", "--from", "2"); err != nil {
		t.Fatalf("show: %v", err)
	}
	if _, _, err := run.sc("box", "session", "show", "alice-widgets-3", testSession, "--agent", "claude"); err != nil {
		t.Fatalf("show: %v", err)
	}
	want := []string{
		"GET /api/cli/boxes/alice-widgets-3/sessions/" + agySession + "?agent=agy&from=2",
		"GET /api/cli/boxes/alice-widgets-3/sessions/" + testSession,
	}
	if strings.Join(kitchen.calls, ",") != strings.Join(want, ",") {
		t.Fatalf("calls = %v, want %v", kitchen.calls, want)
	}

	_, _, err := run.sc("box", "session", "show", "alice-widgets-3", testSession, "--agent", "gemini")
	if err == nil || !strings.Contains(err.Error(), "claude, codex, agy") || len(kitchen.calls) != 2 {
		t.Fatalf("an unknown agent: err = %v, calls %v", err, kitchen.calls)
	}
}

func TestBoxArchiveSessionAsksForTheAgentAndShowsIt(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/archives/{archive}/sessions/{session}", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{
			"archive": map[string]any{"id": 12, "machine": "lena-kitchen-7"},
			"agent":   "agy",
			"session": map[string]any{"id": agySession, "bytes": 100},
			"clipped": false,
			"entries": []any{
				map[string]any{"kind": "tool", "at": "2026-12-04T10:01:05Z", "text": "cat note.txt", "name": "run_command", "ref": "call-1", "error": false},
			},
		}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "archive", "session", "12", agySession, "--agent", "agy")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(stdout, "Session "+agySession+" (agy) of Box lena-kitchen-7, archive 12") || !strings.Contains(stdout, "run_command") {
		t.Fatalf("stdout:\n%s", stdout)
	}
	if want := "GET /api/cli/archives/12/sessions/" + agySession + "?agent=agy"; len(kitchen.calls) != 1 || kitchen.calls[0] != want {
		t.Fatalf("calls = %v, want %s", kitchen.calls, want)
	}
}
