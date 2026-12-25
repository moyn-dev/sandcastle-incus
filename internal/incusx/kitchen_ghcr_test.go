package incusx

import (
	"context"
	"slices"
	"strings"
	"testing"
)

const kitchenTestGHCRToken = "ghp_kitchenTestGHCRPullToken"

func ghcrPullLines(env string) []string {
	var lines []string
	for _, line := range strings.Split(env, "\n") {
		if strings.HasPrefix(line, "KITCHEN_GHCR_PULL_") {
			lines = append(lines, line)
		}
	}
	return lines
}

func TestDeployKitchenKeepsTheGHCRPullTokenUntilTheOperatorDropsIt(t *testing.T) {
	host := newFakeKitchenHost()
	creator, machine := TenantCreator{Server: host}, host.machine
	req := kitchenTestRequest("s3cret")
	req.Settings.GHCRPullUser, req.Settings.GHCRPullToken = "moyn-pull", kitchenTestGHCRToken
	given, err := creator.DeployKitchen(context.Background(), req)
	if err != nil {
		t.Fatal(err)
	}
	want := []string{`KITCHEN_GHCR_PULL_USER="moyn-pull"`, `KITCHEN_GHCR_PULL_TOKEN="` + kitchenTestGHCRToken + `"`}
	if lines := ghcrPullLines(machine.files[KitchenEnvPath]); !slices.Equal(lines, want) {
		t.Fatalf("environment names %q, want %q", lines, want)
	}
	if given.GHCRPullUser != "moyn-pull" || given.GHCRPullKept {
		t.Fatalf("a given token is reported as given: %+v", given)
	}
	env := machine.files[KitchenEnvPath]

	kept, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil || len(kept.Changed) != 0 || machine.files[KitchenEnvPath] != env {
		t.Fatalf("a deploy that names none keeps it: err %v, changed %v", err, kept.Changed)
	}
	if kept.GHCRPullUser != "moyn-pull" || !kept.GHCRPullKept {
		t.Fatalf("a kept token is reported as kept: %+v", kept)
	}

	off := kitchenTestRequest("s3cret")
	off.Settings.NoGHCRPull = true
	dropped, err := creator.DeployKitchen(context.Background(), off)
	if err != nil {
		t.Fatal(err)
	}
	if lines := ghcrPullLines(machine.files[KitchenEnvPath]); len(lines) != 0 || dropped.GHCRPullUser != "" {
		t.Fatalf("--no-ghcr-pull leaves %q, user %q", lines, dropped.GHCRPullUser)
	}
}

func TestKitchenEnvironmentNamesTheGHCRPullTokenOnlyWhenGiven(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	if lines := ghcrPullLines(kitchenEnv(plan, KitchenSettings{})); len(lines) != 0 {
		t.Fatalf("a Kitchen without a pull token names %q", lines)
	}
	for _, name := range []string{"KITCHEN_GHCR_PULL_USER", "KITCHEN_GHCR_PULL_TOKEN"} {
		if err := ValidateKitchenExtraEnv([]KitchenEnvLine{{Key: name, Value: "x"}}); err == nil {
			t.Errorf("--env-file sets %s, past the scope check", name)
		}
	}
}
