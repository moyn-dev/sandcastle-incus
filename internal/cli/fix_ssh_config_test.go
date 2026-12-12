package cli

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	tenant "github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func TestUpsertSSHConfigBlockPrependsAndPreservesForeignContent(t *testing.T) {
	existing := "\nHost *\n\tIdentityAgent \"~/agent.sock\"\n"
	tag := sshConfigBlockTag("obelix", "butler", "thies")
	block := renderSSHConfigBlock(tag, []string{"thies.butler.obelix", "butler.tc42.uk"}, "10.123.0.149", "thies", "~/.ssh/sandcastle_ed25519")
	updated, changed := upsertSSHConfigBlock(existing, tag, block)
	if !changed {
		t.Fatal("first upsert must change the file")
	}
	if !strings.HasPrefix(updated, sshConfigBeginMarker(tag)+"\n") {
		t.Fatalf("managed block must come first (first-match precedence over Host *):\n%s", updated)
	}
	for _, want := range []string{
		"Host thies.butler.obelix butler.tc42.uk 10.123.0.149\n",
		"    User thies\n",
		"    IdentityFile ~/.ssh/sandcastle_ed25519\n",
		"    IdentitiesOnly yes\n",
		"    HostKeyAlias thies.butler.obelix\n",
		"Host *\n\tIdentityAgent \"~/agent.sock\"\n",
	} {
		if !strings.Contains(updated, want) {
			t.Fatalf("missing %q in:\n%s", want, updated)
		}
	}
	// Idempotent: a second run with the same block is a no-op.
	again, changed := upsertSSHConfigBlock(updated, tag, block)
	if changed || again != updated {
		t.Fatalf("second upsert must be a no-op:\n%s", again)
	}
	// A changed IP replaces ONLY the managed block; the user's content stays.
	moved := renderSSHConfigBlock(tag, []string{"thies.butler.obelix"}, "10.123.0.7", "thies", "~/.ssh/sandcastle_ed25519")
	replaced, changed := upsertSSHConfigBlock(updated, tag, moved)
	if !changed || strings.Contains(replaced, "10.123.0.149") || !strings.Contains(replaced, "10.123.0.7") {
		t.Fatalf("stale block not replaced:\n%s", replaced)
	}
	if strings.Count(replaced, sshConfigBeginMarker(tag)) != 1 || !strings.Contains(replaced, "IdentityAgent") {
		t.Fatalf("foreign content lost or block duplicated:\n%s", replaced)
	}
	// Another machine's block is left alone.
	other := renderSSHConfigBlock(sshConfigBlockTag("obelix", "wordpress", "web2"), []string{"web2.wordpress.obelix"}, "10.123.0.250", "thies", "~/.ssh/sandcastle_ed25519")
	both, _ := upsertSSHConfigBlock(replaced, sshConfigBlockTag("obelix", "wordpress", "web2"), other)
	if strings.Count(both, sshConfigMarkerPrefix) != 4 {
		t.Fatalf("expected two managed blocks:\n%s", both)
	}
}

func TestSyncLocalSSHConfigCreatesCheckReportsAndIsIdempotent(t *testing.T) {
	path := filepath.Join(t.TempDir(), "ssh", "config")
	tag := sshConfigBlockTag("r", "p", "m")
	block := renderSSHConfigBlock(tag, []string{"m.p.r"}, "10.0.0.2", "dev", "~/.ssh/k")
	if status, err := syncLocalSSHConfig(path, tag, block, true); err != nil || status != "NEEDS FIX" {
		t.Fatalf("check on missing file = %q, %v", status, err)
	}
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Fatal("--check must not create the file")
	}
	if status, err := syncLocalSSHConfig(path, tag, block, false); err != nil || status != "updated" {
		t.Fatalf("apply = %q, %v", status, err)
	}
	info, err := os.Stat(path)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("config mode = %v, %v", info, err)
	}
	if status, err := syncLocalSSHConfig(path, tag, block, false); err != nil || status != "current" {
		t.Fatalf("second apply = %q, %v", status, err)
	}
	if status, err := syncLocalSSHConfig(path, tag, block, true); err != nil || status != "current" {
		t.Fatalf("check after apply = %q, %v", status, err)
	}
}

// The managed SSH block lists a Machine's public names only while they still
// resolve to the Machine: a Project routed through the sidecar (ADR-0038
// decision 3) drops them, a machine-routed Project keeps them, and when the
// routing cannot be read the block keeps them as before.
func TestSyncMachineSSHConfigPublicNamesFollowProjectRouting(t *testing.T) {
	for _, tc := range []struct {
		name     string
		projects authProjectClient
		public   bool
	}{
		{"sidecar", &stubAuthProjects{domain: "zp.example.dev", routing: authapp.RoutingSidecar}, false},
		{"sidecar-only", &stubAuthProjects{domain: "zp.example.dev", routing: authapp.RoutingSidecarOnly}, false},
		{"machine", &stubAuthProjects{domain: "zp.example.dev", routing: authapp.RoutingMachine}, true},
		{"no domain", &stubAuthProjects{routing: authapp.RoutingSidecar}, true},
		{"routing error", &stubAuthProjects{fail: errors.New("auth app down")}, true},
		{"no auth app", nil, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			home := t.TempDir()
			t.Setenv("HOME", home)
			summary := tenant.Summary{Tenant: "demo", InfraProject: "sc2-demo", DNSSuffix: "demo.internal"}
			store := fakeInstallMachineStore{byInfraProject: map[string][]meta.Machine{"sc2-demo": {{
				Tenant:          "demo",
				Project:         "zp",
				Name:            "web",
				PrivateIP:       "10.20.0.7",
				LinuxUser:       "dev",
				PublicHostnames: []string{"web.zp.example.dev", "shop.tc42.uk"},
			}}}}
			config := commandConfig{machineStore: store, adminConfig: scconfig.Admin{Remote: "r"}, authProjects: tc.projects}
			key := loginSSHKeyResult{PublicKeyPath: filepath.Join(home, ".ssh", "sandcastle_ed25519.pub")}
			if _, err := syncMachineSSHConfig(context.Background(), config, summary, "zp", "web", key, false); err != nil {
				t.Fatal(err)
			}
			written, err := os.ReadFile(filepath.Join(home, ".ssh", "config"))
			if err != nil {
				t.Fatal(err)
			}
			want := "Host web.zp.demo.internal 10.20.0.7\n"
			if tc.public {
				want = "Host web.zp.demo.internal web.zp.example.dev shop.tc42.uk 10.20.0.7\n"
			}
			if !strings.Contains(string(written), want) {
				t.Fatalf("block lacks %q:\n%s", want, written)
			}
		})
	}
}
