package cli

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// fakeKeyRemovals records the order of a revoke's steps on the admin plane.
type fakeKeyRemovals struct {
	tenantMembershipManager
	steps    []string
	stripErr error
}

func (f *fakeKeyRemovals) RemoveTenantMemberV2(_ context.Context, prefix, tenantName, userKey string, _ ...string) ([]string, error) {
	f.steps = append(f.steps, "remove member "+prefix+"/"+tenantName+"/"+userKey)
	return []string{"bob"}, nil
}

func (f *fakeKeyRemovals) RemoveTenantSSHKeyV2(_ context.Context, prefix, tenantName, sshKey string) ([]string, error) {
	f.steps = append(f.steps, "remove key "+prefix+"/"+tenantName+"/"+sshKey)
	return []string{"ssh-ed25519 AAAA owner"}, nil
}

func (f *fakeKeyRemovals) StripRevokedKeys(_ context.Context, prefix, tenantName string) ([]tenant.MachineKeyStatus, error) {
	f.steps = append(f.steps, "strip "+prefix+"/"+tenantName)
	return []tenant.MachineKeyStatus{
		{IncusProject: "obelix-acme-default", Machine: "web", Type: "container", State: tenant.MachineKeysNotInstalled,
			RevokedKeys: &tenant.RevokedKeysReport{Removed: 2, Lines: []string{"- removed SHA256:abc (alice@laptop) from ~/.ssh/authorized_keys"}}},
		{IncusProject: "obelix-acme-default", Machine: "off", Type: "virtual-machine", State: tenant.MachineKeysStopped, Detail: "stopped"},
	}, f.stripErr
}

func keyRemovalConfig(removals *fakeKeyRemovals, members ...string) commandConfig {
	projects := v2TenantProjectsWithPrefix("obelix", "acme", "10.123.0.0/24", "default")
	for i := range projects {
		if strings.HasSuffix(projects[i].Name, "obelix-acme") {
			projects[i].Config["user.sandcastle.v2.members"] = strings.Join(members, ",")
		}
	}
	admin := testAdminConfig()
	admin.IncusProjectPrefix = "obelix"
	return commandConfig{
		name:          "sc-adm",
		adminConfig:   admin,
		tenantStore:   tenant.MemoryStore{Projects: projects},
		trustManager:  &fakeTrustManager{},
		tenantMembers: removals,
	}
}

func TestTenantRevokeRemovesTheMembersKeyFromEveryMachineAndReportsEach(t *testing.T) {
	removals := &fakeKeyRemovals{}
	out, err := executeAdminForTestWithConfig(t, keyRemovalConfig(removals, "alice", "bob"), "tenant", "revoke", "acme", "alice")
	if err != nil {
		t.Fatal(err)
	}
	if want := []string{"remove member obelix/acme/alice", "strip obelix/acme"}; !slices.Equal(removals.steps, want) {
		t.Fatalf("steps = %v, want %v", removals.steps, want)
	}
	for _, want := range []string{
		"Tenant acme members: bob\n",
		"Revoked keys on the Machines of tenant acme:\n",
		"obelix-acme-default/web (container): NOT-INSTALLED; revoked keys: 2 removed, none present\n    - removed SHA256:abc (alice@laptop) from ~/.ssh/authorized_keys\n",
		"obelix-acme-default/off (virtual-machine): stopped: stopped\n",
	} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}
}

// A revoke whose strip failed is completed by running it again, when the
// user is no member any more.
func TestTenantRevokeStripsAgainForAUserWhoIsNoLongerAMember(t *testing.T) {
	removals := &fakeKeyRemovals{stripErr: errors.New("1 Machine(s) still hold a revoked key in ~/.ssh or could not be asked")}
	out, err := executeAdminForTestWithConfig(t, keyRemovalConfig(removals, "bob"), "tenant", "revoke", "acme", "alice")
	if want := []string{"strip obelix/acme"}; !slices.Equal(removals.steps, want) {
		t.Fatalf("steps = %v, want %v", removals.steps, want)
	}
	if err == nil || !strings.Contains(err.Error(), "1 Machine(s) still hold a revoked key") || !strings.Contains(err.Error(), "sc-adm tenant keys-migrate acme") {
		t.Fatalf("err = %v", err)
	}
	if !strings.Contains(out, "obelix-acme-default/web (container)") {
		t.Fatalf("the report was not printed before the error:\n%s", out)
	}
}

func TestTenantRevokeDryRunTouchesNoMachine(t *testing.T) {
	removals := &fakeKeyRemovals{}
	if _, err := executeAdminForTestWithConfig(t, keyRemovalConfig(removals, "alice"), "tenant", "revoke", "acme", "alice", "--dry-run"); err != nil {
		t.Fatal(err)
	}
	if len(removals.steps) != 0 {
		t.Fatalf("steps = %v", removals.steps)
	}
}

func TestTenantRemoveSSHKeyRemovesTheKeyFromEveryMachine(t *testing.T) {
	removals := &fakeKeyRemovals{}
	out, err := executeAdminForTestWithConfig(t, keyRemovalConfig(removals), "tenant", "remove-ssh-key", "acme", "ssh-ed25519 BBBB old-laptop")
	if err != nil {
		t.Fatal(err)
	}
	if want := []string{"remove key obelix/acme/ssh-ed25519 BBBB old-laptop", "strip obelix/acme"}; !slices.Equal(removals.steps, want) {
		t.Fatalf("steps = %v, want %v", removals.steps, want)
	}
	if !strings.Contains(out, "Tenant acme now authorizes 1 key(s) of its own.\n") || !strings.Contains(out, "revoked keys: 2 removed, none present") {
		t.Fatalf("output:\n%s", out)
	}
}

// With JSON output stdout is the plan alone; the rows of the strip are
// progress and go to stderr.
func TestTenantRevokeJSONKeepsTheMachineRowsOffStdout(t *testing.T) {
	removals := &fakeKeyRemovals{}
	stdout, stderr, err := executeAdminForTestWithConfigAndStderr(t, keyRemovalConfig(removals, "alice", "bob"), "--json", "tenant", "revoke", "acme", "alice")
	if err != nil {
		t.Fatal(err)
	}
	var plan map[string]any
	if err := json.Unmarshal([]byte(stdout), &plan); err != nil {
		t.Fatalf("stdout is not one JSON value: %v\n%s", err, stdout)
	}
	for _, want := range []string{"Tenant acme members: bob\n", "obelix-acme-default/web (container): NOT-INSTALLED; revoked keys: 2 removed, none present\n"} {
		if !strings.Contains(stderr, want) {
			t.Fatalf("stderr lacks %q:\n%s", want, stderr)
		}
	}
}
