package cli

import (
	"encoding/json"
	"maps"
	"reflect"
	"strings"
	"testing"
)

func meRoute(kitchen *fakeKitchen) {
	kitchen.handle("GET", "/cli/me", func(call fakeKitchenCall) (int, any) {
		github := "needed"
		if kitchen.grants[call.Token] {
			github = "ready"
		}
		return 200, map[string]any{"login": "alice", "kitchen_admin": false, "github": github, "version": "1.2.3", "org": "moyn-dev"}
	})
}

func TestKitchenStatusSignsInOnFirstUseAndSaysWhoYouAre(t *testing.T) {
	kitchen := newFakeKitchen(t)
	meRoute(kitchen)
	run := newKitchenRun(t, kitchen)

	stdout, stderr, err := run.sc("kitchen", "status")
	if err != nil {
		t.Fatalf("status: %v\n%s", err, stderr)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" || len(run.opened) != 1 {
		t.Fatalf("sign-ins %q, opened %q; want one new sign-in through the browser", kitchen.signIns, run.opened)
	}
	for _, want := range []string{"Signed in as:     alice", "GitHub access:    ready", "Kitchen admin:    no", "Organization:     moyn-dev", "Kitchen version:  1.2.3", kitchen.server.URL} {
		if !strings.Contains(stdout, want) {
			t.Errorf("stdout lacks %q:\n%s", want, stdout)
		}
	}
}

func TestKitchenStatusNamesANetworkAdmissionInsteadOfTheOrganization(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/me", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"login": "nina", "kitchen_admin": false, "github": "ready", "version": "1.2.3", "org": "moyn-dev", "admission": "network"}
	})
	kitchen.handleNeedingGitHub("GET", "/cli/admin/github-app", func(fakeKitchenCall) (int, any) {
		answer := maps.Clone(gitHubAppAnswer)
		answer["admission"] = "network"
		return 200, answer
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "status")
	if err != nil {
		t.Fatalf("status: %v\n%s", err, stderr)
	}
	if !strings.Contains(stdout, "Admission:        network\n") || strings.Contains(stdout, "Organization:") {
		t.Errorf("status names the organization, not the admission:\n%s", stdout)
	}
	stdout, stderr, err = run.sc("kitchen", "github-app")
	if err != nil {
		t.Fatalf("github-app: %v\n%s", err, stderr)
	}
	if want := "Admission:      network; everyone who reaches the Kitchen signs in"; !strings.Contains(stdout, want) {
		t.Errorf("stdout lacks %q:\n%s", want, stdout)
	}
}

func TestTheSignInOpensTheLinkWithTheCodeFilledIn(t *testing.T) {
	for _, tc := range []struct {
		name            string
		withoutCodeLink bool
		opens, says     string
	}{
		{"code in the link", false, "/cli?code=ABCD-EFGH", "and approve if it shows the code ABCD-EFGH."},
		{"Kitchen from before the link", true, "/cli", "and enter the code ABCD-EFGH."},
	} {
		t.Run(tc.name, func(t *testing.T) {
			kitchen := newFakeKitchen(t)
			kitchen.withoutCodeLink = tc.withoutCodeLink
			meRoute(kitchen)
			run := newKitchenRun(t, kitchen)

			_, stderr, err := run.sc("kitchen", "status")
			if err != nil {
				t.Fatalf("status: %v\n%s", err, stderr)
			}
			link := kitchen.server.URL + tc.opens
			if !reflect.DeepEqual(run.opened, []string{link}) {
				t.Fatalf("opened %q, want %q", run.opened, link)
			}
			if want := "open " + link + "\n" + tc.says; !strings.Contains(stderr, want) {
				t.Errorf("stderr lacks %q:\n%s", want, stderr)
			}
		})
	}
}

func TestKitchenStatusJSONIsTheKitchensAnswer(t *testing.T) {
	kitchen := newFakeKitchen(t)
	meRoute(kitchen)
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	stdout, stderr, err := run.sc("kitchen", "status", "--json")
	if err != nil {
		t.Fatalf("status: %v\n%s", err, stderr)
	}
	var got map[string]any
	if err := json.Unmarshal([]byte(stdout), &got); err != nil {
		t.Fatalf("stdout is no JSON: %v\n%s", err, stdout)
	}
	want := map[string]any{"login": "alice", "kitchen_admin": false, "github": "needed", "version": "1.2.3", "org": "moyn-dev"}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v, want %v", got, want)
	}
	if len(kitchen.signIns) != 0 {
		t.Fatalf("status renewed the grant (%q); it only reports that it is needed", kitchen.signIns)
	}
}

func TestKitchenSignInSignsInWithoutAToken(t *testing.T) {
	kitchen := newFakeKitchen(t)
	meRoute(kitchen)
	run := newKitchenRun(t, kitchen)

	stdout, stderr, err := run.sc("kitchen", "sign-in", "--json")
	if err != nil {
		t.Fatalf("sign-in: %v\n%s", err, stderr)
	}
	if !reflect.DeepEqual(kitchen.signIns, []string{""}) {
		t.Fatalf("sign-ins %q, want one new sign-in", kitchen.signIns)
	}
	if token := readKitchenToken(kitchenTokenPath(run.config), kitchen.server.URL); token != "kct_1" {
		t.Fatalf("sc keeps %q, want the new token kct_1", token)
	}
	if !strings.Contains(stdout, `"github": "ready"`) {
		t.Fatalf("stdout:\n%s", stdout)
	}
}

func TestKitchenSignInSaysWhenGitHubsRateLimitEnds(t *testing.T) {
	const sentence = "GitHub's rate limit for your account is used up, so try again after 14:23 UTC, in 23 minutes."
	for _, args := range [][]string{{"kitchen", "sign-in"}, {"kitchen", "sign-in", "--json"}} {
		kitchen := newFakeKitchen(t)
		kitchen.rateLimited = sentence
		meRoute(kitchen)
		run := newKitchenRun(t, kitchen)

		stdout, _, err := run.sc(args...)

		if err == nil || err.Error() != sentence {
			t.Errorf("%v: sc ends with %v, want the Kitchen's sentence and nothing around it", args, err)
		}
		if stdout != "" {
			t.Errorf("%v: stdout has %q, want nothing: the sentence is an error", args, stdout)
		}
		if token := readKitchenToken(kitchenTokenPath(run.config), kitchen.server.URL); token != "" {
			t.Errorf("%v: sc keeps the token %q of a sign-in that was not approved", args, token)
		}
	}
}

func TestKitchenSignInRenewsAGrantThatIsGone(t *testing.T) {
	kitchen := newFakeKitchen(t)
	meRoute(kitchen)
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	stdout, stderr, err := run.sc("kitchen", "sign-in")
	if err != nil {
		t.Fatalf("sign-in: %v\n%s", err, stderr)
	}
	if !reflect.DeepEqual(kitchen.signIns, []string{token}) {
		t.Fatalf("sign-ins %q, want the renewal of %s", kitchen.signIns, token)
	}
	if !kitchen.grants[token] || !strings.Contains(stdout, "GitHub access:    ready") {
		t.Fatalf("the grant is not back:\n%s", stdout)
	}
}

func TestKitchenSignInLeavesAGoodSignInAlone(t *testing.T) {
	kitchen := newFakeKitchen(t)
	meRoute(kitchen)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, stderr, err := run.sc("kitchen", "sign-in")
	if err != nil {
		t.Fatalf("sign-in: %v\n%s", err, stderr)
	}
	if len(kitchen.signIns) != 0 || len(run.opened) != 0 {
		t.Fatalf("sign-ins %q, opened %q; want none", kitchen.signIns, run.opened)
	}
	if !strings.Contains(stderr, "Already signed in to the Kitchen as alice.") {
		t.Fatalf("stderr:\n%s", stderr)
	}
}

func TestKitchenSignInReplacesATokenTheKitchenForgot(t *testing.T) {
	kitchen := newFakeKitchen(t)
	meRoute(kitchen)
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.tokens, token)

	if _, stderr, err := run.sc("kitchen", "sign-in"); err != nil {
		t.Fatalf("sign-in: %v\n%s", err, stderr)
	}
	if !reflect.DeepEqual(kitchen.signIns, []string{""}) {
		t.Fatalf("sign-ins %q, want one new sign-in", kitchen.signIns)
	}
	if kept := readKitchenToken(kitchenTokenPath(run.config), kitchen.server.URL); kept == token || kept == "" {
		t.Fatalf("sc keeps %q, want a new token", kept)
	}
}

var gitHubAppAnswer = map[string]any{
	"sign_in": "stored",
	"org":     "moyn-dev",
	"app": map[string]any{
		"name": "Kitchen moyn-dev", "slug": "kitchen-moyn-dev", "app_id": 9001, "owner": "moyn-dev",
		"html_url": "https://github.com/apps/kitchen-moyn-dev", "client_id": "Iv23-stored",
		"created_at": "2026-12-01T00:00:00Z", "install_url": "https://github.com/apps/kitchen-moyn-dev/installations/new",
	},
	"installations": []any{map[string]any{
		"account": "moyn-dev", "repository_selection": "selected", "repositories": []any{"moyn-dev/kitchen"},
		"repositories_not_named": 2, "suspended": false, "missing_permissions": []any{"members: read"},
	}},
	"missing":      []any{"The App is not installed on moyn-dev/other, which has a Box."},
	"reviews":      "A pull request opened from a Box is authored by this App, not by the person who launched the Box.",
	"box_token":    "launcher",
	"github_error": nil,
	"webhook_url":  "https://kitchen.example.dev/api/github/webhook",
	"setup_url":    "https://kitchen.example.dev/setup/github-app?replace=true",
}

func TestKitchenGitHubAppShowsThePageAndTheSetupLink(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/admin/github-app", func(fakeKitchenCall) (int, any) {
		return 200, gitHubAppAnswer
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "github-app")
	if err != nil {
		t.Fatalf("github-app: %v\n%s", err, stderr)
	}
	for _, want := range []string{
		"GitHub App:     Kitchen moyn-dev (kitchen-moyn-dev, app ID 9001)",
		"Sign-in:        the App's own client",
		"moyn-dev: 3 selected repositories: moyn-dev/kitchen (2 you cannot read are not named)",
		"not granted: members: read",
		"Box token:      the launcher's own GitHub user token",
		"  - The App is not installed on moyn-dev/other, which has a Box.",
		"Reviews:\n  A pull request opened from a Box is authored by this App, not by the person who launched the Box.",
		"Put a new App in its place in the browser: https://kitchen.example.dev/setup/github-app?replace=true",
	} {
		if !strings.Contains(stdout, want) {
			t.Errorf("stdout lacks %q:\n%s", want, stdout)
		}
	}

	stdout, _, err = run.sc("kitchen", "github-app", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var got map[string]any
	if err := json.Unmarshal([]byte(stdout), &got); err != nil {
		t.Fatalf("stdout is no JSON: %v\n%s", err, stdout)
	}
	want, _ := json.Marshal(gitHubAppAnswer)
	var wanted map[string]any
	_ = json.Unmarshal(want, &wanted)
	if !reflect.DeepEqual(got, wanted) {
		t.Fatalf("--json is not the Kitchen's answer:\n%s", stdout)
	}
}

// A network Kitchen names each installation's account type and says how to
// make the App public (#407).
func TestKitchenGitHubAppOnANetworkKitchenSaysHowToMakeTheAppPublic(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/admin/github-app", func(fakeKitchenCall) (int, any) {
		answer := map[string]any{}
		for key, value := range gitHubAppAnswer {
			answer[key] = value
		}
		answer["admission"] = "network"
		answer["installations"] = []any{
			map[string]any{"account": "moyn-dev", "account_type": "organization", "repository_selection": "all", "repositories": nil, "repositories_not_named": 0, "suspended": false, "missing_permissions": []any{}},
			map[string]any{"account": "lena", "account_type": "user", "repository_selection": "all", "repositories": nil, "repositories_not_named": 0, "suspended": false, "missing_permissions": []any{}},
		}
		answer["make_public"] = map[string]any{
			"url":      "https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/advanced",
			"sentence": "Any GitHub account installs the App only when it is public.",
		}
		return 200, answer
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "github-app")
	if err != nil {
		t.Fatalf("github-app: %v\n%s", err, stderr)
	}
	for _, want := range []string{
		"Install it:     https://github.com/apps/kitchen-moyn-dev/installations/new",
		"Make public:    https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/advanced",
		"  moyn-dev (organization): all repositories",
		"  lena (personal account): all repositories",
		"Make public:\n  Any GitHub account installs the App only when it is public.",
	} {
		if !strings.Contains(stdout, want) {
			t.Errorf("stdout lacks %q:\n%s", want, stdout)
		}
	}
}

func TestKitchenGitHubAppWithoutAnApp(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/admin/github-app", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{
			"sign_in": "missing", "org": "moyn-dev", "app": nil, "installations": []any{},
			"missing":      []any{"The Kitchen has no GitHub App, so nobody can sign in."},
			"github_error": nil, "webhook_url": "https://k/api/github/webhook", "setup_url": "https://k/setup/github-app?replace=true",
		}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("kitchen", "github-app")
	if err != nil {
		t.Fatalf("github-app: %v\n%s", err, stderr)
	}
	for _, want := range []string{"GitHub App:     none", "Sign-in:        none, so nobody can sign in", "Set up the GitHub App in the browser: https://k/setup/github-app?replace=true"} {
		if !strings.Contains(stdout, want) {
			t.Errorf("stdout lacks %q:\n%s", want, stdout)
		}
	}
	if strings.Contains(stdout, "Installations:") {
		t.Errorf("no App, so no installations to list:\n%s", stdout)
	}
}

func TestKitchenGitHubAppRenewsTheGrantOn428(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("GET", "/cli/admin/github-app", func(fakeKitchenCall) (int, any) {
		return 200, gitHubAppAnswer
	})
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	if _, stderr, err := run.sc("kitchen", "github-app"); err != nil {
		t.Fatalf("github-app: %v\n%s", err, stderr)
	}
	if !reflect.DeepEqual(kitchen.signIns, []string{token}) {
		t.Fatalf("sign-ins %q, want the renewal of %s", kitchen.signIns, token)
	}
}

func TestKitchenGitHubAppRefusesSomeoneWhoIsNoAdmin(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("GET", "/cli/admin/github-app", func(fakeKitchenCall) (int, any) {
		return 403, map[string]any{"error": "You see this, and you may not do that to it."}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "github-app")
	if err == nil || !strings.Contains(err.Error(), "for Kitchen admins") {
		t.Fatalf("err %v, want the refusal for non-admins", err)
	}
	if stdout != "" {
		t.Fatalf("stdout %q, want nothing", stdout)
	}
}
