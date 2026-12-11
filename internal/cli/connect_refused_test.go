package cli

import (
	"bytes"
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func refusedLoginConfig(check tenant.MachineKeyCheck, err error, asked *[]string) commandConfig {
	config := commandConfig{adminConfig: testAdminConfig(), stderr: &bytes.Buffer{}}
	config.adminConfig.Tenant, config.adminConfig.Remote = "acme", "obelix"
	config.machineKeyCheck = func(_ context.Context, incusProject string, machine string, loginUser string) (tenant.MachineKeyCheck, error) {
		*asked = append(*asked, incusProject+"/"+machine+" as "+loginUser)
		return check, err
	}
	return config
}

var refusedDial = dialedV2Machine{project: "web", machine: "api", loginUser: "dev", incusProject: "sc2-acme-web"}

func TestRefusedLoginHintNamesTheStateAndTheRepair(t *testing.T) {
	var asked []string
	hint := refusedLoginHint(context.Background(), refusedLoginConfig(tenant.MachineKeyCheck{State: tenant.MachineKeysNotInstalled, Detail: "drop-in absent"}, nil, &asked), refusedDial)
	for _, want := range []string{"not-installed: drop-in absent", "repair: sc fix web:api --only authorized-keys", "sc fix web:api --only ssh-key"} {
		if !strings.Contains(hint, want) {
			t.Fatalf("hint lacks %q:\n%s", want, hint)
		}
	}
	// The fixup needs a login that works, so the key enrolment comes first.
	if strings.Index(hint, "--only ssh-key") > strings.Index(hint, "--only authorized-keys") {
		t.Fatalf("the hint sends a locked-out user to an SSH fixup first:\n%s", hint)
	}
	if len(asked) != 1 || asked[0] != "sc2-acme-web/api as dev" {
		t.Fatalf("asked %v", asked)
	}

	hint = refusedLoginHint(context.Background(), refusedLoginConfig(tenant.MachineKeyCheck{State: tenant.MachineKeysFileRefused}, nil, &asked), refusedDial)
	if !strings.Contains(hint, "file-refused") || !strings.Contains(hint, "repair: the operator runs: sc-adm tenant keys-sync acme") {
		t.Fatalf("hint:\n%s", hint)
	}
}

// A Machine that reads the volume refused the key for another reason: the
// key is not published. Sending the user to the fixup would be wrong.
func TestRefusedLoginHintOnAnEffectiveMachineSendsTheUserToLogin(t *testing.T) {
	var asked []string
	hint := refusedLoginHint(context.Background(), refusedLoginConfig(tenant.MachineKeyCheck{State: tenant.MachineKeysEffective}, nil, &asked), refusedDial)
	if !strings.Contains(hint, "sc login") || strings.Contains(hint, "authorized-keys") {
		t.Fatalf("hint:\n%s", hint)
	}
}

func TestRefusedLoginHintSaysNothingWhenItCannotAsk(t *testing.T) {
	var asked []string
	if hint := refusedLoginHint(context.Background(), refusedLoginConfig(tenant.MachineKeyCheck{}, errors.New("not authorized"), &asked), refusedDial); hint != "" {
		t.Fatalf("a failed check produced a hint: %q", hint)
	}
	withoutProject := refusedDial
	withoutProject.incusProject = ""
	asked = nil
	if hint := refusedLoginHint(context.Background(), refusedLoginConfig(tenant.MachineKeyCheck{State: tenant.MachineKeysNotInstalled}, nil, &asked), withoutProject); hint != "" || len(asked) != 0 {
		t.Fatalf("hint %q, asked %v", hint, asked)
	}
}

func TestPublicKeyRefusedReadsSSHsLastWords(t *testing.T) {
	for _, refused := range []string{
		"dev@10.0.0.5: Permission denied (publickey).\r\n",
		"Warning: Permanently added 'x' (ED25519).\ndev@10.0.0.5: Permission denied (publickey,password).\n",
	} {
		if !publicKeyRefused(refused) {
			t.Fatalf("%q is a refused key", refused)
		}
	}
	for _, other := range []string{
		"",
		"ssh: connect to host 10.0.0.5 port 22: Connection refused\n",
		"Connection to 10.0.0.5 closed by remote host.\n",
		"bash: line 1: nope: command not found\n",
		"dev@10.0.0.5: Permission denied (password).\n",
	} {
		if publicKeyRefused(other) {
			t.Fatalf("%q is not a refused key", other)
		}
	}
}

func TestTailBufferKeepsTheEndOfALongSession(t *testing.T) {
	var tail tailBuffer
	for range 300 {
		tail.Write([]byte(strings.Repeat("x", 100) + "\n"))
	}
	tail.Write([]byte("dev@10.0.0.5: Permission denied (publickey).\n"))
	if len(tail.String()) > tailBufferSize || !publicKeyRefused(tail.String()) {
		t.Fatalf("tail holds %d bytes: %q", len(tail.String()), tail.String()[len(tail.String())-60:])
	}
}

// cachedIncusProject must not make up a project name from an empty infra
// project: the check would then ask a project that does not exist.
func TestCachedIncusProjectNeedsTheInfraProject(t *testing.T) {
	if got := cachedIncusProject(tenant.Summary{}, "web"); got != "" {
		t.Fatalf("got %q", got)
	}
	if got := cachedIncusProject(tenant.Summary{InfraProject: "sc2-acme"}, "web"); got != "sc2-acme-web" {
		t.Fatalf("got %q", got)
	}
}
