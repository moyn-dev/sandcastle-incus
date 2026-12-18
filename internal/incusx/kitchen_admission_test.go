package incusx

import (
	"context"
	"slices"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

func TestSetKitchenAdmissionChangesOnlyTheAdmission(t *testing.T) {
	host := newFakeKitchenHost()
	creator, machine := TenantCreator{Server: host}, host.machine
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatal(err)
	}
	before := machine.files[KitchenEnvPath]

	machine.scripts = nil
	change, err := creator.SetKitchenAdmission("sc2", "acme", "network")
	if err != nil {
		t.Fatal(err)
	}
	if !change.Changed || change.Previous != "organization" || change.Admission != "network" || change.Machine != "kitchen" {
		t.Fatalf("change = %+v", change)
	}
	after := machine.files[KitchenEnvPath]
	if want := strings.Replace(before, `KITCHEN_ADMISSION="organization"`, `KITCHEN_ADMISSION="network"`, 1); after != want || after == before {
		t.Fatalf("only KITCHEN_ADMISSION may change:\nbefore:\n%s\nafter:\n%s", before, after)
	}
	if !slices.Equal(machine.scripts, []string{"restart", "healthz"}) {
		t.Fatalf("the change must restart the Kitchen's units, then wait for /healthz; ran %v", machine.scripts)
	}
	if _, pending := machine.files[kitchenRestartPendingPath]; pending {
		t.Fatal("a restart that came up must clear the pending mark")
	}
	status, err := creator.KitchenStatus(context.Background(), "sc2", "acme")
	if err != nil || status.Admission != "network" {
		t.Fatalf("status after the change: %+v, %v", status, err)
	}

	// The same mode again changes nothing and restarts nothing.
	machine.scripts = nil
	if change, err := creator.SetKitchenAdmission("sc2", "acme", "NETWORK"); err != nil || change.Changed || len(machine.scripts) != 0 {
		t.Fatalf("a second run: change %+v, err %v, ran %v", change, err, machine.scripts)
	}

	// Back to organization is allowed even with a tunnel; network is not.
	machine.instance.Config[meta.KeyV2MachineTunnelHostnames] = "kitchen.example.com"
	if change, err := creator.SetKitchenAdmission("sc2", "acme", "organization"); err != nil || !change.Changed {
		t.Fatalf("back to organization: change %+v, err %v", change, err)
	}
	env := machine.files[KitchenEnvPath]
	if _, err := creator.SetKitchenAdmission("sc2", "acme", "network"); err == nil || !strings.Contains(err.Error(), "`sc tunnel unpublish services:kitchen --hostname kitchen.example.com`") {
		t.Fatalf("network with a kept tunnel must name the unpublish command: %v", err)
	}
	if machine.files[KitchenEnvPath] != env {
		t.Fatal("a refused change rewrote the environment")
	}
	if _, err := creator.SetKitchenAdmission("sc2", "acme", "tailnet"); err == nil || !strings.Contains(err.Error(), "organization or network") {
		t.Fatalf("an unknown mode: %v", err)
	}
}

// A run that wrote the mode and then failed to restart leaves the mark, so the
// next run with the same mode restarts instead of answering "unchanged".
func TestSetKitchenAdmissionRestartsAfterAFailedRun(t *testing.T) {
	host := newFakeKitchenHost()
	creator, machine := TenantCreator{Server: host}, host.machine
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatal(err)
	}
	machine.failOnce = "restart"
	if _, err := creator.SetKitchenAdmission("sc2", "acme", "network"); err == nil {
		t.Fatal("a failed restart must fail the change")
	}
	if _, pending := machine.files[kitchenRestartPendingPath]; !pending {
		t.Fatal("a failed restart must leave the pending mark")
	}
	machine.scripts = nil
	change, err := creator.SetKitchenAdmission("sc2", "acme", "network")
	if err != nil || change.Changed || !slices.Equal(machine.scripts, []string{"restart", "healthz"}) {
		t.Fatalf("the retry must restart and check /healthz: change %+v, err %v, ran %v", change, err, machine.scripts)
	}
}

func TestWithKitchenEnvAppendsAMissingKey(t *testing.T) {
	got := withKitchenEnv("APP_NAME=\"Kitchen\"\n", kitchenAdmissionEnv, "network")
	if got != "APP_NAME=\"Kitchen\"\nKITCHEN_ADMISSION=\"network\"\n" {
		t.Fatalf("got %q", got)
	}
}
