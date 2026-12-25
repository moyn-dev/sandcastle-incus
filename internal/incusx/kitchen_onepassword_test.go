package incusx

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"testing"
)

const (
	kitchenTestOPToken = "ops_kitchenTestServiceAccountToken"
	kitchenTestOPVault = "Kitchen secrets"
)

// onePasswordRequest is the test deploy with the 1Password pair, and an op
// for the Machine's architecture.
func onePasswordRequest(vault, token string) KitchenDeployRequest {
	req := kitchenTestRequest("s3cret")
	req.Settings.OnePasswordVault, req.Settings.OnePasswordToken = vault, token
	req.OnePasswordCLI = func(arch string) ([]byte, error) {
		if arch != "amd64" {
			return nil, fmt.Errorf("asked for op on %s", arch)
		}
		return []byte("op-binary"), nil
	}
	return req
}

// onePasswordHost is a tenant whose 1Password token sees exactly the Kitchen's vault.
func onePasswordHost() *fakeKitchenHost {
	host := newFakeKitchenHost()
	host.machine.opVaults = map[string]string{
		kitchenTestOPToken: `[{"id":"v1","name":"Kitchen secrets","content_version":3,"items":2}]`,
	}
	return host
}

func onePasswordLines(env string) []string {
	var lines []string
	for _, line := range strings.Split(env, "\n") {
		if strings.HasPrefix(line, "KITCHEN_1PASSWORD_") || strings.HasPrefix(line, "KITCHEN_OP_") {
			lines = append(lines, line)
		}
	}
	return lines
}

func TestDeployKitchenTurnsOnePasswordOnWithACheckedToken(t *testing.T) {
	host := onePasswordHost()
	creator, machine := TenantCreator{Server: host}, host.machine

	result, err := creator.DeployKitchen(context.Background(), onePasswordRequest(kitchenTestOPVault, kitchenTestOPToken))

	if err != nil {
		t.Fatal(err)
	}
	want := []string{`KITCHEN_1PASSWORD_VAULT="Kitchen secrets"`, `KITCHEN_1PASSWORD_TOKEN="` + kitchenTestOPToken + `"`}
	if got := onePasswordLines(machine.files[KitchenEnvPath]); !slices.Equal(got, want) {
		t.Fatalf("the environment file names %q, want %q", got, want)
	}
	if machine.files[KitchenOPPath] != "op-binary" || machine.modes[KitchenOPPath] != 0o755 {
		t.Fatalf("op is not installed as an executable: %q, mode %o", machine.files[KitchenOPPath], machine.modes[KitchenOPPath])
	}
	if result.OnePasswordVault != kitchenTestOPVault || !result.OnePasswordVaultChecked || !slices.Contains(result.Changed, KitchenOPPath) {
		t.Fatalf("result = %+v", result)
	}
	if !slices.Equal(machine.opTokens, []string{kitchenTestOPToken}) {
		t.Fatalf("op vault list got %q on stdin, want the token once", machine.opTokens)
	}
	for _, command := range machine.commands {
		if strings.Contains(command, kitchenTestOPToken) {
			t.Fatalf("a command line holds the token: %s", command)
		}
	}
	if check, env := slices.Index(machine.writes, KitchenOPPath), slices.Index(machine.writes, KitchenEnvPath); check < 0 || env < check {
		t.Fatalf("op must be installed, and the token checked, before the environment file is written: %v", machine.writes)
	}

	machine.writes, machine.scripts, machine.opTokens = nil, nil, nil
	again, err := creator.DeployKitchen(context.Background(), onePasswordRequest(kitchenTestOPVault, kitchenTestOPToken))
	if err != nil || len(again.Changed) != 0 || len(machine.writes) != 0 {
		t.Fatalf("a second deploy with the same pair changes nothing: err %v, changed %v, wrote %v", err, again.Changed, machine.writes)
	}
	if len(machine.opTokens) != 1 || !again.OnePasswordVaultChecked {
		t.Fatalf("a deploy that is given the token checks it every time: checked %d times", len(machine.opTokens))
	}
}

// Decision 3: a token that sees another vault, or not the named one, or that
// op refuses, fails the deploy, and the Kitchen goes on reading what it read.
func TestDeployKitchenRefusesATokenThatSeesMoreOrOtherVaults(t *testing.T) {
	for name, vaults := range map[string]string{
		"another vault beside it":     `[{"id":"v1","name":"Kitchen secrets"},{"id":"v2","name":"Private"}]`,
		"another vault instead":       `[{"id":"v2","name":"Private"}]`,
		"the name in another case":    `[{"id":"v1","name":"kitchen secrets"}]`,
		"no vault":                    `[]`,
		"two vaults of the same name": `[{"id":"v1","name":"Kitchen secrets"},{"id":"v3","name":"Kitchen secrets"}]`,
		"op refuses the token":        "",
	} {
		t.Run(name, func(t *testing.T) {
			for _, start := range []struct {
				name string
				req  KitchenDeployRequest
			}{
				{"a Kitchen without 1Password", kitchenTestRequest("s3cret")},
				{"a Kitchen that reads 1Password", onePasswordRequest(kitchenTestOPVault, kitchenTestOPToken)},
			} {
				host := onePasswordHost()
				creator, machine := TenantCreator{Server: host}, host.machine
				if _, err := creator.DeployKitchen(context.Background(), start.req); err != nil {
					t.Fatal(err)
				}
				env := machine.files[KitchenEnvPath]
				const other = "ops_anotherServiceAccountToken"
				if vaults != "" {
					machine.opVaults[other] = vaults
				}

				_, err := creator.DeployKitchen(context.Background(), onePasswordRequest(kitchenTestOPVault, other))

				if err == nil {
					t.Fatalf("%s: the token was taken", start.name)
				}
				if strings.Contains(err.Error(), other) {
					t.Fatalf("%s: the error shows the token: %v", start.name, err)
				}
				if machine.files[KitchenEnvPath] != env {
					t.Fatalf("%s: a refused token changed the environment file:\n%s", start.name, machine.files[KitchenEnvPath])
				}
			}
		})
	}
}

func TestDeployKitchenKeepsOnePasswordUntilTheOperatorTurnsItOff(t *testing.T) {
	host := onePasswordHost()
	creator, machine := TenantCreator{Server: host}, host.machine
	if _, err := creator.DeployKitchen(context.Background(), onePasswordRequest(kitchenTestOPVault, kitchenTestOPToken)); err != nil {
		t.Fatal(err)
	}
	env := machine.files[KitchenEnvPath]

	t.Run("a deploy that names neither keeps the pair and op, and checks nothing", func(t *testing.T) {
		machine.writes, machine.opTokens = nil, nil
		req := onePasswordRequest("", "")
		kept, err := creator.DeployKitchen(context.Background(), req)
		if err != nil || len(kept.Changed) != 0 || machine.files[KitchenEnvPath] != env || machine.files[KitchenOPPath] != "op-binary" {
			t.Fatalf("err %v, changed %v, env\n%s", err, kept.Changed, machine.files[KitchenEnvPath])
		}
		if kept.OnePasswordVault != kitchenTestOPVault || kept.OnePasswordVaultChecked || len(machine.opTokens) != 0 {
			t.Fatalf("a kept pair is reported and not checked again: %+v, checked %d", kept, len(machine.opTokens))
		}
	})

	t.Run("a kept pair puts back an op that went missing", func(t *testing.T) {
		delete(machine.files, KitchenOPPath)
		kept, err := creator.DeployKitchen(context.Background(), onePasswordRequest("", ""))
		if err != nil || machine.files[KitchenOPPath] != "op-binary" || !slices.Equal(kept.Changed, []string{KitchenOPPath}) {
			t.Fatalf("err %v, changed %v", err, kept.Changed)
		}
	})

	t.Run("--no-1password drops the pair", func(t *testing.T) {
		req := kitchenTestRequest("s3cret")
		req.Settings.NoOnePassword = true
		off, err := creator.DeployKitchen(context.Background(), req)
		if err != nil {
			t.Fatal(err)
		}
		if lines := onePasswordLines(machine.files[KitchenEnvPath]); len(lines) != 0 || off.OnePasswordVault != "" {
			t.Fatalf("1Password is still named: %q, vault %q", lines, off.OnePasswordVault)
		}
		if !slices.Equal(off.Changed, []string{KitchenEnvPath, KitchenChangedRestart}) {
			t.Fatalf("turning 1Password off rewrites the environment file and restarts, nothing else; changed %v", off.Changed)
		}
		again, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
		if err != nil || len(again.Changed) != 0 || len(onePasswordLines(machine.files[KitchenEnvPath])) != 0 {
			t.Fatalf("off stays off: err %v, changed %v", err, again.Changed)
		}
	})
}

func TestDeployKitchenRefusesHalfThePairBeforeTouchingAnything(t *testing.T) {
	for name, change := range map[string]func(*KitchenSettings){
		"a vault without a token":         func(s *KitchenSettings) { s.OnePasswordToken = "" },
		"a token without a vault":         func(s *KitchenSettings) { s.OnePasswordVault = "" },
		"--no-1password beside the pair":  func(s *KitchenSettings) { s.NoOnePassword = true },
		"--no-1password beside the token": func(s *KitchenSettings) { s.OnePasswordVault, s.NoOnePassword = "", true },
	} {
		host := onePasswordHost()
		req := onePasswordRequest(kitchenTestOPVault, kitchenTestOPToken)
		change(&req.Settings)
		if _, err := (TenantCreator{Server: host}).DeployKitchen(context.Background(), req); err == nil {
			t.Errorf("%s was deployed", name)
		}
		if len(host.machine.commands) != 0 || len(host.machine.writes) != 0 {
			t.Errorf("%s reached the Machine: ran %v", name, host.machine.commands)
		}
	}
}

func TestUpdateKitchenLeavesOnePasswordAlone(t *testing.T) {
	host := onePasswordHost()
	if _, err := (TenantCreator{Server: host}).DeployKitchen(context.Background(), onePasswordRequest(kitchenTestOPVault, kitchenTestOPToken)); err != nil {
		t.Fatal(err)
	}
	env := host.machine.files[KitchenEnvPath]

	if _, err := (TenantCreator{Server: host}).UpdateKitchen("sc2-acme-services", "kitchen",
		KitchenBinaries{Kitchen: []byte("new-kitchen"), SC: []byte("new-sc"), Version: "v0.31.0"}); err != nil {
		t.Fatal(err)
	}
	if host.machine.files[KitchenEnvPath] != env || host.machine.files[KitchenOPPath] != "op-binary" {
		t.Fatalf("an update must keep the pair and op:\n%s", host.machine.files[KitchenEnvPath])
	}
}

func TestKitchenEnvironmentNamesOnePasswordOnlyWhenOn(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	if lines := onePasswordLines(kitchenEnv(plan, KitchenSettings{})); len(lines) != 0 {
		t.Fatalf("a Kitchen without 1Password names %q", lines)
	}
	for _, name := range []string{"KITCHEN_1PASSWORD_VAULT", "KITCHEN_1PASSWORD_TOKEN", "KITCHEN_OP_BIN"} {
		err := ValidateKitchenExtraEnv([]KitchenEnvLine{{Key: name, Value: "x"}})
		if err == nil {
			t.Errorf("--env-file sets %s, past the vault check and the op the deploy installs", name)
		}
	}
}
