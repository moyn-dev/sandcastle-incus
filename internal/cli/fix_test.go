package cli

import (
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func TestSelectFixupsDefaultsToAll(t *testing.T) {
	got, err := selectFixups(nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != len(machineFixups) {
		t.Fatalf("selectFixups(nil) = %d fixups, want all %d", len(got), len(machineFixups))
	}
}

func TestSelectFixupsFiltersByName(t *testing.T) {
	got, err := selectFixups([]string{"caddy-publications", "cloudflared"})
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || got[0].name != "caddy-publications" || got[1].name != "cloudflared" {
		t.Fatalf("selectFixups(caddy-publications, cloudflared) = %+v, want both requested fixups", got)
	}
}

func TestSelectFixupsRejectsUnknown(t *testing.T) {
	if _, err := selectFixups([]string{"nope"}); err == nil {
		t.Fatal("selectFixups should reject an unknown fixup name")
	}
}

// Every registered fixup must supply both an apply and a check script — `sc fix`
// dereferences both (check for --check, apply otherwise).
func TestMachineFixupsAreComplete(t *testing.T) {
	for _, f := range machineFixups {
		if f.name == "" || f.summary == "" {
			t.Fatalf("fixup %+v missing name/summary", f)
		}
		if f.central != nil {
			continue
		}
		if f.scripts == nil && (f.apply == nil || f.check == nil) {
			t.Fatalf("fixup %q missing apply/check script", f.name)
		}
		for _, checkOnly := range []bool{false, true} {
			if script, err := f.script("dev", checkOnly); err != nil || script == "" {
				t.Fatalf("fixup %q produced no script (check %v): %v", f.name, checkOnly, err)
			}
		}
	}
}

// The authorized-keys scripts are rendered for the login user the dial
// resolved: the sshd Match block and the key file both carry that name.
func TestAuthorizedKeysFixupRendersTheScriptsOfTheLoginUser(t *testing.T) {
	selected, err := selectFixups([]string{"authorized-keys"})
	if err != nil {
		t.Fatal(err)
	}
	setup, _ := tenant.NewSSHDKeysSetup("thies")
	if got, err := selected[0].script("thies", true); err != nil || got != setup.CheckScript() {
		t.Fatalf("--check does not run the check script of thies: %v", err)
	}
	if got, err := selected[0].script("thies", false); err != nil || got != setup.ApplyScript() {
		t.Fatalf("the fixup does not run the apply script of thies: %v", err)
	}
	if _, err := selected[0].script("thies*", false); err == nil {
		t.Fatal("a login user no Match block can carry got a script")
	}
}

func TestAuthorizedKeysFixupAdvisesTheRepairOfTheReportedState(t *testing.T) {
	if got := machineKeyFixAdvice("authorized-keys: mount-missing (x)\n", "acme", "web:api"); !strings.Contains(got, "sc-adm tenant keys-sync acme") {
		t.Fatalf("advice = %q", got)
	}
	for _, output := range []string{"authorized-keys: effective\n", "sudo: a password is required\n"} {
		if got := machineKeyFixAdvice(output, "acme", "web:api"); got != "" {
			t.Fatalf("advice for %q = %q", output, got)
		}
	}
}
