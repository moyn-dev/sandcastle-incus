package cli

import (
	"strings"
	"testing"
)

func TestKitchenImageRebuildStartsTheRebuildAndNamesTheJob(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("POST", "/cli/repositories/{owner}/{repo}/image/rebuilds", func(call fakeKitchenCall) (int, any) {
		return 202, map[string]any{"job": 42, "kind": "rebuild", "repository": call.Params["owner"] + "/" + call.Params["repo"]}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "image", "rebuild", "moyn-dev/kitchen")

	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(stdout, "Rebuilding the Dockerfile image of moyn-dev/kitchen: job 42.") || !strings.Contains(stdout, "sc kitchen job show 42") {
		t.Fatalf("stdout = %q", stdout)
	}
	if kitchen.calls[0] != "POST /api/cli/repositories/moyn-dev/kitchen/image/rebuilds" {
		t.Fatalf("asked %v", kitchen.calls)
	}
}

func TestKitchenImageRebuildSaysWhatTheKitchenRefused(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("POST", "/cli/repositories/{owner}/{repo}/image/rebuilds", func(fakeKitchenCall) (int, any) {
		return 403, map[string]any{"error": "Only a Kitchen admin may rebuild a repository's Dockerfile image."}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "image", "rebuild", "moyn-dev/kitchen")

	if err == nil || !strings.Contains(err.Error(), "Only a Kitchen admin may rebuild") {
		t.Fatalf("err = %v", err)
	}
}

func TestKitchenImageRebuildRefusesAnArgumentThatIsNoRepository(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	_, _, err := run.sc("kitchen", "image", "rebuild", "kitchen")

	if err == nil || !strings.Contains(err.Error(), "write it as owner/repo") {
		t.Fatalf("err = %v", err)
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("asked the Kitchen %v", kitchen.calls)
	}
}
