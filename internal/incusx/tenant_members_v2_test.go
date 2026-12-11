package incusx

import (
	"context"
	"errors"
	"maps"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// fakeMembersServer is fakeDomainServer with two Personal Tenants.
type fakeMembersServer struct {
	*fakeDomainServer
}

func newFakeMembersServer() *fakeMembersServer {
	server := newFakeDomainServer()
	// Two Personal Tenants whose login keys a Shared Tenant renders.
	server.projects["sc2-thieso2"] = &api.Project{Name: "sc2-thieso2", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "thieso2", keyV2SSHKey: "ssh-ed25519 THIES thies", keyV2Prefix: "sc2",
	}}}
	server.projects["sc2-skorfmann"] = &api.Project{Name: "sc2-skorfmann", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "skorfmann", keyV2SSHKey: "ssh-ed25519 SEB sebastian", keyV2Prefix: "sc2",
	}}}
	return &fakeMembersServer{fakeDomainServer: server}
}

func profileKeys(t *testing.T, server *fakeMembersServer, project string) string {
	t.Helper()
	res := server.resources[project]
	if res == nil {
		t.Fatalf("project %s was not rendered", project)
	}
	return v2ProfileSSHKeys(res.profiles["default"].Config["cloud-init.user-data"])
}

func TestAddTenantMemberV2RecordsMembershipAndRendersMemberKeys(t *testing.T) {
	server := newFakeMembersServer()
	creator := TenantCreator{Server: server}
	ctx := context.Background()

	members, err := creator.AddTenantMemberV2(ctx, "sc2", "acme", "Thieso2")
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(members, []string{"thieso2"}) {
		t.Fatalf("members = %v", members)
	}
	if got := server.projects["sc2-acme"].Config[keyV2Members]; got != "thieso2" {
		t.Fatalf("KeyV2Members = %q", got)
	}
	// The tenant's own key stays first; the member's Personal Tenant key follows.
	if got := profileKeys(t, server, "sc2-acme-zp"); got != "ssh-ed25519 AAAA\nssh-ed25519 THIES thies" {
		t.Fatalf("rendered keys = %q", got)
	}
	// Idempotent, and a second member joins the set.
	if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme", "thieso2"); err != nil {
		t.Fatal(err)
	}
	members, err = creator.AddTenantMemberV2(ctx, "sc2", "acme", "skorfmann")
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(members, []string{"skorfmann", "thieso2"}) {
		t.Fatalf("members = %v", members)
	}
	if got := profileKeys(t, server, "sc2-acme-zp"); got != "ssh-ed25519 AAAA\nssh-ed25519 SEB sebastian\nssh-ed25519 THIES thies" {
		t.Fatalf("rendered keys = %q", got)
	}
	// Removal drops the key again and empties the metadata key when last.
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "thieso2"); err != nil {
		t.Fatal(err)
	}
	members, err = creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann")
	if err != nil {
		t.Fatal(err)
	}
	if len(members) != 0 {
		t.Fatalf("members after removal = %v", members)
	}
	if _, ok := server.projects["sc2-acme"].Config[keyV2Members]; ok {
		t.Fatal("KeyV2Members should be deleted when the last member leaves")
	}
	if got := profileKeys(t, server, "sc2-acme-zp"); got != "ssh-ed25519 AAAA" {
		t.Fatalf("rendered keys = %q", got)
	}
}

func TestAddTenantMemberV2RefusesMemberWithoutPersonalTenant(t *testing.T) {
	server := newFakeMembersServer()
	creator := TenantCreator{Server: server}
	_, err := creator.AddTenantMemberV2(context.Background(), "sc2", "acme", "mallory")
	if err == nil || !strings.Contains(err.Error(), "must run `sc login`") {
		t.Fatalf("err = %v", err)
	}
	if _, ok := server.projects["sc2-acme"].Config[keyV2Members]; ok {
		t.Fatal("membership must not be recorded for a refused member")
	}
}

func TestTenantSSHKeyListAddRemoveAndLastKeyGuard(t *testing.T) {
	server := newFakeMembersServer()
	creator := TenantCreator{Server: server}
	ctx := context.Background()
	keys, err := creator.AddTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 BBBB laptop")
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(keys, []string{"ssh-ed25519 AAAA", "ssh-ed25519 BBBB laptop"}) {
		t.Fatalf("keys = %v", keys)
	}
	if got := profileKeys(t, server, "sc2-acme-zp"); got != "ssh-ed25519 AAAA\nssh-ed25519 BBBB laptop" {
		t.Fatalf("rendered keys = %q", got)
	}
	// Removal matches the key material, not the comment.
	keys, err = creator.RemoveTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 BBBB other-comment")
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(keys, []string{"ssh-ed25519 AAAA"}) {
		t.Fatalf("keys = %v", keys)
	}
	if _, err := creator.RemoveTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 AAAA"); err == nil || !strings.Contains(err.Error(), "last SSH key") {
		t.Fatalf("last-key guard err = %v", err)
	}
}

func TestTenantV2AuthorizedKeysUnionsOwnAndMemberKeys(t *testing.T) {
	server := newFakeMembersServer()
	config := map[string]string{keyV2SSHKey: "ssh-ed25519 AAAA\nssh-ed25519 BBBB laptop", keyV2Members: "skorfmann,thieso2,mallory", keyV2Prefix: "sc2"}
	facts, err := readKeyFacts(server, "sc2", config)
	if err != nil {
		t.Fatal(err)
	}
	got := strings.Join(tenant.DeriveAuthorizedKeys(facts).Lines(), "\n")
	// Own keys first, then members' Personal Tenant keys in member order; a
	// member without a Personal Tenant (mallory) contributes nothing.
	if got != "ssh-ed25519 AAAA\nssh-ed25519 BBBB laptop\nssh-ed25519 SEB sebastian\nssh-ed25519 THIES thies" {
		t.Fatalf("authorized keys = %q", got)
	}
	_, missing, err := MemberSSHKeysV2(server, "sc2", []string{"thieso2", "mallory"})
	if err != nil || !slices.Equal(missing, []string{"mallory"}) {
		t.Fatalf("missing = %v, err = %v", missing, err)
	}
}

// "Incus did not answer" is not "the member has no Personal Tenant": the
// first must not make a member's keys disappear from a published file.
func TestMemberSSHKeysV2SeparatesAMissingPersonalTenantFromAFailedRead(t *testing.T) {
	server := newFakeMembersServer()
	server.projectErr = map[string]error{"sc2-skorfmann": errors.New("database is locked")}
	keys, missing, err := MemberSSHKeysV2(server, "sc2", []string{"skorfmann", "thieso2", "mallory"})
	if err == nil || !strings.Contains(err.Error(), "skorfmann") || !strings.Contains(err.Error(), "database is locked") {
		t.Fatalf("err = %v, want it to name the member and the cause", err)
	}
	if !slices.Equal(missing, []string{"mallory"}) {
		t.Fatalf("missing = %v, want only the member without a Personal Tenant", missing)
	}
	if !maps.Equal(keys, map[string]string{"thieso2": "ssh-ed25519 THIES thies"}) {
		t.Fatalf("keys = %v, want the members that could be read", keys)
	}
}

func TestAddTenantMemberV2ReportsAFailedReadAsSuch(t *testing.T) {
	server := newFakeMembersServer()
	server.projectErr = map[string]error{"sc2-thieso2": errors.New("database is locked")}
	_, err := (TenantCreator{Server: server}).AddTenantMemberV2(context.Background(), "sc2", "acme", "thieso2")
	if err == nil || !strings.Contains(err.Error(), "database is locked") || strings.Contains(err.Error(), "sc login") {
		t.Fatalf("err = %v, want the read failure and not the advice to log in", err)
	}
}

func TestV2ProfileSSHKeysReadsTheWholeList(t *testing.T) {
	userData := tenant.V2DefaultProfileUserData("dev", "ssh-ed25519 AAAA a\nssh-ed25519 BBBB b", "default", "acme", "http://10.249.7.3:9443")
	if got := v2ProfileSSHKeys(userData); got != "ssh-ed25519 AAAA a\nssh-ed25519 BBBB b" {
		t.Fatalf("v2ProfileSSHKeys = %q", got)
	}
}

func TestAddTenantMemberV2LeavesHandBuiltDefaultProfileUntouched(t *testing.T) {
	server := newFakeMembersServer()
	server.projects["sc2-acme-demos"] = &api.Project{Name: "sc2-acme-demos", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme",
	}}}
	handBuilt := api.ProfilePut{
		Description: "Demo containers",
		Config:      map[string]string{},
		Devices: map[string]map[string]string{
			"eth0": {"type": "nic", "name": "eth0", "network": "demo0"},
			"root": {"type": "disk", "path": "/", "pool": "default"},
		},
	}
	server.resources["sc2-acme-demos"] = &fakeDomainResources{
		profiles:  map[string]api.ProfilePut{"default": handBuilt},
		instances: map[string]*api.Instance{},
		storage:   newFakeVolumeFiles(),
	}
	creator := TenantCreator{Server: server}

	if _, err := creator.AddTenantMemberV2(context.Background(), "sc2", "acme", "thieso2"); err != nil {
		t.Fatal(err)
	}
	if got := profileKeys(t, server, "sc2-acme-zp"); got != "ssh-ed25519 AAAA\nssh-ed25519 THIES thies" {
		t.Fatalf("Sandcastle project keys = %q", got)
	}
	res := server.resources["sc2-acme-demos"]
	if got := res.profiles["default"]; !reflect.DeepEqual(got, handBuilt) {
		t.Fatalf("hand-built default profile was rewritten: %+v", got)
	}
	if _, ok := res.profiles[tenant.V2HomeShareProfileName]; ok {
		t.Fatal("homeshare profile was added to a project whose default profile Sandcastle does not own")
	}
	if len(res.storage.volumes) != 0 || len(res.storage.files) != 0 {
		t.Fatalf("the key publication created volumes %v or files %v in a project Sandcastle does not own", res.storage.volumes, res.storage.files)
	}
	// Nor when the hand-built profile has a device of that name.
	handBuilt.Devices["sc-keys"] = map[string]string{"type": "disk", "pool": "default", "source": "sc-keys", "path": "/mnt/keys"}
	// Once the operator gave the project the volume, the file is published
	// there too, and the profile still is not touched.
	res.storage.volumes["sc-keys"] = api.StorageVolumesPost{Name: "sc-keys", Type: "custom"}
	publications, err := creator.PublishAuthorizedKeys(context.Background(), "sc2", []string{"acme"}, false)
	if err != nil {
		t.Fatal(err)
	}
	for _, project := range publications[0].Projects {
		if project.IncusProject == "sc2-acme-demos" && project.State != tenant.ProjectKeysMissingDevice {
			t.Fatalf("demos = %+v, want missing-device with the file written", project)
		}
	}
	if _, ok := res.storage.files["sc-keys/dev"]; !ok {
		t.Fatal("the key file was not written to the volume the operator added")
	}
	if got := res.profiles["default"]; !reflect.DeepEqual(got, handBuilt) {
		t.Fatalf("hand-built default profile was changed by the publication: %+v", got)
	}
	if got := res.profiles["default"].Devices["sc-keys"]["path"]; got != "/mnt/keys" {
		t.Fatalf("the hand-built profile's own sc-keys device was replaced: path %q", got)
	}
}
