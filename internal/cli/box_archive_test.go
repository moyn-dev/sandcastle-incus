package cli

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func archiveShownAnswer(call fakeKitchenCall) (int, any) {
	if call.Params["archive"] != "12" {
		return 404, map[string]string{"error": "There is no such thing, or you may not see it."}
	}
	return 200, map[string]any{
		"archive": map[string]any{
			"id": 12, "file": "lena-kitchen-7-20261204-100000.tar.zst", "machine": "lena-kitchen-7",
			"target": map[string]any{"label": "moyn-dev/kitchen#7"}, "title": "Fix the archive",
			"login": "lena", "bytes": 2048, "launched_at": "2026-12-01T09:00:00Z",
			"deleted_at": "2026-12-04T10:00:00Z", "keep_days": 90, "download": true,
		},
		"sessions": []any{
			map[string]any{"id": "0b9c-session", "path": "-home-lena-kitchen/0b9c-session.jsonl", "bytes": 4096, "modified": 1800000000, "subagent": false},
			map[string]any{"id": "agent-1", "path": "-home-lena-kitchen/0b9c-session/subagents/agent-1.jsonl", "bytes": 100, "modified": 1800000100, "subagent": true},
		},
	}
}

func TestBoxArchiveShowPrintsTheArchiveAndItsSessions(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/archives/{archive}", archiveShownAnswer)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "archive", "show", "12")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"Archive 12: Box lena-kitchen-7, moyn-dev/kitchen#7, launched by lena",
		"kept 90 days",
		"sc box archive download 12",
		"\n  0b9c-session  2027-01-15 08:00  ",
		"\n    agent-1  ",
	} {
		if !strings.Contains(stdout, want) {
			t.Errorf("missing %q in:\n%s", want, stdout)
		}
	}

	stdout, _, err = run.sc("box", "archive", "show", "12", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var answer map[string]any
	if err := json.Unmarshal([]byte(stdout), &answer); err != nil {
		t.Fatalf("not JSON: %v\n%s", err, stdout)
	}
	if answer["archive"].(map[string]any)["machine"] != "lena-kitchen-7" || len(answer["sessions"].([]any)) != 2 {
		t.Fatalf("the JSON is not the Kitchen's answer: %s", stdout)
	}
}

func TestBoxArchiveShowSignsInOnFirstUseAndRenewsOn428(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/archives/{archive}", archiveShownAnswer)
	run := newKitchenRun(t, kitchen)

	if _, _, err := run.sc("box", "archive", "show", "12", "--json"); err != nil {
		t.Fatal(err)
	}
	if len(run.opened) != 1 || len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" {
		t.Fatalf("want one new sign-in, opened %v, sign-ins %v", run.opened, kitchen.signIns)
	}

	token := run.signedIn()
	delete(kitchen.grants, token)
	kitchen.signIns = nil
	_, stderr, err := run.sc("box", "archive", "show", "12", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token {
		t.Fatalf("want one renewal of %s, got %v", token, kitchen.signIns)
	}
	if !strings.Contains(stderr, kitchenReadRenewal) {
		t.Fatalf("the renewal was not explained: %q", stderr)
	}
}

func TestBoxArchiveShowSaysWhatA404Means(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/archives/{archive}", archiveShownAnswer)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("box", "archive", "show", "13")
	if err == nil || !strings.Contains(err.Error(), "archive 13: there is no such archive") {
		t.Fatalf("err = %v", err)
	}
	_, _, err = run.sc("box", "archive", "show", "lena-kitchen-7")
	if err == nil || !strings.Contains(err.Error(), "an archive is named by its number") {
		t.Fatalf("err = %v", err)
	}
	if len(kitchen.calls) != 1 {
		t.Fatalf("a name that is no number went to the Kitchen: %v", kitchen.calls)
	}
}

func TestBoxArchiveSessionPrintsTheRedactedEntries(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/archives/{archive}/sessions/{session}", func(call fakeKitchenCall) (int, any) {
		if call.Params["session"] != "agent-1" {
			return 404, map[string]string{"error": "There is no such thing, or you may not see it."}
		}
		return 200, map[string]any{
			"archive": map[string]any{"id": 12, "machine": "lena-kitchen-7"},
			"session": map[string]any{"id": "agent-1", "bytes": 100},
			"clipped": true,
			"entries": []any{
				map[string]any{"kind": "prompt", "at": "2026-12-04T10:01:00Z", "text": "Deploy with [secret]\nand check", "name": "", "ref": "", "error": false},
				map[string]any{"kind": "tool", "at": "2026-12-04T10:01:05Z", "text": "cargo test", "name": "Bash", "ref": "call-1", "error": false},
			},
		}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "archive", "session", "12", "agent-1")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"Session agent-1 of Box lena-kitchen-7, archive 12",
		"This is its end.",
		"10:01:00 prompt\n  Deploy with [secret]\n  and check",
		"10:01:05 tool Bash\n  cargo test",
	} {
		if !strings.Contains(stdout, want) {
			t.Errorf("missing %q in:\n%s", want, stdout)
		}
	}

	stdout, _, err = run.sc("box", "archive", "session", "12", "agent-1", "--output", "json")
	if err != nil {
		t.Fatal(err)
	}
	var answer struct {
		Clipped bool             `json:"clipped"`
		Entries []map[string]any `json:"entries"`
	}
	if err := json.Unmarshal([]byte(stdout), &answer); err != nil || !answer.Clipped || len(answer.Entries) != 2 || answer.Entries[1]["ref"] != "call-1" {
		t.Fatalf("the JSON is not the Kitchen's answer (%v): %s", err, stdout)
	}

	if _, _, err := run.sc("box", "archive", "session", "12", "no-such"); err == nil {
		t.Fatal("a session the archive does not hold was found")
	}
}

func archiveDownloadKitchen(t *testing.T) *fakeKitchen {
	t.Helper()
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/archives/{archive}/download", func(call fakeKitchenCall) (int, any) {
		if call.Params["archive"] != "12" {
			return 404, map[string]string{"error": "There is no such thing, or you may not see it."}
		}
		return 200, fakeKitchenFile{Name: "lena-kitchen-7.tar.zst", Data: []byte("zstd bytes")}
	})
	return kitchen
}

func TestBoxArchiveDownloadWritesTheKitchensFileName(t *testing.T) {
	kitchen := archiveDownloadKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	t.Chdir(t.TempDir())

	stdout, _, err := run.sc("box", "archive", "download", "12", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var answer kitchenArchiveDownload
	if err := json.Unmarshal([]byte(stdout), &answer); err != nil || answer != (kitchenArchiveDownload{Archive: 12, File: "lena-kitchen-7.tar.zst", Bytes: 10}) {
		t.Fatalf("answer %+v (%v): %s", answer, err, stdout)
	}
	if data, err := os.ReadFile("lena-kitchen-7.tar.zst"); err != nil || string(data) != "zstd bytes" {
		t.Fatalf("the file holds %q (%v)", data, err)
	}

	// The Kitchen's name replaces nothing.
	if _, _, err := run.sc("box", "archive", "download", "12"); err == nil || !strings.Contains(err.Error(), "exists already") {
		t.Fatalf("err = %v", err)
	}
}

func TestBoxArchiveDownloadReplacesAFileOnlyWithForce(t *testing.T) {
	kitchen := archiveDownloadKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	file := filepath.Join(t.TempDir(), "mine.tar.zst")
	if err := os.WriteFile(file, []byte("keep me"), 0o600); err != nil {
		t.Fatal(err)
	}

	_, _, err := run.sc("box", "archive", "download", "12", "-o", file)
	if err == nil || !strings.Contains(err.Error(), "--force") {
		t.Fatalf("err = %v", err)
	}
	if data, _ := os.ReadFile(file); string(data) != "keep me" {
		t.Fatalf("the file was replaced without --force: %q", data)
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("the download was asked for: %v", kitchen.calls)
	}

	stdout, _, err := run.sc("box", "archive", "download", "12", "-o", file, "--force")
	if err != nil {
		t.Fatal(err)
	}
	if data, _ := os.ReadFile(file); string(data) != "zstd bytes" {
		t.Fatalf("the file holds %q", data)
	}
	if !strings.Contains(stdout, "Wrote archive 12 to "+file) {
		t.Fatalf("stdout = %q", stdout)
	}
}

func TestBoxArchiveDownloadSignsInRenewsAndSaysWhatA404Means(t *testing.T) {
	kitchen := archiveDownloadKitchen(t)
	run := newKitchenRun(t, kitchen)
	dir := t.TempDir()

	if _, _, err := run.sc("box", "archive", "download", "12", "-o", filepath.Join(dir, "a.tar.zst")); err != nil {
		t.Fatal(err)
	}
	if len(run.opened) != 1 || len(kitchen.signIns) != 1 {
		t.Fatalf("want one sign-in, opened %v, sign-ins %v", run.opened, kitchen.signIns)
	}

	token := run.signedIn()
	delete(kitchen.grants, token)
	kitchen.signIns = nil
	if _, _, err := run.sc("box", "archive", "download", "12", "-o", filepath.Join(dir, "b.tar.zst")); err != nil {
		t.Fatal(err)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token {
		t.Fatalf("want one renewal of %s, got %v", token, kitchen.signIns)
	}

	_, _, err := run.sc("box", "archive", "download", "13", "-o", filepath.Join(dir, "c.tar.zst"))
	if err == nil || !strings.Contains(err.Error(), "not yours to read or download") {
		t.Fatalf("err = %v", err)
	}
	if _, err := os.Stat(filepath.Join(dir, "c.tar.zst")); !os.IsNotExist(err) {
		t.Fatalf("a refused download left a file: %v", err)
	}
}

func TestBoxArchiveShowSaysAnArchiveWithoutAKeepTimeIsKeptForGood(t *testing.T) {
	shown := kitchenArchiveShown{}
	shown.Archive.ID = 12
	shown.Archive.Deleted = "2026-12-04T10:00:00Z"
	if text := archiveText(shown); !strings.Contains(text, "Archives are kept for good.") {
		t.Fatalf("a Kitchen that keeps every archive (#436) said:\n%s", text)
	}
}
