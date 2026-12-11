package incusx

import (
	"context"
	"flag"
	"os"
	"path/filepath"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

var updateAuthorizedKeysGolden = flag.Bool("update-authorized-keys-golden", false, "rewrite testdata/authorized-keys golden files")

// The Tenant Authorized Keys a profile bakes must not change while the set is
// rebuilt on a value type: own keys, then members by name (a missing member
// contributes nothing), then the Kitchen, exact-line dedup with order kept.
func TestTenantAuthorizedKeysRenderByteIdenticalProfiles(t *testing.T) {
	server := newFakeMembersServer()
	server.projects["sc2-carol"] = &api.Project{Name: "sc2-carol", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "carol", keyV2Prefix: "sc2",
		keyV2SSHKey: "ssh-ed25519 CAROL1 carol@laptop\nssh-ed25519 OWNER2 owner@desk",
	}}}
	infra := server.projects["sc2-acme"].Config
	infra[keyV2SSHKey] = "ssh-ed25519 OWNER1 owner@laptop\nssh-ed25519 OWNER2 owner@desk"
	infra[keyV2Members] = "mallory,carol"
	infra[meta.KeyV2Kitchen] = `{"project":"zp","machine":"kitchen","sshKey":"ssh-ed25519 KITCHEN kitchen@kitchen"}`

	creator := TenantCreator{Server: server}
	if err := creator.RenderTenantProfilesV2(context.Background(), "sc2", "acme"); err != nil {
		t.Fatal(err)
	}
	profileUserData := server.resources["sc2-acme-zp"].profiles["default"].Config["cloud-init.user-data"]
	if got, want := v2ProfileSSHKeys(profileUserData), "ssh-ed25519 OWNER1 owner@laptop\nssh-ed25519 OWNER2 owner@desk\nssh-ed25519 CAROL1 carol@laptop\nssh-ed25519 KITCHEN kitchen@kitchen"; got != want {
		t.Fatalf("authorized keys = %q, want %q", got, want)
	}
	dev, err := v2DevInstanceConfig(server.UseProject("sc2-acme-zp"), "sc2-acme-zp")
	if err != nil {
		t.Fatal(err)
	}
	assertGolden(t, "default-profile.user-data", profileUserData)
	assertGolden(t, "dev.user-data", dev["cloud-init.user-data"])
}

func assertGolden(t *testing.T, name string, got string) {
	t.Helper()
	path := filepath.Join("testdata", "authorized-keys", name)
	if *updateAuthorizedKeysGolden {
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(got), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if got != string(want) {
		t.Fatalf("%s differs from the golden file %s:\n%s", name, path, got)
	}
}
