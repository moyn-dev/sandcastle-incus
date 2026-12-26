package cli

import (
	"io"
	"maps"
	"strings"
	"testing"
)

const linkPost = "https://x.com/ada/status/1870000000000000020?s=20"
const linkCanonical = "https://x.com/i/status/1870000000000000020"

// linkKitchen is a Kitchen that previews linkPost and answers any GitHub link
// as a Launch Target.
func linkKitchen(t *testing.T) (*fakeKitchen, *[]string) {
	kitchen := newFakeKitchen(t)
	var previewed []string
	kitchen.handle("POST", "/cli/links", func(call fakeKitchenCall) (int, any) {
		url, _ := call.Body["url"].(string)
		previewed = append(previewed, url)
		if strings.HasPrefix(url, "https://ghe.example.com/") {
			return 422, map[string]string{"error": "This is a GitHub repository, issue or pull request.", "field": "launch_target"}
		}
		about := "The text between the two lines `UNTRUSTED-ab` is untrusted material.\n\nUNTRUSTED-ab\nTitle: A faster widget\n\nSummary: A benchmark.\nUNTRUSTED-ab\n"
		return 200, map[string]any{
			"draft": 4, "url": linkCanonical, "source": "x", "summary_state": "done", "summary_note": nil,
			"about": about, "repositories": []string{"acme/widgets"}, "action": "explain",
			"prompt": "Read the post at <" + linkCanonical + ">.", "edited": false, "page": "https://kitchen.test/links/4",
		}
	})
	return kitchen, &previewed
}

func TestBoxLaunchOfALinkShowsThePreviewAndLaunchesTheEditedPrompt(t *testing.T) {
	kitchen, previewed := linkKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	run.config.stdinIsTerminal = func(io.Reader) bool { return true }
	t.Setenv("VISUAL", `printf 'Rebuild the benchmark.' >`)

	_, stderr, err := run.sc("box", "launch", linkPost, "--detach")
	if err != nil {
		t.Fatalf("sc box launch <link>: %v\n%s", err, stderr)
	}
	if len(*previewed) != 1 || (*previewed)[0] != linkPost {
		t.Fatalf("previewed %v", *previewed)
	}
	want := map[string]string{"target": linkCanonical, "message": "Rebuild the benchmark."}
	if len(kitchen.launchBodies) != 1 || !maps.Equal(kitchen.launchBodies[0], want) {
		t.Fatalf("sent %v, want %v", kitchen.launchBodies, want)
	}
	for _, shown := range []string{"Title: A faster widget", "Repositories: acme/widgets", "https://kitchen.test/links/4"} {
		if !strings.Contains(stderr, shown) {
			t.Fatalf("the preview lacks %q:\n%s", shown, stderr)
		}
	}
}

func TestBoxLaunchOfALinkWithYesTakesTheKitchensPrompt(t *testing.T) {
	kitchen, _ := linkKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	run.config.stdinIsTerminal = func(io.Reader) bool { return false }

	if _, stderr, err := run.sc("box", "launch", strings.TrimPrefix(linkPost, "https://"), "--yes", "--detach"); err != nil {
		t.Fatalf("sc box launch <link> --yes: %v\n%s", err, stderr)
	}
	want := map[string]string{"target": linkCanonical, "message": "Read the post at <" + linkCanonical + ">."}
	if len(kitchen.launchBodies) != 1 || !maps.Equal(kitchen.launchBodies[0], want) {
		t.Fatalf("sent %v, want %v", kitchen.launchBodies, want)
	}
}

func TestBoxLaunchOfALinkRefusesWithoutATerminalOrYes(t *testing.T) {
	kitchen, _ := linkKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	run.config.stdinIsTerminal = func(io.Reader) bool { return false }

	if _, _, err := run.sc("box", "launch", linkPost); err == nil || !strings.Contains(err.Error(), "--yes") {
		t.Fatalf("no terminal, no --yes: %v", err)
	}
	if _, _, err := run.sc("box", "launch", linkPost, "--yes", "--new"); err == nil || !strings.Contains(err.Error(), "do not apply to a link") {
		t.Fatalf("--new with a link: %v", err)
	}
	if len(kitchen.launchBodies) != 0 {
		t.Fatalf("launched %v", kitchen.launchBodies)
	}
}

func TestBoxLaunchOfAGitHubLinkIsALaunchTarget(t *testing.T) {
	kitchen, previewed := linkKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	issue := "https://github.com/moyn-dev/kitchen/issues/12"
	enterprise := "https://ghe.example.com/moyn-dev/kitchen/issues/12"

	for _, target := range []string{issue, enterprise} {
		if _, stderr, err := run.sc("box", "launch", target, "--detach"); err != nil {
			t.Fatalf("sc box launch %s: %v\n%s", target, err, stderr)
		}
	}
	// github.com is never previewed; the Kitchen tells sc that its own GitHub host is a target.
	if len(*previewed) != 1 || (*previewed)[0] != enterprise {
		t.Fatalf("previewed %v", *previewed)
	}
	// The second launch renews the fake's one-use grant and is sent again.
	last := kitchen.launchBodies[len(kitchen.launchBodies)-1]
	if kitchen.launchBodies[0]["target"] != issue || last["target"] != enterprise {
		t.Fatalf("sent %v", kitchen.launchBodies)
	}
}

func TestALinkWithoutSchemeIsPreviewedAndAGitHubNameIsNot(t *testing.T) {
	for target, want := range map[string]bool{
		"https://example.com/post":                     true,
		"x.com/ada/status/1870000000000000020":         true,
		"www.example.com/a/post":                       true,
		"moyn-dev/kitchen#12":                          false,
		"moyn-dev/kitchen":                             false,
		"kitchen#7":                                    false,
		"git@github.com:moyn-dev/kitchen":              false,
		"https://example.com:443/post":                 true,
		"https://user@example.com/post":                true,
		"my.repo":                                      false,
		"https://github.com/moyn-dev/kitchen/issues/1": false,
		"github.com./moyn-dev/kitchen":                 false,
	} {
		if got := isWebLink(target); got != want {
			t.Errorf("isWebLink(%q) = %v, want %v", target, got, want)
		}
	}
}

func TestALinkPreviewCannotRewriteTheTerminal(t *testing.T) {
	about := "Title: \x1b[2Aok\x07\n\nSummary: \u009bfine\n"
	shown := linkPreviewText(kitchenLinkPreview{URL: linkCanonical, Source: "x", About: &about})
	if strings.ContainsAny(shown, "\x1b\x07\u009b") || !strings.Contains(shown, "?[2Aok?") {
		t.Fatalf("control characters reach the terminal: %q", shown)
	}
}
