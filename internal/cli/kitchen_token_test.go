package cli

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"
)

// tokensKitchen holds alice's two tokens, the second being the one sc signs
// in with, and answers the three token routes of kitchen/AGENTS.md.
func tokensKitchen(t *testing.T) *fakeKitchen {
	t.Helper()
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/tokens", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"tokens": []map[string]any{
			{"id": 12, "login": "alice", "name": "sc on laptop", "created_at": "2026-12-01T09:00:00Z", "last_used_at": nil, "current": false},
			{"id": 15, "login": "alice", "name": "sc on desk", "created_at": "2026-12-02T09:00:00Z", "last_used_at": "2026-12-06T08:30:00Z", "current": true},
		}}
	})
	kitchen.handle("DELETE", "/cli/tokens/{token}", func(call fakeKitchenCall) (int, any) {
		switch call.Params["token"] {
		case "15":
			return 409, map[string]any{"error": "This is the token sc is signed in with. Run `sc kitchen sign-out` to end it."}
		case "99":
			return 404, map[string]any{"error": "There is no such thing, or you may not see it."}
		}
		return 204, nil
	})
	kitchen.handle("POST", "/cli/admin/revocations", func(call fakeKitchenCall) (int, any) {
		if call.Body["login"] == "mallory" {
			return 403, map[string]any{"error": "Only a Kitchen admin may see or revoke another person's CLI tokens."}
		}
		return 200, map[string]any{"login": call.Body["login"], "tokens": 2, "sessions": 1}
	})
	return kitchen
}

func TestKitchenTokenListShowsIDsAndNoValue(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "token", "list")
	if err != nil {
		t.Fatalf("list: %v\n%s", err, stderr)
	}
	lines := strings.Split(strings.TrimSpace(stdout), "\n")
	if len(lines) != 3 || !strings.HasPrefix(lines[0], "ID") {
		t.Fatalf("want a heading and two tokens:\n%s", stdout)
	}
	if got := strings.Fields(lines[1]); !reflect.DeepEqual(got, []string{"12", "alice", "sc", "on", "laptop", "2026-12-01T09:00:00Z", "never"}) {
		t.Errorf("the unused token: %q", got)
	}
	if !strings.HasPrefix(lines[2], "15 ") || !strings.HasSuffix(lines[2], "2026-12-06T08:30:00Z  this sc") {
		t.Errorf("the token sc holds is not marked: %q", lines[2])
	}
	if strings.Contains(stdout+stderr, token) {
		t.Errorf("the token's value is in the output:\n%s%s", stdout, stderr)
	}
}

func TestKitchenTokenListJSONIsTheKitchensAnswer(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "token", "list", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var got struct {
		Tokens []map[string]any `json:"tokens"`
	}
	if err := json.Unmarshal([]byte(stdout), &got); err != nil || len(got.Tokens) != 2 || got.Tokens[1]["current"] != true || got.Tokens[0]["last_used_at"] != nil {
		t.Fatalf("stdout is not the Kitchen's answer: %v\n%s", err, stdout)
	}
}

func TestKitchenTokenListAsksForALoginOrEveryone(t *testing.T) {
	for _, c := range []struct {
		args []string
		want string
	}{
		{[]string{"--login", "bob smith"}, "GET /api/cli/tokens?login=bob+smith"},
		{[]string{"--all"}, "GET /api/cli/tokens?all=true"},
		{nil, "GET /api/cli/tokens"},
	} {
		kitchen := tokensKitchen(t)
		run := newKitchenRun(t, kitchen)
		run.signedIn()
		if _, stderr, err := run.sc(append([]string{"kitchen", "token", "list"}, c.args...)...); err != nil {
			t.Fatalf("%v: %v\n%s", c.args, err, stderr)
		}
		if len(kitchen.calls) != 1 || kitchen.calls[0] != c.want {
			t.Errorf("%v asked %v, want %s", c.args, kitchen.calls, c.want)
		}
	}

	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	if _, _, err := run.sc("kitchen", "token", "list", "--login", "bob", "--all"); err == nil || len(kitchen.calls) != 0 {
		t.Fatalf("--login with --all: %v, calls %v", err, kitchen.calls)
	}
}

func TestKitchenTokenRevokeRefusesWithoutYesAndWithoutATerminal(t *testing.T) {
	for _, args := range [][]string{{"12"}, {"--login", "bob"}} {
		kitchen := tokensKitchen(t)
		run := newKitchenRun(t, kitchen)
		run.signedIn()
		pipedStdin(run, "")

		_, _, err := run.sc(append([]string{"kitchen", "token", "revoke"}, args...)...)

		if err == nil || !strings.Contains(err.Error(), "without --yes") {
			t.Fatalf("%v: want a refusal, got %v", args, err)
		}
		if len(kitchen.calls) != 0 {
			t.Fatalf("%v asked the Kitchen: %v", args, kitchen.calls)
		}
	}
}

func TestKitchenTokenRevokeAsksOnATerminalAndRevokesEachID(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	typedStdin(run, "n\n")
	_, stderr, err := run.sc("kitchen", "token", "revoke", "12", "13")
	if err == nil || !strings.Contains(stderr, "Revoke CLI token 12, 13?") || len(kitchen.calls) != 0 {
		t.Fatalf("a no revoked: %v, stderr %q, calls %v", err, stderr, kitchen.calls)
	}

	typedStdin(run, "y\n")
	stdout, _, err := run.sc("kitchen", "token", "revoke", "12", "13")
	if err != nil || strings.TrimSpace(stdout) != "Revoked CLI token 12.\nRevoked CLI token 13." {
		t.Fatalf("revoke: %v %q", err, stdout)
	}
	if want := []string{"DELETE /api/cli/tokens/12", "DELETE /api/cli/tokens/13"}; !reflect.DeepEqual(kitchen.calls, want) {
		t.Fatalf("asked %v, want %v", kitchen.calls, want)
	}
}

func TestKitchenTokenRevokeSaysWhichTokenTheKitchenRefused(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "token", "revoke", "15", "--yes")
	if err == nil || !strings.Contains(err.Error(), "CLI token 15") || !strings.Contains(err.Error(), "sc kitchen sign-out") {
		t.Fatalf("the token sc holds: %v", err)
	}
	_, _, err = run.sc("kitchen", "token", "revoke", "99", "--yes")
	if err == nil || !strings.Contains(err.Error(), "CLI token 99") || !strings.Contains(err.Error(), "404") {
		t.Fatalf("another person's token: %v", err)
	}
}

func TestKitchenTokenRevokeChecksItsArgumentsBeforeItAsks(t *testing.T) {
	for _, args := range [][]string{{}, {"12", "--login", "bob"}, {"../me"}, {"0"}, {"twelve"}} {
		kitchen := tokensKitchen(t)
		run := newKitchenRun(t, kitchen)
		run.signedIn()

		_, _, err := run.sc(append([]string{"kitchen", "token", "revoke", "--yes"}, args...)...)

		if err == nil || len(kitchen.calls) != 0 {
			t.Errorf("%v: err %v, calls %v", args, err, kitchen.calls)
		}
	}
}

func TestKitchenTokenRevokeOfALoginSaysThatItKeepsNobodyOut(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	typedStdin(run, "y\n")
	stdout, stderr, err := run.sc("kitchen", "token", "revoke", "--login", "bob")
	if err != nil {
		t.Fatalf("revoke --login: %v\n%s", err, stderr)
	}
	if !strings.Contains(stderr, "Revoke every CLI token of bob and end their browser sessions?") {
		t.Errorf("the question: %q", stderr)
	}
	for _, want := range []string{
		"Revoked 2 CLI token(s) of bob and ended 1 browser session(s).",
		"This does not keep bob out: an active member of the organization signs in again.",
		"remove them from the organization on GitHub",
	} {
		if !strings.Contains(stdout, want) {
			t.Errorf("stdout lacks %q:\n%s", want, stdout)
		}
	}
	if want := []string{"POST /api/cli/admin/revocations"}; !reflect.DeepEqual(kitchen.calls, want) {
		t.Fatalf("asked %v, want %v", kitchen.calls, want)
	}

	stdout, _, err = run.sc("kitchen", "token", "revoke", "--login", "bob", "--yes", "--json")
	var got map[string]any
	if err != nil || json.Unmarshal([]byte(stdout), &got) != nil || !reflect.DeepEqual(got, map[string]any{"login": "bob", "tokens": float64(2), "sessions": float64(1)}) {
		t.Fatalf("--json is not the Kitchen's answer: %v\n%s", err, stdout)
	}
}

func TestKitchenTokenRevokeOfALoginIsForKitchenAdmins(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "token", "revoke", "--login", "mallory", "--yes")

	if err == nil || !strings.Contains(err.Error(), "Only a Kitchen admin") {
		t.Fatalf("want the Kitchen's refusal, got %v", err)
	}
}

// `sc kitchen sign-out` ends the token sc holds and no other.
func TestKitchenSignOutRevokesOnlyTheTokenScHolds(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	held := run.signedIn()
	kitchen.mu.Lock()
	kitchen.tokens["kct_other"] = true
	kitchen.mu.Unlock()

	if _, stderr, err := run.sc("kitchen", "sign-out"); err != nil {
		t.Fatalf("sign-out: %v\n%s", err, stderr)
	}

	if !reflect.DeepEqual(kitchen.revoked, []string{held}) || !kitchen.tokens["kct_other"] {
		t.Fatalf("revoked %v, the other token kept: %v", kitchen.revoked, kitchen.tokens["kct_other"])
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("sign-out asked a token route: %v", kitchen.calls)
	}
}

func TestKitchenTokenRevokeSaysWhatWasRevokedBeforeARefusal(t *testing.T) {
	kitchen := tokensKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "token", "revoke", "12", "99", "13", "--yes")
	if err == nil || !strings.Contains(err.Error(), "Revoked CLI token 12.") || !strings.Contains(err.Error(), "CLI token 99") {
		t.Fatalf("a refusal after a revoked token: %v", err)
	}
	if want := []string{"DELETE /api/cli/tokens/12", "DELETE /api/cli/tokens/99"}; !reflect.DeepEqual(kitchen.calls, want) {
		t.Fatalf("asked %v, want %v", kitchen.calls, want)
	}
}

// A CLI names its own token, so an admin's list shows text another person chose.
func TestKitchenTokenListShowsNoControlCharacterOfAName(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/tokens", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"tokens": []map[string]any{
			{"id": 7, "login": "mallory", "name": "sc\x1b[2J\non\tdesk", "created_at": "2026-12-01T09:00:00Z", "last_used_at": nil, "current": false},
		}}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "token", "list", "--all")
	if err != nil || strings.ContainsAny(stdout, "\x1b") || !strings.Contains(stdout, "sc?[2J?on?desk") {
		t.Fatalf("list: %v %q", err, stdout)
	}
	if lines := strings.Split(strings.TrimSpace(stdout), "\n"); len(lines) != 2 {
		t.Fatalf("a name broke the table into %d lines: %q", len(lines), stdout)
	}
}
