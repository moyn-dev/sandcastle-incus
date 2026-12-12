package incusx

import (
	"context"
	"os"
	"strconv"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// The live tests drive the key file writer against a real Incus server, which
// is the only place the rename over the volume's SFTP endpoint can be proven.
// They write into ONE app project and nowhere else:
//
//	SANDCASTLE_KEYS_LIVE_REMOTE   Incus remote to connect to
//	SANDCASTLE_KEYS_LIVE_PROJECT  Incus name of a throwaway app project
//	SANDCASTLE_KEYS_LIVE_TENANT   optional: derive the set from this tenant's
//	                              stored facts (read-only; needs the admin
//	                              certificate) instead of a made-up one
//	SANDCASTLE_KEYS_LIVE_PREFIX   the install prefix of that tenant
//	SANDCASTLE_KEYS_LIVE_USER     login user of the made-up set (default dev)
//	SANDCASTLE_KEYS_LIVE_SWAPS    how often to swap two sets (default 40)
//	SANDCASTLE_KEYS_LIVE_GRANTED  optional: a file of public keys the set
//	                              holds as tenant keys besides its facts
//	SANDCASTLE_KEYS_LIVE_REVOKED  a file of public keys to treat as
//	                              tombstoned (TestLiveRevokedKeys)
//	SANDCASTLE_KEYS_LIVE_CHECK    set: TestLiveRevokedKeys only counts
//
// docs/e2e-sc2.md, Phases 13, 13S and 13R, have the runs.
type liveKeyProject struct {
	t        *testing.T
	resource TenantResourceServer
	project  string
	pool     string
	shifted  bool
	// desired is the set the project is left with; swapped differs by one key.
	desired, swapped tenant.AuthorizedKeys
}

func newLiveKeyProject(t *testing.T) liveKeyProject {
	remote, project := os.Getenv("SANDCASTLE_KEYS_LIVE_REMOTE"), os.Getenv("SANDCASTLE_KEYS_LIVE_PROJECT")
	if remote == "" || project == "" {
		t.Skip("set SANDCASTLE_KEYS_LIVE_REMOTE and SANDCASTLE_KEYS_LIVE_PROJECT to run against a real Incus server")
	}
	server, err := NewTenantCreator(remote).resolveV2Server()
	if err != nil {
		t.Fatal(err)
	}
	live := liveKeyProject{t: t, resource: server.UseProject(project), project: project, shifted: server.SupportsIdmappedMounts()}
	profile, _, err := live.resource.GetProfile("default")
	if err != nil {
		t.Fatal(err)
	}
	live.pool = v2ProfileStoragePool(profile)

	facts := tenant.KeyFacts{
		LoginUser:  firstNonEmpty(os.Getenv("SANDCASTLE_KEYS_LIVE_USER"), "dev"),
		TenantKeys: []string{"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAliveTestKeyThatIsNotARealKeyAtAllxxxxxxxxxx live-test"},
	}
	if tenantName := os.Getenv("SANDCASTLE_KEYS_LIVE_TENANT"); tenantName != "" {
		_, infra, _, err := tenantV2Infra(server, os.Getenv("SANDCASTLE_KEYS_LIVE_PREFIX"), tenantName)
		if err != nil {
			t.Fatal(err)
		}
		if facts, err = readKeyFacts(server, os.Getenv("SANDCASTLE_KEYS_LIVE_PREFIX"), infra.Config); err != nil {
			t.Fatal(err)
		}
	}
	facts.TenantKeys = append(facts.TenantKeys, liveKeyLines(t, "SANDCASTLE_KEYS_LIVE_GRANTED")...)
	live.desired = tenant.DeriveAuthorizedKeys(facts)
	facts.KitchenKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAliveTestSwapKeyThatIsNotARealKeyxxxxxxxxx kitchen@live-test"
	live.swapped = tenant.DeriveAuthorizedKeys(facts)
	return live
}

// liveKeyLines reads the public keys of the file an environment variable
// names, none when it is unset.
func liveKeyLines(t *testing.T, env string) []string {
	path := os.Getenv(env)
	if path == "" {
		return nil
	}
	content, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var lines []string
	for _, line := range strings.Split(string(content), "\n") {
		if line = strings.TrimSpace(line); line != "" {
			lines = append(lines, line)
		}
	}
	return lines
}

func (l liveKeyProject) publish(keys tenant.AuthorizedKeys, checkOnly bool) tenant.ProjectKeyStatus {
	return publishProjectKeys(l.resource, l.project, l.pool, l.shifted, keys, checkOnly)
}

func (l liveKeyProject) expect(step string, got tenant.ProjectKeyStatus, state tenant.ProjectKeyState, write tenant.KeyFileWrite) {
	l.t.Helper()
	l.t.Logf("%s: state %s, write %q, published %s %s", step, got.State, got.Write, got.Published, got.Detail)
	if got.State != state || got.Write != write {
		l.t.Fatalf("%s: state %s write %q, want %s %q (%s)", step, got.State, got.Write, state, write, got.Detail)
	}
}

// TestLiveKeyFilePublication walks one project through the states a check
// reports, corrupting the file once with an in-place write.
func TestLiveKeyFilePublication(t *testing.T) {
	live := newLiveKeyProject(t)
	first := live.publish(live.swapped, false)
	live.expect("publish the swap set", first, tenant.ProjectKeysCurrent, first.Write)
	live.expect("publish the desired set", live.publish(live.desired, false), tenant.ProjectKeysCurrent, tenant.KeyFileWrittenAtomic)
	live.expect("publish it again", live.publish(live.desired, false), tenant.ProjectKeysCurrent, tenant.KeyFileUnwritten)
	stale := live.publish(live.swapped, true)
	live.expect("check against other facts", stale, tenant.ProjectKeysStale, tenant.KeyFileUnwritten)
	if stale.Published != live.desired.ID() {
		t.Fatalf("published = %s, want %s", stale.Published, live.desired.ID())
	}

	file := live.desired.File()
	if err := live.resource.CreateStorageVolumeFile(live.pool, "custom", tenant.V2SCKeysVolumeName, "/"+file.Name, incus.InstanceFileArgs{
		Content: strings.NewReader(string(file.Content[:len(file.Content)/2])), Type: "file", Mode: 0o666, WriteMode: "overwrite",
	}); err != nil {
		t.Fatal(err)
	}
	live.expect("check a file cut in half", live.publish(live.desired, true), tenant.ProjectKeysTorn, tenant.KeyFileUnwritten)
	live.expect("repair it", live.publish(live.desired, false), tenant.ProjectKeysCurrent, tenant.KeyFileWrittenAtomic)

	// What the tenant's certificate could plant: a key file for another unix
	// user, a directory with content, and a dead publisher's temporary file.
	temp := "." + file.Name + ".0a0a0a0a0a0a.tmp"
	for _, planted := range []struct {
		path string
		args incus.InstanceFileArgs
	}{
		{"/root", incus.InstanceFileArgs{Content: strings.NewReader("ssh-ed25519 INTRUDER x\n"), Type: "file", Mode: 0o644}},
		{"/planted", incus.InstanceFileArgs{Type: "directory", Mode: 0o755}},
		{"/planted/inner", incus.InstanceFileArgs{Content: strings.NewReader("x"), Type: "file", Mode: 0o644}},
		{"/" + temp, incus.InstanceFileArgs{Content: strings.NewReader("half"), Type: "file", Mode: 0o600}},
	} {
		if err := live.resource.CreateStorageVolumeFile(live.pool, "custom", tenant.V2SCKeysVolumeName, planted.path, planted.args); err != nil {
			t.Fatalf("plant %s: %v", planted.path, err)
		}
	}
	extra := live.publish(live.desired, true)
	live.expect("check a volume with planted entries", extra, tenant.ProjectKeysExtraEntries, tenant.KeyFileUnwritten)
	for _, name := range []string{"root", "planted", temp} {
		if !strings.Contains(extra.Detail, name) {
			t.Fatalf("the check does not name %s: %s", name, extra.Detail)
		}
	}
	live.expect("check it again: a check deletes nothing", live.publish(live.desired, true), tenant.ProjectKeysExtraEntries, tenant.KeyFileUnwritten)
	live.expect("publish deletes them and does not rewrite the file", live.publish(live.desired, false), tenant.ProjectKeysCurrent, tenant.KeyFileUnwritten)
	if rest, err := keyVolumeExtraEntries(live.resource, live.pool, file.Name); err != nil || len(rest) != 0 {
		t.Fatalf("entries left on the volume: %v (%v)", rest, err)
	}
	_, info, err := live.resource.GetStorageVolumeFile(live.pool, "custom", tenant.V2SCKeysVolumeName, "/"+file.Name)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode != tenant.KeyFileMode || info.UID != 0 || info.GID != 0 {
		t.Fatalf("repaired file is %d:%d mode %04o, want 0:0 mode 0644", info.UID, info.GID, info.Mode)
	}
}

// TestLiveKeyFileSwaps replaces the file over and over and never writes in
// place, so a reader in a Machine of the project can count short or mixed
// reads while it runs: there must be none.
func TestLiveKeyFileSwaps(t *testing.T) {
	live := newLiveKeyProject(t)
	first := live.publish(live.desired, false)
	live.expect("start on the desired set", first, tenant.ProjectKeysCurrent, first.Write)
	swaps := 40
	if value := os.Getenv("SANDCASTLE_KEYS_LIVE_SWAPS"); value != "" {
		var err error
		if swaps, err = strconv.Atoi(value); err != nil {
			t.Fatal(err)
		}
	}
	for i := range swaps {
		keys := live.swapped
		if i%2 == 1 {
			keys = live.desired
		}
		if status := live.publish(keys, false); status.State != tenant.ProjectKeysCurrent || status.Write != tenant.KeyFileWrittenAtomic {
			t.Fatalf("swap %d: %+v", i, status)
		}
	}
	last := live.publish(live.desired, false)
	live.expect("end on the desired set after "+strconv.Itoa(swaps)+" swaps", last, tenant.ProjectKeysCurrent, last.Write)
}

// TestLiveMachineKeys runs the fleet step's per-project half against the
// Machines of the one throwaway project: a check that changes nothing, the
// apply, and a second apply that finds nothing to do. Every running Machine
// must end effective, so publish to the project first
// (TestLiveKeyFilePublication). `sc-adm tenant keys-migrate` in write mode
// covers a whole tenant, which no live run on a shared install may do.
func TestLiveMachineKeys(t *testing.T) {
	live := newLiveKeyProject(t)
	user := live.desired.LoginUser()
	run := func(step string, checkOnly bool) []tenant.MachineKeyStatus {
		statuses, _, err := migrateProjectMachineKeys(context.Background(), live.resource, "live", live.project, machineKeyPass{loginUser: user, readSSHD: true, installSSHD: !checkOnly})
		if err != nil {
			t.Fatal(err)
		}
		for _, status := range statuses {
			t.Logf("%s: %s (%s) %s, was %q %s", step, status.Machine, status.Type, status.State, status.Before, status.Detail)
		}
		return statuses
	}
	before := run("check", true)
	for i, status := range run("check again", true) {
		if status != before[i] {
			t.Fatalf("a check changed %s: %+v, then %+v", status.Machine, before[i], status)
		}
	}
	for _, status := range run("apply", false) {
		if !status.State.Settled() {
			t.Fatalf("%s is %s after the apply (%s)", status.Machine, status.State, status.Detail)
		}
	}
	for _, status := range run("apply again", false) {
		if !status.State.Settled() || status.Before != "" {
			t.Fatalf("a second apply was not a no-op for %s: %+v", status.Machine, status)
		}
	}
}

// TestLiveRevokedKeys runs a revoke's strip against the Machines of the one
// throwaway project. The keys in SANDCASTLE_KEYS_LIVE_REVOKED play the
// tenant's tombstones, without a tombstone being stored on any tenant, and
// the strip list is built from them and the set exactly as for a real revoke.
// A revoked key that the set holds (SANDCASTLE_KEYS_LIVE_GRANTED) must stay.
// After the strip no running Machine may hold a revoked key, and a second
// strip must find nothing.
func TestLiveRevokedKeys(t *testing.T) {
	live := newLiveKeyProject(t)
	revoked := liveKeyLines(t, "SANDCASTLE_KEYS_LIVE_REVOKED")
	if len(revoked) == 0 {
		t.Skip("set SANDCASTLE_KEYS_LIVE_REVOKED to a file of public keys")
	}
	removed, _ := tenant.RemovedKeys(nil).Record(removedKeysNow(), tenant.RemovedKeyOriginMember("live-test"), revoked...)
	strip, err := tenant.NewKeyStrip(live.desired.LoginUser(), live.desired.StripList(removed))
	if err != nil {
		t.Fatal(err)
	}
	t.Logf("%d tombstone(s), %d on the strip list after the set of %d key(s) was taken off", len(removed), strip.Revoked(), len(live.desired.Lines()))
	run := func(step string, remove bool) []tenant.MachineKeyStatus {
		pass := machineKeyPass{loginUser: live.desired.LoginUser(), strip: func() (tenant.KeyStrip, error) { return strip, nil }, remove: remove, countUnmanaged: true}
		statuses, _, err := migrateProjectMachineKeys(context.Background(), live.resource, "live", live.project, pass)
		if err != nil {
			t.Fatal(err)
		}
		for _, status := range statuses {
			t.Logf("%s: %s", step, status.Text())
		}
		return statuses
	}
	counted := run("count", false)
	for i, status := range run("count again", false) {
		if status.Text() != counted[i].Text() {
			t.Fatalf("a count changed %s:\n%s\nthen\n%s", status.Machine, counted[i].Text(), status.Text())
		}
	}
	if os.Getenv("SANDCASTLE_KEYS_LIVE_CHECK") != "" {
		return
	}
	for _, status := range run("strip", true) {
		if !status.RevokedKeysSettled() {
			t.Fatalf("%s still holds a revoked key: %s", status.Machine, status.Text())
		}
	}
	for _, status := range run("strip again", true) {
		if !status.RevokedKeysSettled() || (status.RevokedKeys != nil && status.RevokedKeys.Removed != 0) {
			t.Fatalf("a second strip was not a no-op for %s: %s", status.Machine, status.Text())
		}
	}
}
