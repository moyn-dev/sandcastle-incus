package cli

import (
	"encoding/json"
	"strings"
	"testing"
	"time"
)

func toolsOverview(scope string) map[string]any {
	return map[string]any{
		"scope": scope,
		"tools": []any{
			map[string]any{"key": "codex", "kind": "tool", "label": "Codex", "spec": "latest",
				"newest": map[string]any{"version": "0.180.0", "date": "2026-12-20T08:00:00Z", "date_kind": "released", "url": "https://github.com/openai/codex/releases/tag/rust-v0.180.0", "unknown_why": nil},
				"lookup": map[string]any{"source": "GitHub releases of openai/codex", "checked_at": "2026-12-23T11:00:00Z", "answered_at": "2026-12-23T11:00:00Z", "error": nil},
				"image":  map[string]any{"version": "0.178.0", "note": nil},
				"counts": map[string]any{"behind": 1, "up_to_date": 1, "last_known_behind": 1, "restart_t3": 0, "last_known_restart_t3": 0, "not_installed": 1, "last_known_not_installed": 0, "unknown": 1, "absent": 0}},
			map[string]any{"key": "npm:t3", "kind": "tool", "label": "T3\x1b]0;owned\x07", "spec": "latest",
				"newest": map[string]any{"version": "0.1.17", "date": "2026-12-19T00:00:00Z", "date_kind": "found", "url": nil, "unknown_why": nil},
				"lookup": map[string]any{"source": "npm registry (npm:t3)", "checked_at": "2026-12-23T14:30:00Z", "answered_at": "2026-12-23T11:00:00Z", "error": "did not answer"},
				"image":  map[string]any{"version": nil, "note": "not recorded for this build"},
				"counts": map[string]any{"behind": 0, "up_to_date": 0, "last_known_behind": 0, "restart_t3": 1, "last_known_restart_t3": 0, "unknown": 1, "absent": 0}},
		},
		"boxes": []any{
			map[string]any{"id": "B-7", "machine": "lena-kitchen-7", "repository": "moyn-dev/sandcastle-incus",
				"known": map[string]any{"state": "current", "observed_at": "2026-12-23T14:00:00Z"}, "behind": 1, "restart_t3": 1,
				"cells": []any{
					map[string]any{"key": "codex", "version": "0.174.0", "status": "behind", "runs": nil},
					map[string]any{"key": "npm:t3", "version": "0.1.17", "status": "restart_t3", "runs": "0.1.13"},
				}},
			map[string]any{"id": "B-8", "machine": "lena-kitchen-8", "repository": "moyn-dev/sandcastle-incus",
				"known": map[string]any{"state": "current", "observed_at": "2026-12-23T14:00:00Z"}, "behind": 0, "not_installed": 1,
				"cells": []any{map[string]any{"key": "codex", "version": nil, "status": "not_installed", "runs": nil}}},
			map[string]any{"id": "B-9", "machine": "lena-kitchen-9", "repository": "moyn-dev/sandcastle-incus",
				"known": map[string]any{"state": "current", "observed_at": "2026-12-23T14:00:00Z"}, "behind": 0,
				"cells": []any{map[string]any{"key": "codex", "version": "0.180.0", "status": "up_to_date", "runs": nil}}},
		},
		"waiting": []any{map[string]any{"box_id": "B-7", "machine": "lena-kitchen-7", "provider": "codex", "slug": "gpt-6",
			"model": "GPT-6", "needs": "0.180.0", "has": "0.174.0", "installed": "0.174.0", "checked_at": "2026-12-23T09:00:00Z", "installed_suffices": false}},
		"failed_updates": []any{map[string]any{"box_id": "B-7", "machine": "lena-kitchen-7", "label": "Codex", "tool": "codex",
			"wanted": "0.180.0", "why": "did not install: error: download failed", "keeps": "0.174.0", "job": 41, "ended_at": "2026-12-23T13:00:00Z"}},
		"image": map[string]any{"alias": "kitchen-box-latest", "build": "kitchen-box-20261222-100000", "fingerprint": "f3",
			"built_at": "2026-12-22T10:00:00Z", "tools": map[string]any{"codex": "0.178.0"}, "read_at": "2026-12-23T14:00:00Z", "failed_at": nil, "error": nil},
		"image_history": map[string]any{
			"box_image": []any{
				map[string]any{"alias": "kitchen-box-20261224-100000", "fingerprint": "f4", "built_at": "2026-12-24T10:00:00Z", "in_use": true, "gone_at": nil,
					"recorded": true, "since": "kitchen-box-20261222-100000", "moves": []any{map[string]any{"key": "codex", "label": "Codex", "from": "0.178.0", "to": "0.180.0", "releases": []any{}, "releases_total": 2}}},
				map[string]any{"alias": "kitchen-box-20261222-100000", "fingerprint": "f3", "built_at": "2026-12-22T10:00:00Z", "in_use": false, "gone_at": nil,
					"recorded": false, "since": nil, "moves": []any{}},
			},
			"repositories": []any{map[string]any{"repository": "moyn-dev/sandcastle-incus", "builds": []any{}}},
			"read_at":      "2026-12-24T11:00:00Z",
		},
		"upstream":         map[string]any{"checked_at": "2026-12-23T11:00:00Z", "never_asked": false, "error": "npm registry (npm:t3): did not answer"},
		"failures":         []any{map[string]any{"source": "npm registry (npm:t3)", "checked_at": "2026-12-23T14:30:00Z", "answered_at": "2026-12-23T11:00:00Z", "error": "did not answer"}},
		"states_as_of":     "2026-12-23T14:00:00Z",
		"sandcastle_error": nil,
		"github_error":     nil,
	}
}

func toolsKitchen(t *testing.T) *fakeKitchen {
	t.Helper()
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/tools", func(call fakeKitchenCall) (int, any) {
		if call.Query.Get("boxes") == "others" {
			return 200, toolsOverview("others")
		}
		return 200, toolsOverview("mine")
	})
	return kitchen
}

func TestKitchenToolsPrintsToolsFailuresWaitingModelsAndBoxesBehind(t *testing.T) {
	kitchen := toolsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "tools")

	if err != nil {
		t.Fatalf("sc kitchen tools: %v (stderr %q)", err, stderr)
	}
	for _, want := range []string{
		"Tools, over Boxes yours (states as of 2026-12-23T14:00:00Z)",
		"Codex",
		"0.180.0 2026-12-20T08:00:00Z",
		"0.1.17 found 2026-12-19T00:00:00Z",
		"- (not recorded for this build)",
		"1 behind / 1 last known / 1 not installed / 0 restart T3 / 1 unknown",
		"0 behind / 0 last known / 0 not installed / 1 restart T3 / 1 unknown",
		"lena-kitchen-8 (B-8) moyn-dev/sandcastle-incus\n    Codex not installed → 0.180.0",
		"Box image: kitchen-box-latest names kitchen-box-20261222-100000",
		"Lookups that failed:\n  npm registry (npm:t3): did not answer (asked 2026-12-23T14:30:00Z; last answer 2026-12-23T11:00:00Z",
		"Waiting for an update:\n  GPT-6 gpt-6 needs codex 0.180.0, on 1 Box(es):\n    lena-kitchen-7 (B-7): T3 found 0.174.0",
		"Boxes to relaunch or whose T3 to restart: 2 of 3",
		"Image history:\n  Box image:\n    kitchen-box-20261224-100000, built 2026-12-24T10:00:00Z, new Boxes start from it\n      Codex 0.178.0 → 0.180.0 (2 releases)\n    kitchen-box-20261222-100000, built 2026-12-22T10:00:00Z: versions not recorded for this build\n  Repository image of moyn-dev/sandcastle-incus:\n",
		"Failed updates:\n  lena-kitchen-7 (B-7): Codex stayed at 0.174.0, 0.180.0 did not arrive: did not install: error: download failed (job 41, 2026-12-23T13:00:00Z)",
		"lena-kitchen-7 (B-7) moyn-dev/sandcastle-incus",
		"    Codex 0.174.0 → 0.180.0",
		"    T3?]0;owned? 0.1.17 installed, T3 still uses 0.1.13: restart T3",
	} {
		if !strings.Contains(stdout, want) {
			t.Errorf("stdout lacks %q:\n%s", want, stdout)
		}
	}
	if strings.Contains(stdout, "lena-kitchen-9") {
		t.Errorf("a Box that is up to date is listed as behind:\n%s", stdout)
	}
	if strings.ContainsRune(stdout, '\x1b') || !strings.Contains(stdout, "T3?]0;owned?") {
		t.Errorf("a control character reached the terminal:\n%q", stdout)
	}
	if len(kitchen.calls) != 1 || kitchen.calls[0] != "GET /api/cli/tools" {
		t.Fatalf("calls = %v", kitchen.calls)
	}
}

func TestKitchenToolsOthersAsksForTheOthersBoxesAndJSONIsTheKitchensAnswer(t *testing.T) {
	kitchen := toolsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "tools", "--others", "--json")

	if err != nil {
		t.Fatal(err)
	}
	var answer map[string]any
	if err := json.Unmarshal([]byte(stdout), &answer); err != nil || answer["scope"] != "others" {
		t.Fatalf("--json = %q (%v)", stdout, err)
	}
	if _, ok := answer["waiting"]; !ok {
		t.Fatalf("--json dropped a field of the Kitchen's answer: %q", stdout)
	}
	if len(kitchen.calls) != 1 || kitchen.calls[0] != "GET /api/cli/tools?boxes=others" {
		t.Fatalf("calls = %v", kitchen.calls)
	}
}

func TestKitchenToolsSaysAKitchenWithoutTheToolsPageIsOlder(t *testing.T) {
	run := newKitchenRun(t, newFakeKitchen(t))
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "tools")

	if err == nil || !strings.Contains(err.Error(), "older than this sc") {
		t.Fatalf("err = %v, stdout %q", err, stdout)
	}
}

func TestStampAgeSaysHowLongAgo(t *testing.T) {
	now := time.Date(2026, 12, 23, 14, 0, 0, 0, time.UTC)
	for stamp, want := range map[string]string{
		"2026-12-23T11:00:00Z": "2026-12-23T11:00:00Z (3h ago)",
		"2026-12-23T13:45:00Z": "2026-12-23T13:45:00Z (15m ago)",
		"2026-12-20T14:00:00Z": "2026-12-20T14:00:00Z (3d ago)",
		"not a time":           "not a time",
	} {
		if got := stampAge(stamp, now); got != want {
			t.Errorf("stampAge(%q) = %q, want %q", stamp, got, want)
		}
	}
}
