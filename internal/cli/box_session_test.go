package cli

import (
	"encoding/json"
	"strings"
	"testing"
	"time"
)

const testSession = "5f0c1d2e-aaaa-bbbb-cccc-0123456789ab"

func quickBoxSessions(t *testing.T) {
	t.Helper()
	interval, poll := kitchenPollInterval, boxSessionPollInterval
	kitchenPollInterval, boxSessionPollInterval = time.Millisecond, time.Millisecond
	t.Cleanup(func() { kitchenPollInterval, boxSessionPollInterval = interval, poll })
}

func listedSessions(state string) map[string]any {
	sessions := []any{}
	if state == "running" {
		sessions = []any{
			map[string]any{"id": testSession, "path": "-home-dev-widgets/" + testSession + ".jsonl", "bytes": 2048, "modified": 1765000000, "parent": nil, "subagent": false},
			map[string]any{"id": "agent-a1", "path": "-home-dev-widgets/" + testSession + "/subagents/agent-a1.jsonl", "bytes": 10, "modified": 1764999000, "parent": testSession, "subagent": true},
		}
	}
	return map[string]any{"machine": "alice-widgets-3", "state": state, "sessions": sessions, "limit": 200, "error": nil}
}

func sessionRead(from, to int, texts ...string) map[string]any {
	entries := []any{}
	for _, text := range texts {
		entries = append(entries, map[string]any{"kind": "prompt", "at": "2026-12-04T10:00:00.000Z", "text": text, "name": "", "ref": "", "error": false})
	}
	return map[string]any{
		"machine": "alice-widgets-3", "state": "running", "session": testSession, "error": nil,
		"chunk": map[string]any{"from": from, "to": to, "size": to, "entries": entries, "passed_over": 0},
	}
}

func TestBoxSessionListSignsInOnFirstUseAndPrintsTheSessions(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/boxes/{box}/sessions", func(call fakeKitchenCall) (int, any) {
		return 200, listedSessions("running")
	})
	run := newKitchenRun(t, kitchen)

	stdout, _, err := run.sc("box", "session", "list", "alice-widgets-3")

	if err != nil {
		t.Fatalf("list: %v", err)
	}
	if len(run.opened) != 1 || len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" {
		t.Fatalf("want one new sign-in, opened %v, started %v", run.opened, kitchen.signIns)
	}
	if want := []string{"GET /api/cli/boxes/alice-widgets-3/sessions"}; strings.Join(kitchen.calls, ",") != strings.Join(want, ",") {
		t.Fatalf("calls = %v, want %v", kitchen.calls, want)
	}
	lines := strings.Split(stdout, "\n")
	if !strings.HasPrefix(lines[0], "SESSION") || !strings.HasPrefix(lines[1], testSession) || !strings.Contains(lines[1], "2.0 KiB") || !strings.HasPrefix(lines[2], "  agent-a1") {
		t.Fatalf("stdout:\n%s", stdout)
	}
}

func TestBoxSessionListPrintsTheKitchensAnswerAsJSON(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/boxes/{box}/sessions", func(fakeKitchenCall) (int, any) {
		return 200, listedSessions("running")
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "session", "list", "alice-widgets-3", "--json")

	if err != nil {
		t.Fatalf("list: %v", err)
	}
	var got any
	if err := json.Unmarshal([]byte(stdout), &got); err != nil {
		t.Fatalf("stdout is no JSON: %v\n%s", err, stdout)
	}
	sent, _ := json.Marshal(listedSessions("running"))
	gotText, _ := json.Marshal(got)
	if string(gotText) != string(sent) {
		t.Fatalf("--json printed\n%s\nwant the Kitchen's answer\n%s", gotText, sent)
	}
}

func TestBoxSessionListRenewsTheGrantOn428(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/boxes/{box}/sessions", func(fakeKitchenCall) (int, any) {
		return 200, listedSessions("running")
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	if _, _, err := run.sc("box", "session", "list", "alice-widgets-3"); err != nil {
		t.Fatalf("list: %v", err)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token || len(kitchen.calls) != 1 {
		t.Fatalf("want one renewal of %s and one answered call: renewals %v, calls %v", token, kitchen.signIns, kitchen.calls)
	}
}

func TestBoxSessionListOfABoxThatIsNotRunningSaysWhyAndFails(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/boxes/{box}/sessions", func(fakeKitchenCall) (int, any) {
		return 200, listedSessions("stopped")
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "session", "list", "alice-widgets-3")
	if err == nil || err.Error() != "The Box is stopped. Its sessions are read from a running Box." || stdout != "" {
		t.Fatalf("err = %v, stdout %q", err, stdout)
	}

	stdout, _, err = run.sc("box", "session", "list", "alice-widgets-3", "--json")
	if err == nil || !strings.Contains(stdout, `"state": "stopped"`) || !strings.Contains(stdout, `"sessions": []`) {
		t.Fatalf("--json: err = %v, stdout %s", err, stdout)
	}
}

func TestBoxSessionShowPrintsTheTranscriptAndPassesFrom(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/boxes/{box}/sessions/{session}", func(call fakeKitchenCall) (int, any) {
		if call.Params["session"] != testSession {
			return 404, map[string]string{"error": "There is no such thing, or you may not see it."}
		}
		return 200, sessionRead(0, 40, "hello", "fix the bug")
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("box", "session", "show", "alice-widgets-3", testSession)
	if err != nil {
		t.Fatalf("show: %v", err)
	}
	if stdout != "10:00:00 prompt\nhello\n\n10:00:00 prompt\nfix the bug\n" || stderr != "" {
		t.Fatalf("stdout %q, stderr %q", stdout, stderr)
	}

	stdout, _, err = run.sc("box", "session", "show", "alice-widgets-3", testSession, "--from", "0", "--json")
	var read boxSessionRead
	if err != nil || json.Unmarshal([]byte(stdout), &read) != nil || read.Chunk == nil || len(read.Chunk.Entries) != 2 {
		t.Fatalf("--json: err = %v, stdout %s", err, stdout)
	}
	want := "GET /api/cli/boxes/alice-widgets-3/sessions/" + testSession
	if len(kitchen.calls) != 2 || kitchen.calls[0] != want || kitchen.calls[1] != want+"?from=0" {
		t.Fatalf("calls = %v", kitchen.calls)
	}

	_, _, err = run.sc("box", "session", "show", "alice-widgets-3", "nothing-here")
	if err == nil || !strings.Contains(err.Error(), "404") {
		t.Fatalf("an unknown session: err = %v", err)
	}
}

func TestBoxSessionShowFollowsFromWhereTheLastReadEnded(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	silences, reads := 0, 0
	kitchen.handleNeedingGitHub("GET", "/cli/boxes/{box}/sessions/{session}", func(call fakeKitchenCall) (int, any) {
		reads++
		from := call.Query.Get("from")
		if reads > 10 {
			from = "the end"
		}
		switch from {
		case "":
			return 200, sessionRead(100, 120, "first")
		case "120":
			return 200, sessionRead(120, 140, "second")
		case "140":
			silent := "The Box did not answer."
			read := sessionRead(140, 140)
			read["chunk"], read["error"] = nil, silent
			if silences++; silences == 1 {
				return 200, read
			}
			return 200, sessionRead(140, 160, "third")
		default:
			read := sessionRead(160, 160)
			read["state"], read["chunk"] = "stopped", nil
			return 200, read
		}
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	stdout, stderr, err := run.sc("box", "session", "show", "alice-widgets-3", testSession, "--follow")

	if err != nil {
		t.Fatalf("follow: %v", err)
	}
	if stdout != "10:00:00 prompt\nfirst\n\n10:00:00 prompt\nsecond\n\n10:00:00 prompt\nthird\n\n" {
		t.Fatalf("stdout %q", stdout)
	}
	for _, said := range []string{
		"The start of this session is not shown. Read it from the start with --from 0.",
		"The Box did not answer. sc keeps trying.",
		"The Box is stopped. Its sessions are read from a running Box. sc stops following.",
	} {
		if !strings.Contains(stderr, said) {
			t.Fatalf("stderr lacks %q:\n%s", said, stderr)
		}
	}
	base := "GET /api/cli/boxes/alice-widgets-3/sessions/" + testSession
	want := []string{base, base + "?from=120", base + "?from=140", base + "?from=140", base + "?from=160"}
	if strings.Join(kitchen.calls, "\n") != strings.Join(want, "\n") {
		t.Fatalf("calls:\n%s\nwant:\n%s", strings.Join(kitchen.calls, "\n"), strings.Join(want, "\n"))
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token {
		t.Fatalf("want one renewal of %s, got %v", token, kitchen.signIns)
	}
}

func TestBoxSessionShowFollowPrintsALineOfJSONPerRead(t *testing.T) {
	quickBoxSessions(t)
	kitchen := newFakeKitchen(t)
	quiet, reads := 0, 0
	kitchen.handle("GET", "/cli/boxes/{box}/sessions/{session}", func(call fakeKitchenCall) (int, any) {
		reads++
		from := call.Query.Get("from")
		if reads > 10 {
			from = "the end"
		}
		switch from {
		case "0":
			return 200, sessionRead(0, 20, "first")
		case "20":
			if quiet++; quiet <= 2 {
				return 200, sessionRead(20, 20)
			}
		case "":
			t.Error("--from 0 was not passed")
		}
		read := sessionRead(20, 20)
		read["state"], read["chunk"] = "absent", nil
		return 200, read
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "session", "show", "alice-widgets-3", testSession, "--follow", "--from", "0", "--json")

	if err != nil {
		t.Fatalf("follow: %v", err)
	}
	lines := strings.Split(strings.TrimRight(stdout, "\n"), "\n")
	if len(lines) != 2 {
		t.Fatalf("want a line for the read with entries and one for the end, got:\n%s", stdout)
	}
	var first, last boxSessionRead
	if json.Unmarshal([]byte(lines[0]), &first) != nil || first.Chunk == nil || first.Chunk.Entries[0].Text != "first" {
		t.Fatalf("first line %s", lines[0])
	}
	if json.Unmarshal([]byte(lines[1]), &last) != nil || last.State != "absent" {
		t.Fatalf("last line %s", lines[1])
	}
}

func TestBoxSessionShowRefusesANegativeOffsetBeforeAskingTheKitchen(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newKitchenRun(t, kitchen)

	_, _, err := run.sc("box", "session", "show", "alice-widgets-3", testSession, "--from", "-5")

	if err == nil || !strings.Contains(err.Error(), "--from") || len(kitchen.signIns) != 0 || len(run.opened) != 0 {
		t.Fatalf("err = %v, sign-ins %v", err, kitchen.signIns)
	}
}
