package incusx

import (
	"bytes"
	"context"
	"errors"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func tombstones(t *testing.T, server *fakeMembersServer, infraProject string) []string {
	t.Helper()
	removed, err := tenant.ParseRemovedKeys(server.projects[infraProject].Config[meta.KeyV2RemovedKeys])
	if err != nil {
		t.Fatal(err)
	}
	var rows []string
	for _, entry := range removed {
		rows = append(rows, entry.Origin+": "+entry.Key)
	}
	return rows
}

// acmeWithMembers is tenant acme with both members and a Kitchen, published.
func acmeWithMembers(t *testing.T) (TenantCreator, *fakeKeyFleet, *bytes.Buffer) {
	t.Helper()
	fleet := newFakeKeyFleet()
	delete(fleet.execErr, "sc2-acme-zp/broken")
	for id := range map[string]bool{"sc2-acme-zp/old": true, "sc2-acme-zp/broken": true, "sc2-acme-web/new": true, "sc2-acme-web/half": true} {
		fleet.state[id] = tenant.MachineKeysEffective
	}
	var warnings bytes.Buffer
	creator := TenantCreator{Server: fleet, Warnings: &warnings}
	ctx := context.Background()
	for _, member := range []string{"thieso2", "skorfmann"} {
		if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme", member); err != nil {
			t.Fatal(err)
		}
	}
	if err := creator.storeKitchenRecord(fleet.fakeMembersServer, "sc2", "acme", &KitchenRecord{Project: "zp", Machine: "kitchen", SSHKey: "ssh-ed25519 KITCHEN kitchen@kitchen"}, true); err != nil {
		t.Fatal(err)
	}
	if _, err := creator.AddTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 OPS ops@laptop"); err != nil {
		t.Fatal(err)
	}
	return creator, fleet, &warnings
}

// Every removal stores the tombstone of exactly the key it took away, in the
// write that removes the fact, and leaves the key file without the key.
func TestEveryRemovalTombstonesTheKeyItTakesAway(t *testing.T) {
	ctx := context.Background()
	for name, tc := range map[string]struct {
		remove func(TenantCreator, *fakeKeyFleet) error
		want   string
		gone   string
	}{
		"member revoke": {func(c TenantCreator, _ *fakeKeyFleet) error {
			_, err := c.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann")
			return err
		}, "member skorfmann: ssh-ed25519 SEB", "SEB"},
		"tenant remove-ssh-key": {func(c TenantCreator, _ *fakeKeyFleet) error {
			_, err := c.RemoveTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 OPS another-comment")
			return err
		}, "tenant: ssh-ed25519 OPS", "OPS"},
		"kitchen destroy": {func(c TenantCreator, f *fakeKeyFleet) error {
			return c.storeKitchenRecord(f.fakeMembersServer, "sc2", "acme", nil, true)
		}, "kitchen: ssh-ed25519 KITCHEN", "KITCHEN"},
		"allowlist removal": {func(c TenantCreator, _ *fakeKeyFleet) error {
			_, err := c.SuspendUserV2(ctx, "sc2", "Skorfmann ")
			return err
		}, "member skorfmann: ssh-ed25519 SEB", "SEB"},
	} {
		t.Run(name, func(t *testing.T) {
			creator, fleet, _ := acmeWithMembers(t)
			if got := tombstones(t, fleet.fakeMembersServer, "sc2-acme"); len(got) != 0 {
				t.Fatalf("fixture: tombstones before any removal: %v", got)
			}
			if err := tc.remove(creator, fleet); err != nil {
				t.Fatal(err)
			}
			if got := tombstones(t, fleet.fakeMembersServer, "sc2-acme"); !slices.Equal(got, []string{tc.want}) {
				t.Fatalf("tombstones = %v, want %q", got, tc.want)
			}
			assertKeysPublished(t, fleet.fakeMembersServer, "sc2-acme-zp", "sc2-acme-web")
			if published := derivedKeys(fleet.fakeMembersServer).File().Content; bytes.Contains(published, []byte(tc.gone)) {
				t.Fatalf("the key file still holds %s:\n%s", tc.gone, published)
			}
			if got := profileKeys(t, fleet.fakeMembersServer, "sc2-acme-zp"); strings.Contains(got, tc.gone) {
				t.Fatalf("the profile still bakes %s: %s", tc.gone, got)
			}
		})
	}
}

// A grant, an added key, a replaced key list and a login that replaces the
// tenant's own key remove nothing a strip may act on.
func TestOnlyRemovalsWriteTombstones(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	if err := creator.SetTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 ROTATED new-laptop", nil); err != nil {
		t.Fatal(err)
	}
	fleet.projects["sc2-skorfmann"].Config[keyV2SSHKey] = "ssh-ed25519 SEB2 sebastian@new"
	if err := creator.RenderTenantProfilesV2(ctx, "sc2", "acme"); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, fleet.fakeMembersServer, "sc2-acme"); len(got) != 0 {
		t.Fatalf("tombstones = %v", got)
	}
}

func TestAGrantForgetsTheTombstoneOfItsKey(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	if _, err := creator.RemoveTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 OPS"); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, server, "sc2-acme"); len(got) != 2 {
		t.Fatalf("fixture: tombstones = %v", got)
	}
	if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, server, "sc2-acme"); !slices.Equal(got, []string{"tenant: ssh-ed25519 OPS"}) {
		t.Fatalf("after the member was granted again: tombstones = %v", got)
	}
	// A member logs in with the key that was the tenant's own. That is
	// another grant than the one that was removed: the tombstone waits, on
	// no strip list, for the day the member's login replaces the key.
	server.projects["sc2-thieso2"].Config[keyV2SSHKey] = "ssh-ed25519 OPS thies@ops-laptop"
	if err := creator.RenderTenantProfilesV2(ctx, "sc2", "acme"); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, server, "sc2-acme"); !slices.Equal(got, []string{"tenant: ssh-ed25519 OPS"}) {
		t.Fatalf("a member's grant deleted the tombstone of the tenant's key: %v", got)
	}
	if _, strip, err := tenantKeyStrip(server, "sc2", "acme", server.projects["sc2-acme"].Config); err != nil || strip.Revoked() != 0 {
		t.Fatalf("the strip list names a key a member holds: %d, %v", strip.Revoked(), err)
	}
	// The tenant's own grant of it is what forgets the tombstone.
	if _, err := creator.AddTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 OPS ops@laptop"); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, server, "sc2-acme"); len(got) != 0 {
		t.Fatalf("after the tenant was given the key again: tombstones = %v", got)
	}
	if _, ok := server.projects["sc2-acme"].Config[meta.KeyV2RemovedKeys]; ok {
		t.Fatal("an empty tombstone list is still stored")
	}
}

func TestStripRevokedKeysCleansEveryRunningMachineAndListsTheRest(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	everyone := []string{"ssh-ed25519 AAAA owner", "ssh-ed25519 THIES thies", "ssh-ed25519 SEB sebastian", "ssh-ed25519 HAND added-by-hand"}
	for _, id := range []string{"sc2-acme-zp/old", "sc2-acme-zp/broken", "sc2-acme-zp/off", "sc2-acme-web/new", "sc2-acme-web/half"} {
		fleet.authorized[id] = slices.Clone(everyone)
	}
	fleet.stripErr["sc2-acme-zp/broken"] = errors.New("agent not running")
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	fleet.events = nil

	statuses, err := creator.StripRevokedKeys(ctx, "sc2", "acme")
	var rows []string
	for _, status := range statuses {
		rows = append(rows, status.Text())
	}
	wantRows := []string{
		"sc2-acme-web/new (virtual-machine): running; revoked keys: 1 removed, none present, 1 unmanaged line(s)",
		"sc2-acme-web/half (container): running; revoked keys: 1 removed, none present, 1 unmanaged line(s)",
		"sc2-acme-zp/old (container): running; revoked keys: 1 removed, none present, 1 unmanaged line(s)",
		"sc2-acme-zp/broken (container): running; REVOKED KEYS NOT CHECKED: agent not running",
		"sc2-acme-zp/off (virtual-machine): stopped: stopped",
		"sc2-acme-zp/bare (container): bare",
	}
	if !slices.Equal(rows, wantRows) {
		t.Fatalf("rows:\n%s\nwant:\n%s", strings.Join(rows, "\n"), strings.Join(wantRows, "\n"))
	}
	if err == nil || !strings.Contains(err.Error(), "1 Machine(s) still hold a revoked key") {
		t.Fatalf("err = %v, want the one Machine that could not be asked", err)
	}
	for _, strip := range fleet.strips {
		if !strings.HasPrefix(strip, "remove ") || !strings.HasSuffix(strip, ": SEB") {
			t.Fatalf("a strip ran with another list than the one revoked key: %v", fleet.strips)
		}
	}
	for _, id := range []string{"sc2-acme-zp/old", "sc2-acme-web/new", "sc2-acme-web/half"} {
		if got := strings.Join(fleet.authorized[id], "\n"); strings.Contains(got, "SEB") || !strings.Contains(got, "THIES") || !strings.Contains(got, "AAAA") || !strings.Contains(got, "HAND") {
			t.Fatalf("%s holds %q after the strip", id, got)
		}
	}
	if got := strings.Join(fleet.authorized["sc2-acme-zp/off"], "\n"); !strings.Contains(got, "SEB") {
		t.Fatal("the stopped Machine was entered")
	}
	// A revoke is one exec per Machine: it does not read the sshd setup.
	if len(fleet.events) != 0 {
		t.Fatalf("a revoke ran the sshd check or apply: %v", fleet.events)
	}

	// The catch-up: the stopped Machine runs, the broken one answers.
	delete(fleet.stripErr, "sc2-acme-zp/broken")
	fleet.instances["sc2-acme-zp"][2].StatusCode = 103
	fleet.instances["sc2-acme-zp"][2].Status = "Running"
	fleet.state["sc2-acme-zp/off"] = tenant.MachineKeysEffective
	if _, _, err := creator.MigrateMachineKeys(ctx, "sc2", []string{"acme"}, false); err != nil {
		t.Fatalf("keys-migrate after the Machines came back: %v", err)
	}
	for id, lines := range fleet.authorized {
		if strings.Contains(strings.Join(lines, "\n"), "SEB") {
			t.Fatalf("%s still holds the revoked key after keys-migrate", id)
		}
	}
}

// A key that was removed once and is granted now is on no strip list,
// whichever fact grants it.
func TestStripRevokedKeysNeverListsAGrantedKey(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	fleet.authorized["sc2-acme-zp/old"] = []string{"ssh-ed25519 SEB sebastian", "ssh-ed25519 GONE gone"}
	// The stored list tombstones every key of the set and one that is gone.
	// forgetRegrantedKeys has not run: the strip list alone must hold.
	removed, _ := tenant.RemovedKeys(nil).Record(time.Now(), tenant.RemovedKeyOriginTenant,
		"ssh-ed25519 AAAA", "ssh-ed25519 OPS", "ssh-ed25519 THIES", "ssh-ed25519 SEB", "ssh-ed25519 KITCHEN", "ssh-ed25519 GONE")
	server.projects["sc2-acme"].Config[meta.KeyV2RemovedKeys] = removed.Format()
	if _, err := creator.StripRevokedKeys(ctx, "sc2", "acme"); err != nil {
		t.Fatal(err)
	}
	if len(fleet.strips) == 0 {
		t.Fatal("no strip ran")
	}
	for _, strip := range fleet.strips {
		if !strings.HasSuffix(strip, ": GONE") {
			t.Fatalf("the strip list holds more than the one key nothing grants: %s", strip)
		}
	}
	if got := fleet.authorized["sc2-acme-zp/old"]; !slices.Equal(got, []string{"ssh-ed25519 SEB sebastian"}) {
		t.Fatalf("the Machine holds %v", got)
	}
}

func TestNoKeyIsStrippedWhenTheFactsCannotBeRead(t *testing.T) {
	ctx := context.Background()
	for name, breakFact := range map[string]func(*fakeMembersServer) string{
		"a member's Personal Tenant cannot be read": func(s *fakeMembersServer) string {
			s.projectErr = map[string]error{"sc2-thieso2": errors.New("database is locked")}
			return "database is locked"
		},
		"the Kitchen record cannot be parsed": func(s *fakeMembersServer) string {
			s.projects["sc2-acme"].Config[meta.KeyV2Kitchen] = "{not json"
			return "Kitchen record"
		},
		"the tombstones cannot be parsed": func(s *fakeMembersServer) string {
			s.projects["sc2-acme"].Config[meta.KeyV2RemovedKeys] = "{not json"
			return "removed-keys record"
		},
	} {
		t.Run(name, func(t *testing.T) {
			creator, fleet, _ := acmeWithMembers(t)
			fleet.authorized["sc2-acme-zp/old"] = []string{"ssh-ed25519 SEB sebastian"}
			if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
				t.Fatal(err)
			}
			cause := breakFact(fleet.fakeMembersServer)
			statuses, err := creator.StripRevokedKeys(ctx, "sc2", "acme")
			if err == nil || !strings.Contains(err.Error(), cause) || !strings.Contains(err.Error(), "no key is removed from any Machine") {
				t.Fatalf("err = %v, want the cause %q and that nothing was removed", err, cause)
			}
			if len(statuses) != 0 || len(fleet.strips) != 0 {
				t.Fatalf("Machines were asked: %v, %v", statuses, fleet.strips)
			}
			// keys-migrate still sets up sshd, strips nothing and says why.
			_, statuses, err = creator.MigrateMachineKeys(ctx, "sc2", []string{"acme"}, false)
			if err == nil || !strings.Contains(err.Error(), "no key is removed from any Machine") {
				t.Fatalf("keys-migrate: err = %v", err)
			}
			if len(fleet.strips) != 0 || len(statuses) == 0 {
				t.Fatalf("keys-migrate: strips %v, %d rows", fleet.strips, len(statuses))
			}
			for _, status := range statuses {
				if status.RevokedKeys != nil {
					t.Fatalf("%s reports revoked keys without a strip list", status.Machine)
				}
			}
			if got := fleet.authorized["sc2-acme-zp/old"]; len(got) != 1 {
				t.Fatalf("the Machine lost a line: %v", got)
			}
		})
	}
}

func TestMigrateCheckCountsRevokedKeysAndRemovesNone(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	fleet.authorized["sc2-acme-zp/old"] = []string{"ssh-ed25519 SEB sebastian", "ssh-ed25519 SEB again", "ssh-ed25519 HAND hand"}
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	_, statuses, err := creator.MigrateMachineKeys(ctx, "sc2", []string{"acme"}, true)
	if err == nil || !strings.Contains(err.Error(), "1 Machine(s) still hold a revoked key") {
		t.Fatalf("err = %v", err)
	}
	for _, strip := range fleet.strips {
		if !strings.HasPrefix(strip, "count ") {
			t.Fatalf("--check removed: %v", fleet.strips)
		}
	}
	if got := fleet.authorized["sc2-acme-zp/old"]; len(got) != 3 {
		t.Fatalf("--check changed the Machine: %v", got)
	}
	for _, status := range statuses {
		if status.Machine == "old" {
			if report := status.RevokedKeys; report == nil || report.Present != 2 || report.Removed != 0 || report.Unmanaged != 1 || status.Settled() {
				t.Fatalf("old: %+v, settled %v", status.RevokedKeys, status.Settled())
			}
		}
	}
}

// A member whose keys cannot be read cannot be tombstoned, so the revoke
// stops before it stores anything.
func TestAMemberWhoseKeysCannotBeReadIsNotRemoved(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	fleet.projectErr = map[string]error{"sc2-skorfmann": errors.New("database is locked")}
	_, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann")
	if err == nil || !strings.Contains(err.Error(), "nothing was changed") {
		t.Fatalf("err = %v", err)
	}
	if got := fleet.projects["sc2-acme"].Config[keyV2Members]; !strings.Contains(got, "skorfmann") {
		t.Fatalf("members = %q", got)
	}
}

// The natural order of an offboarding deletes the Personal Tenant first.
// The member's keys are then in no fact, and still on every Machine.
func TestALeavingMemberWithoutAPersonalTenantIsTombstonedFromWhatIsLeft(t *testing.T) {
	ctx := context.Background()
	for name, tc := range map[string]struct {
		prepare   func(*fakeKeyFleet)
		loginKeys []string
		want      []string
		warned    bool
	}{
		"the published key file still has the member's section": {
			want: []string{"member skorfmann: ssh-ed25519 SEB"},
		},
		"the caller knows the login key": {
			prepare: func(f *fakeKeyFleet) {
				for _, project := range []string{"sc2-acme-zp", "sc2-acme-web"} {
					delete(keyStorage(f.fakeMembersServer, project).files, "sc-keys/dev")
				}
			},
			loginKeys: []string{"ssh-ed25519 LOGIN seb@laptop"},
			want:      []string{"member skorfmann: ssh-ed25519 LOGIN"},
		},
		"nothing is left": {
			prepare: func(f *fakeKeyFleet) {
				for _, project := range []string{"sc2-acme-zp", "sc2-acme-web"} {
					delete(keyStorage(f.fakeMembersServer, project).files, "sc-keys/dev")
				}
			},
			warned: true,
		},
	} {
		for _, path := range []string{"member revoke", "allowlist removal"} {
			t.Run(name+", "+path, func(t *testing.T) {
				creator, fleet, warnings := acmeWithMembers(t)
				delete(fleet.projects, "sc2-skorfmann")
				if tc.prepare != nil {
					tc.prepare(fleet)
				}
				warnings.Reset()
				var err error
				if path == "member revoke" {
					_, err = creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann", tc.loginKeys...)
				} else {
					var suspension tenant.Suspension
					suspension, err = creator.SuspendUserV2(ctx, "sc2", "skorfmann", tc.loginKeys...)
					if !slices.Equal(suspension.Tenants, []string{"acme"}) {
						t.Fatalf("suspended in %v", suspension.Tenants)
					}
				}
				if err != nil {
					t.Fatal(err)
				}
				if got := tombstones(t, fleet.fakeMembersServer, "sc2-acme"); !slices.Equal(got, tc.want) {
					t.Fatalf("tombstones = %v, want %v", got, tc.want)
				}
				if warned := strings.Contains(warnings.String(), "NO KEY OF skorfmann WAS REVOKED"); warned != tc.warned {
					t.Fatalf("warned = %v, want %v:\n%s", warned, tc.warned, warnings.String())
				}
			})
		}
	}
}

// The users-table key is what the per-Machine key write put on the Machines.
// It is tombstoned beside the Personal Tenant's keys, which may differ.
func TestARemovalTombstonesTheLoginKeyBesideThePersonalTenantsKeys(t *testing.T) {
	creator, fleet, _ := acmeWithMembers(t)
	if _, err := creator.RemoveTenantMemberV2(context.Background(), "sc2", "acme", "skorfmann", "ssh-ed25519 LOGIN seb@laptop"); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, fleet.fakeMembersServer, "sc2-acme"); !slices.Equal(got, []string{"member skorfmann: ssh-ed25519 SEB", "member skorfmann: ssh-ed25519 LOGIN"}) {
		t.Fatalf("tombstones = %v", got)
	}
}

// A removed-keys record that cannot be read must not make every revoke of
// the tenant fail.
func TestADamagedTombstoneRecordDoesNotStopARevoke(t *testing.T) {
	ctx := context.Background()
	creator, fleet, warnings := acmeWithMembers(t)
	fleet.projects["sc2-acme"].Config[meta.KeyV2RemovedKeys] = `[{"key":"ssh-ed25519 OLD","origin":"tenant","at":"2026-12-01T00:00:00Z"},{"key":"not a key"}]`
	if _, err := creator.StripRevokedKeys(ctx, "sc2", "acme"); err == nil {
		t.Fatal("a strip ran from a record it could not read")
	}
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, fleet.fakeMembersServer, "sc2-acme"); !slices.Equal(got, []string{"tenant: ssh-ed25519 OLD", "member skorfmann: ssh-ed25519 SEB"}) {
		t.Fatalf("tombstones = %v", got)
	}
	if !strings.Contains(warnings.String(), "The record is rewritten with the 1 tombstone(s) that could be read") {
		t.Fatalf("no warning about the lost part:\n%s", warnings.String())
	}
}

func TestRemovingAKeyTheTenantNeverHeldWarns(t *testing.T) {
	creator, fleet, warnings := acmeWithMembers(t)
	if _, err := creator.RemoveTenantSSHKeyV2(context.Background(), "sc2", "acme", "ssh-ed25519 STRAY left-behind"); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(warnings.String(), "ssh-ed25519 STRAY is not one of the tenant's own keys") {
		t.Fatalf("warnings:\n%s", warnings.String())
	}
	if got := tombstones(t, fleet.fakeMembersServer, "sc2-acme"); !slices.Equal(got, []string{"tenant: ssh-ed25519 STRAY"}) {
		t.Fatalf("tombstones = %v", got)
	}
	warnings.Reset()
	if _, err := creator.RemoveTenantSSHKeyV2(context.Background(), "sc2", "acme", "ssh-ed25519 OPS"); err != nil || strings.Contains(warnings.String(), "not one of") {
		t.Fatalf("removing a key of the tenant: %v\n%s", err, warnings.String())
	}
}

// A strip takes minutes. A key that is granted again while it runs must not
// be on the list of the Machines it has not reached yet.
func TestAStripReadsTheGrantsAgainForEveryMachine(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	for _, id := range []string{"sc2-acme-zp/old", "sc2-acme-zp/broken", "sc2-acme-web/new", "sc2-acme-web/half"} {
		fleet.authorized[id] = []string{"ssh-ed25519 SEB sebastian"}
	}
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	fleet.afterStrip = func(string) {
		fleet.afterStrip = nil
		if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := creator.StripRevokedKeys(ctx, "sc2", "acme"); err != nil {
		t.Fatal(err)
	}
	if len(fleet.strips) != 1 {
		t.Fatalf("strips after the key was granted again: %v", fleet.strips)
	}
	holding := 0
	for _, lines := range fleet.authorized {
		holding += len(lines)
	}
	if holding != 3 {
		t.Fatalf("%d Machines still hold the key that was granted again, want 3: %v", holding, fleet.authorized)
	}
}

// A grant stored while the strip writes the key files has published the
// newer set. The strip must not leave its older one over it.
func TestAStripDoesNotLeaveAnOlderSetPublished(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	// The stale file makes the strip write, and the grant lands in that write.
	stale := keyStorage(server, "sc2-acme-web").files["sc-keys/dev"]
	stale.content = append(bytes.Clone(stale.content), "ssh-ed25519 OLD old\n"...)
	keyStorage(server, "sc2-acme-web").files["sc-keys/dev"] = stale
	keyStorage(server, "sc2-acme-web").onReplace = func() {
		keyStorage(server, "sc2-acme-web").onReplace = nil
		members := server.projects["sc2-acme"].Config[keyV2Members]
		server.projects["sc2-acme"].Config[keyV2Members] = members + ",skorfmann"
	}
	if _, err := creator.StripRevokedKeys(ctx, "sc2", "acme"); err != nil {
		t.Fatal(err)
	}
	for _, project := range []string{"sc2-acme-zp", "sc2-acme-web"} {
		if got := string(keyStorage(server, project).files["sc-keys/dev"].content); !strings.Contains(got, "SEB") {
			t.Fatalf("%s publishes the set from before the grant:\n%s", project, got)
		}
	}
	if len(fleet.strips) != 0 {
		t.Fatalf("the key that was granted again was stripped: %v", fleet.strips)
	}
}

// A run whose time is up enters no further Machine and says how many it left.
func TestAStripStopsAtTheNextMachineWhenItsTimeIsUp(t *testing.T) {
	creator, fleet, _ := acmeWithMembers(t)
	if _, err := creator.RemoveTenantMemberV2(context.Background(), "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancelCause(context.Background())
	fleet.afterStrip = func(string) { cancel(errors.New("the budget of 8m0s is used up")) }
	statuses, err := creator.StripRevokedKeys(ctx, "sc2", "acme")
	if len(fleet.strips) != 1 {
		t.Fatalf("Machines entered after the time was up: %v", fleet.strips)
	}
	if err == nil || !strings.Contains(err.Error(), "the run was stopped (the budget of 8m0s is used up) before 3 running Machine(s) were asked") || strings.Count(err.Error(), "\n") != 0 {
		t.Fatalf("err = %v, want one line that counts the Machines left", err)
	}
	var rows []string
	for _, status := range statuses {
		rows = append(rows, status.Machine+" "+string(status.State))
	}
	if !slices.Equal(rows, []string{"new running", "off stopped", "bare bare"}) {
		t.Fatalf("rows = %v", rows)
	}
}

// A script that is given up on is cancelled, not left in the Machine.
func TestAnExecThatIsGivenUpOnIsCancelled(t *testing.T) {
	creator, fleet, _ := acmeWithMembers(t)
	if _, err := creator.RemoveTenantMemberV2(context.Background(), "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	fleet.hung = map[string]bool{"sc2-acme-web/new": true}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	statuses, err := creator.StripRevokedKeys(ctx, "sc2", "acme")
	if err == nil || !fleet.cancelled {
		t.Fatalf("err = %v, exec cancelled = %v", err, fleet.cancelled)
	}
	if len(statuses) == 0 || statuses[0].Machine != "new" || statuses[0].RevokedKeysError == "" {
		t.Fatalf("statuses = %+v", statuses)
	}
}

// While the tenant has no revoked key a revoke enters no Machine, and the
// count of unmanaged lines that keys-migrate still runs fails nothing: a
// Machine made from an image without awk passed before the strip existed.
func TestWithNoRevokedKeyNoMachineCanFailARun(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	for _, id := range []string{"sc2-acme-zp/old", "sc2-acme-zp/broken", "sc2-acme-web/new", "sc2-acme-web/half"} {
		fleet.stripErr[id] = errors.New("awk: not found")
	}
	statuses, err := creator.StripRevokedKeys(ctx, "sc2", "acme")
	if err != nil || len(fleet.strips) != 0 || len(statuses) != 6 {
		t.Fatalf("a strip with an empty list: err = %v, execs = %v, %d rows", err, fleet.strips, len(statuses))
	}
	_, statuses, err = creator.MigrateMachineKeys(ctx, "sc2", []string{"acme"}, false)
	if err != nil {
		t.Fatalf("keys-migrate failed on the count of unmanaged lines: %v", err)
	}
	for _, strip := range fleet.strips {
		if !strings.HasPrefix(strip, "count ") {
			t.Fatalf("a run with an empty list ran the removing script: %v", fleet.strips)
		}
	}
	if got := statuses[0].Text(); got != "sc2-acme-web/new (virtual-machine): effective: detail of new; unmanaged lines not counted: awk: not found" {
		t.Fatalf("row = %q", got)
	}
}

func TestSuspendAndResumeAUser(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	// skorfmann is also a member of acme-eu.
	server.projects["sc2-acme-eu"].Config[keyV2CIDR] = server.projects["sc2-acme"].Config[keyV2CIDR]
	if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme-eu", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	personalKeys := server.projects["sc2-skorfmann"].Config[keyV2SSHKey]

	// The first try fails in the second Shared Tenant.
	server.updateErr = map[string]error{"sc2-acme-eu": errors.New("etag mismatch")}
	suspension, err := creator.SuspendUserV2(ctx, "sc2", "skorfmann")
	if err == nil || !strings.Contains(err.Error(), "acme-eu") || !slices.Equal(suspension.Tenants, []string{"acme", "acme-eu"}) || suspension.Unrendered != nil {
		t.Fatalf("suspension = %+v, err = %v", suspension, err)
	}
	if suspended, err := creator.UserSuspendedV2(ctx, "sc2", "skorfmann"); err != nil || !suspended {
		t.Fatalf("UserSuspendedV2 = %v, %v", suspended, err)
	}
	server.updateErr = nil
	if suspension, err = creator.SuspendUserV2(ctx, "sc2", "skorfmann"); err != nil || !slices.Equal(suspension.Tenants, []string{"acme", "acme-eu"}) {
		t.Fatalf("the retry: suspension = %+v, err = %v", suspension, err)
	}
	if server.projects["sc2-skorfmann"].Config[meta.KeyV2Suspended] == "" {
		t.Fatal("no suspended fact on the Personal Tenant")
	}
	if got := server.projects["sc2-skorfmann"].Config[keyV2SSHKey]; got != personalKeys {
		t.Fatalf("the Personal Tenant's own keys changed: %q", got)
	}
	for _, infra := range []string{"sc2-acme", "sc2-acme-eu"} {
		if got := tombstones(t, server, infra); !slices.Equal(got, []string{"member skorfmann: ssh-ed25519 SEB"}) {
			t.Fatalf("%s: tombstones = %v", infra, got)
		}
		if got := server.projects[infra].Config[keyV2Members]; !strings.Contains(got, "skorfmann") {
			t.Fatalf("%s: the membership was removed: %q", infra, got)
		}
	}
	for _, project := range []string{"sc2-acme-zp", "sc2-acme-web", "sc2-acme-eu-default"} {
		if got := keyStorage(server, project).files["sc-keys/dev"].content; bytes.Contains(got, []byte("SEB")) || len(got) == 0 {
			t.Fatalf("%s still publishes the suspended member's key:\n%s", project, got)
		}
	}
	if got := profileKeys(t, server, "sc2-acme-zp"); strings.Contains(got, "SEB") || !strings.Contains(got, "THIES") {
		t.Fatalf("profile keys = %q", got)
	}

	// A login that was in flight resumes the user after the removal's last
	// suspend: the fact is set, and a render since has forgotten nothing. The
	// suspend that follows must tombstone again whatever it finds.
	for _, infra := range []string{"sc2-acme", "sc2-acme-eu"} {
		delete(server.projects[infra].Config, meta.KeyV2RemovedKeys)
	}
	if _, err = creator.SuspendUserV2(ctx, "sc2", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	for _, infra := range []string{"sc2-acme", "sc2-acme-eu"} {
		if got := tombstones(t, server, infra); !slices.Equal(got, []string{"member skorfmann: ssh-ed25519 SEB"}) {
			t.Fatalf("%s: a suspend with the fact already set tombstoned %v", infra, got)
		}
	}

	// Allowlisted again: the fact goes, the keys and nothing else come back.
	tenants, err := creator.ResumeUserV2(ctx, "sc2", "skorfmann")
	if err != nil || !slices.Equal(tenants, []string{"acme", "acme-eu"}) {
		t.Fatalf("resume: tenants = %v, err = %v", tenants, err)
	}
	if _, ok := server.projects["sc2-skorfmann"].Config[meta.KeyV2Suspended]; ok {
		t.Fatal("the suspended fact is still there")
	}
	for _, infra := range []string{"sc2-acme", "sc2-acme-eu"} {
		if got := tombstones(t, server, infra); len(got) != 0 {
			t.Fatalf("%s: tombstones after the resume = %v", infra, got)
		}
	}
	assertKeysPublished(t, server, "sc2-acme-zp", "sc2-acme-web")
	if got := keyStorage(server, "sc2-acme-eu-default").files["sc-keys/dev"].content; !bytes.Contains(got, []byte("SEB")) {
		t.Fatalf("acme-eu does not publish the key again:\n%s", got)
	}

	// A user who is not suspended costs a read and no write.
	server.updates = nil
	if tenants, err = creator.ResumeUserV2(ctx, "sc2", "skorfmann"); err != nil || tenants != nil || len(server.updates) != 0 {
		t.Fatalf("a second resume: tenants = %v, err = %v, wrote %v", tenants, err, server.updates)
	}
	if suspended, err := creator.UserSuspendedV2(ctx, "sc2", "skorfmann"); err != nil || suspended {
		t.Fatalf("UserSuspendedV2 after the resume = %v, %v", suspended, err)
	}
	if suspension, err = creator.SuspendUserV2(ctx, "sc2", "nobody-here"); err != nil || suspension.Tenants != nil {
		t.Fatalf("a user without a Personal Tenant: suspension = %+v, err = %v", suspension, err)
	}
}

func TestAFullTombstoneListWarnsAboutTheKeyItDrops(t *testing.T) {
	ctx := context.Background()
	creator, fleet, warnings := acmeWithMembers(t)
	var removed tenant.RemovedKeys
	for i := 0; i < tenant.MaxRemovedKeys; i++ {
		removed, _ = removed.Record(time.Now(), tenant.RemovedKeyOriginTenant, "ssh-ed25519 OLD"+strings.Repeat("x", i))
	}
	fleet.projects["sc2-acme"].Config[meta.KeyV2RemovedKeys] = removed.Format()
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	got := tombstones(t, fleet.fakeMembersServer, "sc2-acme")
	if len(got) != tenant.MaxRemovedKeys || got[len(got)-1] != "member skorfmann: ssh-ed25519 SEB" || got[0] != "tenant: ssh-ed25519 OLDx" {
		t.Fatalf("%d tombstones, first %q, last %q", len(got), got[0], got[len(got)-1])
	}
	if text := warnings.String(); !strings.Contains(text, "removed-keys record is full") || !strings.Contains(text, "keys-migrate --check acme") {
		t.Fatalf("warnings = %q", text)
	}
}

// The render of a Kitchen destroy may write the infra project itself, to
// forget a tombstone. The record and the Kitchen key's tombstone must still
// be stored.
func TestKitchenDestroyStoresItsTombstoneAfterTheRenderWroteTheProject(t *testing.T) {
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	stale, _ := tenant.RemovedKeys(nil).Record(time.Now(), tenant.RemovedKeyOriginMember("thieso2"), "ssh-ed25519 THIES")
	server.projects["sc2-acme"].Config[meta.KeyV2RemovedKeys] = stale.Format()
	if err := creator.storeKitchenRecord(server, "sc2", "acme", nil, true); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, server, "sc2-acme"); !slices.Equal(got, []string{"kitchen: ssh-ed25519 KITCHEN"}) {
		t.Fatalf("tombstones = %v", got)
	}
	if _, ok := server.projects["sc2-acme"].Config[meta.KeyV2Kitchen]; ok {
		t.Fatal("the Kitchen record is still stored")
	}
}

// The script exits non-zero when it could not read or rewrite a file. Its
// count is then not the whole Machine, and the row must not read as clean.
func TestAStripThatDidNotReadEveryFileIsNotAReport(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	fleet.stripExit["sc2-acme-zp/old"] = 1
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	statuses, err := creator.StripRevokedKeys(ctx, "sc2", "acme")
	if err == nil {
		t.Fatal("the strip reported every Machine clean")
	}
	for _, status := range statuses {
		if failed := status.Machine == "old"; failed != (status.RevokedKeysError != "") {
			t.Fatalf("%s: %s", status.Machine, status.Text())
		}
		// What the script did report of the Machine is kept beside the error.
		if status.Machine == "old" && (status.RevokedKeys == nil || !strings.Contains(status.Text(), "REVOKED KEYS NOT CHECKED") || !strings.Contains(status.Text(), "revoked keys: ")) {
			t.Fatalf("the report of the failed Machine was dropped: %s", status.Text())
		}
	}
}

// A render that read its facts before a revoke was stored must not delete the
// tombstone the revoke wrote: it still saw the key as granted.
func TestARenderDoesNotForgetATombstoneStoredSinceItReadTheFacts(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	before := map[string]string{}
	for key, value := range server.projects["sc2-acme"].Config {
		before[key] = value
	}
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	if err := creator.renderProfilesAndPublishKeys(server, "acme", "sc2-acme", before); err != nil {
		t.Fatal(err)
	}
	if got := tombstones(t, server, "sc2-acme"); !slices.Equal(got, []string{"member skorfmann: ssh-ed25519 SEB"}) {
		t.Fatalf("tombstones = %v", got)
	}
}

// The revoke only warned when its publication failed. The strip publishes
// again, and says so when the revoked key is still published.
func TestStripRevokedKeysPublishesFirst(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
		t.Fatal(err)
	}
	stale := keyStorage(server, "sc2-acme-zp").files["sc-keys/dev"]
	stale.content = append(bytes.Clone(stale.content), "ssh-ed25519 SEB sebastian\n"...)
	keyStorage(server, "sc2-acme-zp").files["sc-keys/dev"] = stale
	if _, err := creator.StripRevokedKeys(ctx, "sc2", "acme"); err != nil {
		t.Fatal(err)
	}
	if got := string(keyStorage(server, "sc2-acme-zp").files["sc-keys/dev"].content); strings.Contains(got, "SEB") {
		t.Fatalf("the revoked key is still published after the strip:\n%s", got)
	}

	keyStorage(server, "sc2-acme-zp").files["sc-keys/dev"] = stale
	keyStorage(server, "sc2-acme-zp").replaceErr = errors.New("volume busy")
	if _, err := creator.StripRevokedKeys(ctx, "sc2", "acme"); err == nil || !strings.Contains(err.Error(), "still published") {
		t.Fatalf("err = %v, want the publication that failed", err)
	}
}

// A Shared Tenant that stores the suspension and then cannot render is not a
// suspension that failed: the user's keys are tombstoned there, and nothing
// the removal does next depends on that tenant's profiles.
func TestSuspendTellsATenantThatDidNotRenderFromOneThatDidNotStore(t *testing.T) {
	ctx := context.Background()
	creator, fleet, _ := acmeWithMembers(t)
	server := fleet.fakeMembersServer
	if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme-eu", "skorfmann"); err == nil {
		t.Fatal("fixture: acme-eu rendered without a CIDR")
	}
	server.projects["sc2-acme-eu"].Config[keyV2Members] = "skorfmann"
	suspension, err := creator.SuspendUserV2(ctx, "sc2", "skorfmann")
	if err != nil || suspension.Unrendered == nil || !strings.Contains(suspension.Unrendered.Error(), "tenant acme-eu") || !slices.Equal(suspension.Tenants, []string{"acme", "acme-eu"}) {
		t.Fatalf("suspension = %+v, err = %v", suspension, err)
	}
	if got := tombstones(t, server, "sc2-acme-eu"); !slices.Equal(got, []string{"member skorfmann: ssh-ed25519 SEB"}) {
		t.Fatalf("acme-eu: tombstones = %v", got)
	}
}
