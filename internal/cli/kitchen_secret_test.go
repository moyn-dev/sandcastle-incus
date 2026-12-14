package cli

import (
	"context"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

const testSecretValue = "sk-live-RepositorySecret-0123456789"

func secretsKitchen(t *testing.T) (*fakeKitchen, *[]string) {
	t.Helper()
	kitchen := newFakeKitchen(t)
	var values []string
	kitchen.handleNeedingGitHub("GET", "/cli/repositories/{owner}/{repo}/secrets", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]any{
			"repository": call.Params["owner"] + "/" + call.Params["repo"],
			"file":       map[string]any{"state": "read"},
			"asked": []any{
				map[string]any{"name": "API_KEY", "description": "the key of the test API", "required": true, "value": map[string]any{"set_by": "alice", "set_at": "2026-12-06 10:00:00"}},
				map[string]any{"name": "MIRROR_TOKEN", "description": "a token for the mirror", "required": false, "value": nil},
			},
			"others": []any{
				map[string]any{"name": "LEFT_OVER", "value": map[string]any{"set_by": "bob", "set_at": "2026-12-01 09:00:00"}},
			},
		}
	})
	kitchen.handleNeedingGitHub("PUT", "/cli/repositories/{owner}/{repo}/secrets/{name}", func(call fakeKitchenCall) (int, any) {
		value, _ := call.Body["value"].(string)
		values = append(values, value)
		if len(value) < 8 {
			return 422, map[string]any{"error": "A value needs at least 8 characters on each line, so a Launch's log can hide it.", "field": "value"}
		}
		return 200, map[string]any{"name": call.Params["name"], "set": true}
	})
	kitchen.handleNeedingGitHub("DELETE", "/cli/repositories/{owner}/{repo}/secrets/{name}", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]any{"name": call.Params["name"], "had_value": call.Params["name"] == "API_KEY"}
	})
	return kitchen, &values
}

func inClone(t *testing.T, origin string) {
	t.Helper()
	previous := gitOriginURL
	t.Cleanup(func() { gitOriginURL = previous })
	gitOriginURL = func(context.Context) (string, error) { return origin, nil }
}

func pipedStdin(run *kitchenRun, text string) {
	run.config.stdin = strings.NewReader(text)
	run.config.stdinIsTerminal = func(io.Reader) bool { return false }
}

func typedStdin(run *kitchenRun, text string) {
	run.config.stdin = strings.NewReader(text)
	run.config.stdinIsTerminal = func(io.Reader) bool { return true }
}

func TestKitchenSecretListPrintsNamesAndWhoSetThem(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	inClone(t, "git@github.com:moyn-dev/kitchen.git")

	stdout, _, err := run.sc("kitchen", "secret", "list")

	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"Secrets of moyn-dev/kitchen:", "API_KEY", "required", "set by alice at 2026-12-06 10:00:00", "MIRROR_TOKEN", "no value", "LEFT_OVER", "not asked", "set by bob"} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("missing %q in:\n%s", want, stdout)
		}
	}
	if kitchen.calls[0] != "GET /api/cli/repositories/moyn-dev/kitchen/secrets" {
		t.Fatalf("asked %v", kitchen.calls)
	}
	if strings.Contains(stdout, "does not know") {
		t.Fatalf("a file without unknown tables or keys is listed with a warning:\n%s", stdout)
	}
}

func TestKitchenSecretListNamesWhatTheKitchenLeavesOut(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/repositories/{owner}/{repo}/secrets", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]any{
			"repository": "moyn-dev/kitchen",
			"file":       map[string]any{"state": "read", "left_out": []any{"[network]", "[features] gpu"}},
			"asked":      []any{},
			"others":     []any{},
		}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "secret", "list", "--repo", "moyn-dev/kitchen")

	if err != nil {
		t.Fatal(err)
	}
	want := "The kitchen-setup.toml of moyn-dev/kitchen has what this Kitchen does not know, and a Launch leaves it out: [network], [features] gpu\n" +
		"Secrets of moyn-dev/kitchen:\nIts kitchen-setup.toml asks for none, and none has a value."
	if stdout != want && stdout != want+"\n" {
		t.Fatalf("got:\n%s", stdout)
	}
}

func TestKitchenSecretListJSONIsTheKitchensAnswer(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "secret", "list", "--repo", "moyn-dev/widgets", "--json")

	if err != nil {
		t.Fatal(err)
	}
	var listed map[string]any
	if err := json.Unmarshal([]byte(stdout), &listed); err != nil {
		t.Fatalf("%v in %s", err, stdout)
	}
	if listed["repository"] != "moyn-dev/widgets" {
		t.Fatalf("repository %v", listed["repository"])
	}
	asked := listed["asked"].([]any)
	if len(asked) != 2 || asked[1].(map[string]any)["value"] != nil || asked[0].(map[string]any)["value"].(map[string]any)["set_by"] != "alice" {
		t.Fatalf("asked %v", asked)
	}
	if others := listed["others"].([]any); len(others) != 1 {
		t.Fatalf("others %v", others)
	}
}

func TestKitchenSecretListSignsInOnFirstUse(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)

	if _, _, err := run.sc("kitchen", "secret", "list", "--repo", "moyn-dev/kitchen"); err != nil {
		t.Fatal(err)
	}
	if len(run.opened) != 1 || len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" {
		t.Fatalf("want one new sign-in: opened %v, sign-ins %v", run.opened, kitchen.signIns)
	}
}

func TestKitchenSecretListRenewsTheGrantOn428(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	_, stderr, err := run.sc("kitchen", "secret", "list", "--repo", "moyn-dev/kitchen")

	if err != nil {
		t.Fatal(err)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token || !strings.Contains(stderr, kitchenReadRenewal) {
		t.Fatalf("want a renewal of %s: %v, stderr %q", token, kitchen.signIns, stderr)
	}
}

func TestKitchenSecretListOutsideACloneNeedsRepo(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	inClone(t, "")

	_, _, err := run.sc("kitchen", "secret", "list")

	if err == nil || !strings.Contains(err.Error(), "--repo owner/repo") {
		t.Fatalf("want a hint at --repo, got %v", err)
	}
	if _, _, err := run.sc("kitchen", "secret", "list", "--repo", "kitchen"); err == nil {
		t.Fatal("--repo kitchen is no owner/repo")
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("asked the Kitchen: %v", kitchen.calls)
	}
}

func TestKitchenSecretSetSendsStdinAndNeverPrintsTheValue(t *testing.T) {
	kitchen, values := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	pipedStdin(run, testSecretValue+"\n")

	stdout, stderr, err := run.sc("kitchen", "secret", "set", "API_KEY", "--repo", "moyn-dev/kitchen")

	if err != nil {
		t.Fatal(err)
	}
	if len(*values) != 1 || (*values)[0] != testSecretValue {
		t.Fatalf("sent %q, want the value without its newline", *values)
	}
	if strings.TrimSpace(stdout) != "API_KEY is set for moyn-dev/kitchen." {
		t.Fatalf("stdout %q", stdout)
	}
	if strings.Contains(stdout+stderr, testSecretValue) {
		t.Fatalf("the value was printed: %q %q", stdout, stderr)
	}
	if kitchen.calls[0] != "PUT /api/cli/repositories/moyn-dev/kitchen/secrets/API_KEY" {
		t.Fatalf("asked %v", kitchen.calls)
	}
}

func TestKitchenSecretSetAsksOnATerminalWithoutShowingTheValue(t *testing.T) {
	kitchen, values := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	typedStdin(run, testSecretValue+"\nmore that is not the value\n")

	stdout, stderr, err := run.sc("kitchen", "secret", "set", "API_KEY", "--repo", "moyn-dev/kitchen", "--json")

	if err != nil {
		t.Fatal(err)
	}
	if len(*values) != 1 || (*values)[0] != testSecretValue {
		t.Fatalf("sent %q", *values)
	}
	if !strings.Contains(stderr, "Value of API_KEY (not shown):") || strings.Contains(stderr, testSecretValue) {
		t.Fatalf("stderr %q", stderr)
	}
	var set map[string]any
	if err := json.Unmarshal([]byte(stdout), &set); err != nil || set["name"] != "API_KEY" || set["set"] != true || len(set) != 2 {
		t.Fatalf("stdout %q: %v", stdout, err)
	}
}

func TestKitchenSecretSetReadsAFile(t *testing.T) {
	kitchen, values := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	pipedStdin(run, "")
	file := filepath.Join(t.TempDir(), "key")
	key := "-----BEGIN KEY-----\n0123456789abcdef\n-----END KEY-----"
	if err := os.WriteFile(file, []byte(key+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}

	if _, _, err := run.sc("kitchen", "secret", "set", "DEPLOY_KEY", "--repo", "moyn-dev/kitchen", "--from-file", file); err != nil {
		t.Fatal(err)
	}
	if len(*values) != 1 || (*values)[0] != key {
		t.Fatalf("sent %q", *values)
	}
}

func TestKitchenSecretSetRefusesAnEmptyValueBeforeAskingTheKitchen(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	pipedStdin(run, "\n")

	_, _, err := run.sc("kitchen", "secret", "set", "API_KEY", "--repo", "moyn-dev/kitchen")

	if err == nil || !strings.Contains(err.Error(), "empty") {
		t.Fatalf("want an empty value refused, got %v", err)
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("asked the Kitchen: %v", kitchen.calls)
	}
}

func TestKitchenSecretSetShowsTheKitchensRefusalAndNotTheValue(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	pipedStdin(run, "short")

	stdout, stderr, err := run.sc("kitchen", "secret", "set", "API_KEY", "--repo", "moyn-dev/kitchen")

	if err == nil || !strings.Contains(err.Error(), "at least 8 characters") || strings.Contains(err.Error(), "short") {
		t.Fatalf("want the Kitchen's 422, got %v", err)
	}
	if strings.Contains(stdout+stderr, "short") {
		t.Fatalf("the value was printed: %q %q", stdout, stderr)
	}
}

func TestKitchenSecretSetRenewsTheGrantOn428(t *testing.T) {
	kitchen, values := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)
	pipedStdin(run, testSecretValue)

	if _, _, err := run.sc("kitchen", "secret", "set", "API_KEY", "--repo", "moyn-dev/kitchen"); err != nil {
		t.Fatal(err)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token || len(*values) != 1 {
		t.Fatalf("renewal %v, values sent %d", kitchen.signIns, len(*values))
	}
}

func TestKitchenSecretUnsetRefusesWithoutYesAndWithoutATerminal(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	pipedStdin(run, "")

	_, _, err := run.sc("kitchen", "secret", "unset", "API_KEY", "--repo", "moyn-dev/kitchen")

	if err == nil || !strings.Contains(err.Error(), "without --yes") {
		t.Fatalf("want a refusal, got %v", err)
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("asked the Kitchen: %v", kitchen.calls)
	}
}

func TestKitchenSecretUnsetAsksOnATerminal(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	typedStdin(run, "n\n")
	_, stderr, err := run.sc("kitchen", "secret", "unset", "API_KEY", "--repo", "moyn-dev/kitchen")
	if err == nil || !strings.Contains(stderr, "Remove the value of API_KEY from moyn-dev/kitchen?") || len(kitchen.calls) != 0 {
		t.Fatalf("a no removed it: %v, stderr %q, calls %v", err, stderr, kitchen.calls)
	}

	typedStdin(run, "y\n")
	stdout, _, err := run.sc("kitchen", "secret", "unset", "API_KEY", "--repo", "moyn-dev/kitchen")
	if err != nil || strings.TrimSpace(stdout) != "API_KEY has no value now." {
		t.Fatalf("unset: %v %q", err, stdout)
	}
	if kitchen.calls[0] != "DELETE /api/cli/repositories/moyn-dev/kitchen/secrets/API_KEY" {
		t.Fatalf("asked %v", kitchen.calls)
	}
}

func TestKitchenSecretUnsetWithYesPrintsJSON(t *testing.T) {
	kitchen, _ := secretsKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	pipedStdin(run, "")

	stdout, _, err := run.sc("kitchen", "secret", "unset", "MIRROR_TOKEN", "--repo", "moyn-dev/kitchen", "--yes", "--json")

	if err != nil {
		t.Fatal(err)
	}
	var unset map[string]any
	if err := json.Unmarshal([]byte(stdout), &unset); err != nil || unset["name"] != "MIRROR_TOKEN" || unset["had_value"] != false {
		t.Fatalf("stdout %q: %v", stdout, err)
	}
	stdout, _, err = run.sc("kitchen", "secret", "unset", "MIRROR_TOKEN", "--repo", "moyn-dev/kitchen", "-y")
	if err != nil || strings.TrimSpace(stdout) != "MIRROR_TOKEN had no value." {
		t.Fatalf("text: %v %q", err, stdout)
	}
}

// Decision 4 of kitchen ADR-0002: with 1Password each asked name says where a
// Box gets its value, and a value set in the Kitchen wins.
func TestKitchenSecretListSaysWhereEachValueComesFrom(t *testing.T) {
	kitchen := newFakeKitchen(t)
	alice := map[string]any{"set_by": "alice", "set_at": "2026-12-06 10:00:00"}
	kitchen.handleNeedingGitHub("GET", "/cli/repositories/{owner}/{repo}/secrets", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]any{
			"repository": "moyn-dev/kitchen",
			"file":       map[string]any{"state": "read"},
			"asked": []any{
				map[string]any{"name": "API_KEY", "description": "d", "required": true, "value": alice, "one_password": map[string]any{"state": "holds"}},
				map[string]any{"name": "DEPLOY_KEY", "description": "d", "required": true, "value": alice, "one_password": map[string]any{"state": "lacks", "why": "The item has no field DEPLOY_KEY."}},
				map[string]any{"name": "MIRROR_TOKEN", "description": "d", "required": false, "value": nil, "one_password": map[string]any{"state": "holds"}},
				map[string]any{"name": "SENTRY_DSN", "description": "d", "required": false, "value": nil, "one_password": map[string]any{"state": "lacks", "why": "The vault has no item titled moyn-dev/kitchen."}},
				map[string]any{"name": "SLACK_URL", "description": "d", "required": true, "value": nil, "one_password": map[string]any{"state": "unanswered", "why": "1Password did not answer."}},
			},
			"others": []any{},
		}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "secret", "list", "--repo", "moyn-dev/kitchen")

	if err != nil {
		t.Fatal(err)
	}
	rows := map[string]string{}
	for _, line := range strings.Split(stdout, "\n") {
		if name, _, ok := strings.Cut(line, " "); ok {
			rows[name] = line
		}
	}
	for name, want := range map[string]string{
		"API_KEY":      "set in the Kitchen by alice at 2026-12-06 10:00:00, hides 1Password's",
		"DEPLOY_KEY":   "set in the Kitchen by alice at 2026-12-06 10:00:00",
		"MIRROR_TOKEN": "from 1Password",
		"SENTRY_DSN":   "no value. The vault has no item titled moyn-dev/kitchen.",
		"SLACK_URL":    "no value. 1Password did not answer.",
	} {
		if !strings.Contains(rows[name], want) {
			t.Errorf("%s: %q lacks %q", name, rows[name], want)
		}
	}
	if strings.Contains(rows["DEPLOY_KEY"], "hides") {
		t.Errorf("1Password lacks DEPLOY_KEY, so the Kitchen's value hides nothing: %q", rows["DEPLOY_KEY"])
	}

	stdout, _, err = run.sc("kitchen", "secret", "list", "--repo", "moyn-dev/kitchen", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var listed struct {
		Asked []map[string]any `json:"asked"`
	}
	if err := json.Unmarshal([]byte(stdout), &listed); err != nil {
		t.Fatal(err)
	}
	if source := listed.Asked[4]["one_password"].(map[string]any); source["state"] != "unanswered" || source["why"] != "1Password did not answer." {
		t.Fatalf("--json must carry the Kitchen's one_password as it came: %v", listed.Asked[4])
	}
}
