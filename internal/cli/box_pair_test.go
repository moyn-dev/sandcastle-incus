package cli

import (
	"encoding/json"
	"strings"
	"testing"
)

const testPairingToken = "pairing-secret-4f2a"

func pairingKitchen(t *testing.T) *fakeKitchen {
	t.Helper()
	kitchen := newFakeKitchen(t)
	kitchen.handleNeedingGitHub("POST", "/cli/boxes/{box}/pairing", func(call fakeKitchenCall) (int, any) {
		if call.Params["box"] != "lena-kitchen-7" {
			return 404, map[string]string{"error": "There is no such thing, or you may not see it."}
		}
		return 201, map[string]any{
			"pairing_url":  "https://lena-kitchen-7.boxes.example.dev/pair#token=" + testPairingToken,
			"app_link":     "t3code://pair?token=" + testPairingToken,
			"minutes_left": 15,
		}
	})
	return kitchen
}

func TestBoxPairPrintsTheLinksOnStdoutOnly(t *testing.T) {
	kitchen := pairingKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("box", "pair", "lena-kitchen-7")

	if err != nil {
		t.Fatalf("sc box pair: %v (stderr %q)", err, stderr)
	}
	want := "Pairing link for lena-kitchen-7, valid for 15 more minutes:\n" +
		"  Browser:      https://lena-kitchen-7.boxes.example.dev/pair#token=" + testPairingToken + "\n" +
		"  T3 app link:  t3code://pair?token=" + testPairingToken + "\n"
	if stdout != want {
		t.Fatalf("stdout = %q, want %q", stdout, want)
	}
	if strings.Contains(stderr, testPairingToken) {
		t.Fatalf("the token reached stderr: %q", stderr)
	}
	if len(kitchen.calls) != 1 || kitchen.calls[0] != "POST /api/cli/boxes/lena-kitchen-7/pairing" {
		t.Fatalf("calls = %v", kitchen.calls)
	}
}

func TestBoxPairPrintsTheKitchensAnswerAsJSON(t *testing.T) {
	run := newKitchenRun(t, pairingKitchen(t))
	run.signedIn()

	stdout, _, err := run.sc("box", "pair", "lena-kitchen-7", "--json")

	if err != nil {
		t.Fatal(err)
	}
	var answer map[string]any
	if err := json.Unmarshal([]byte(stdout), &answer); err != nil {
		t.Fatalf("stdout is no JSON: %v\n%s", err, stdout)
	}
	want := map[string]any{
		"pairing_url":  "https://lena-kitchen-7.boxes.example.dev/pair#token=" + testPairingToken,
		"app_link":     "t3code://pair?token=" + testPairingToken,
		"minutes_left": float64(15),
	}
	if len(answer) != len(want) {
		t.Fatalf("answer = %v, want %v", answer, want)
	}
	for key, value := range want {
		if answer[key] != value {
			t.Fatalf("%s = %v, want %v", key, answer[key], value)
		}
	}
}

func TestBoxPairSignsInOnFirstUse(t *testing.T) {
	kitchen := pairingKitchen(t)
	run := newKitchenRun(t, kitchen)

	stdout, _, err := run.sc("box", "pair", "lena-kitchen-7")

	if err != nil || !strings.Contains(stdout, "t3code://pair") {
		t.Fatalf("sc box pair: %v, stdout %q", err, stdout)
	}
	if len(run.opened) != 1 || len(kitchen.signIns) != 1 || kitchen.signIns[0] != "" {
		t.Fatalf("want one new sign-in: opened %v, sign-ins %v", run.opened, kitchen.signIns)
	}
}

func TestBoxPairRenewsTheGrantOn428AndAsksOnce(t *testing.T) {
	kitchen := pairingKitchen(t)
	run := newKitchenRun(t, kitchen)
	token := run.signedIn()
	delete(kitchen.grants, token)

	stdout, _, err := run.sc("box", "pair", "lena-kitchen-7")

	if err != nil || !strings.Contains(stdout, "t3code://pair") {
		t.Fatalf("sc box pair: %v, stdout %q", err, stdout)
	}
	if len(kitchen.signIns) != 1 || kitchen.signIns[0] != token {
		t.Fatalf("the renewal did not present the token it renews: %v", kitchen.signIns)
	}
	if len(kitchen.calls) != 1 {
		t.Fatalf("the Box was asked %d times, want once: %v", len(kitchen.calls), kitchen.calls)
	}
}

func TestBoxPairSaysWhyTheKitchenRefusedAndPrintsNothing(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("POST", "/cli/boxes/{box}/pairing", func(call fakeKitchenCall) (int, any) {
		return 409, map[string]string{"error": call.Params["box"] + " is not running. Launch it again to start it."}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("box", "pair", "lena-kitchen-7", "--json")

	if err == nil || !strings.Contains(err.Error(), "lena-kitchen-7 is not running. Launch it again to start it.") {
		t.Fatalf("err = %v", err)
	}
	if stdout != "" {
		t.Fatalf("a refusal printed %q", stdout)
	}
}

func TestBoxPairTakesExactlyOneBox(t *testing.T) {
	kitchen := pairingKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	if _, _, err := run.sc("box", "pair"); err == nil {
		t.Fatal("sc box pair without a Box ran")
	}
	if len(kitchen.calls) != 0 {
		t.Fatalf("calls = %v", kitchen.calls)
	}
}
