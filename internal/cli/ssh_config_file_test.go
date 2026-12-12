package cli

import (
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func testSSHEntry(install, tenantName, project, machine, ip string) sshConfigEntry {
	return sshConfigEntry{
		sshConfigIdentity: sshConfigIdentity{Install: install, Tenant: tenantName, Project: project, Machine: machine},
		HostName:          ip,
		User:              "thies",
		IdentityFile:      "~/.ssh/sandcastle_ed25519",
		HostKeyAlias:      machine + "." + project + "." + tenantName + ".sc",
	}
}

func storeAll(t *testing.T, entries ...sshConfigEntry) ([]sshConfigEntry, []string) {
	t.Helper()
	var list []sshConfigEntry
	var aliases []string
	for _, entry := range entries {
		var stored sshConfigEntry
		var err error
		list, stored, err = upsertSSHConfigEntry(list, entry)
		if err != nil {
			t.Fatal(err)
		}
		aliases = append(aliases, stored.Alias)
	}
	return list, aliases
}

func TestSSHConfigAliasGrowsOnlyForAnotherInstallOrTenant(t *testing.T) {
	_, aliases := storeAll(t,
		testSSHEntry("miraculix", "thies", "boxes", "web", "10.0.0.2"),
		testSSHEntry("miraculix", "thies", "boxes", "db", "10.0.0.3"),
		testSSHEntry("gutemine", "thies", "boxes", "web", "10.0.0.2"),
		testSSHEntry("gutemine", "thies", "boxes", "web2", "10.0.0.4"),
		testSSHEntry("obelix", "thies", "boxes", "web", "10.0.0.2"),
	)
	want := []string{"web.boxes", "db.boxes", "web.boxes.thies", "web2.boxes", "web.boxes.thies.obelix"}
	if !reflect.DeepEqual(aliases, want) {
		t.Fatalf("aliases = %v, want %v", aliases, want)
	}
}

func TestSSHConfigAliasIsStickyAcrossUpdates(t *testing.T) {
	list, _ := storeAll(t,
		testSSHEntry("miraculix", "thies", "boxes", "web", "10.0.0.2"),
		testSSHEntry("gutemine", "thies", "boxes", "web", "10.0.0.9"),
	)
	// The first Machine is deleted, then the second reconnects with a new IP:
	// it keeps its long alias rather than taking over the freed short one.
	list, _ = removeSSHConfigEntry(list, sshConfigIdentity{"miraculix", "thies", "boxes", "web"})
	list, stored, err := upsertSSHConfigEntry(list, testSSHEntry("gutemine", "thies", "boxes", "web", "10.0.0.10"))
	if err != nil {
		t.Fatal(err)
	}
	if stored.Alias != "web.boxes.thies" || len(list) != 1 || list[0].HostName != "10.0.0.10" {
		t.Fatalf("stored %+v, list %+v", stored, list)
	}
}

func TestSSHConfigRemoveDropsOnlyThatMachine(t *testing.T) {
	list, _ := storeAll(t,
		testSSHEntry("miraculix", "thies", "boxes", "web", "10.0.0.2"),
		testSSHEntry("gutemine", "thies", "boxes", "web", "10.0.0.2"),
	)
	list, removed := removeSSHConfigEntry(list, sshConfigIdentity{"miraculix", "thies", "boxes", "web"})
	if !removed || len(list) != 1 || list[0].Install != "gutemine" || list[0].Alias != "web.boxes.thies" {
		t.Fatalf("removed=%v list=%+v", removed, list)
	}
	if _, removed := removeSSHConfigEntry(list, sshConfigIdentity{"miraculix", "thies", "boxes", "web"}); removed {
		t.Fatal("removing an absent Machine reported a change")
	}
}

func TestSSHConfigFileRoundTrips(t *testing.T) {
	list, _ := storeAll(t,
		testSSHEntry("miraculix", "thies", "boxes", "web", "10.0.0.2"),
		testSSHEntry("gutemine", "thies", "boxes", "web", "10.0.0.7"),
	)
	text := renderSSHConfigEntries(list)
	if got := parseSSHConfigEntries(text); !reflect.DeepEqual(got, list) {
		t.Fatalf("round trip:\n got %+v\nwant %+v\nfile:\n%s", got, list, text)
	}
	for _, line := range []string{"Host web.boxes\n", "    HostName 10.0.0.2\n", "    IdentitiesOnly yes\n", "    HostKeyAlias web.boxes.thies.sc\n", "    CheckHostIP no\n", "Host web.boxes.thies\n"} {
		if !strings.Contains(text, line) {
			t.Errorf("file lacks %q:\n%s", line, text)
		}
	}
}

func TestSSHConfigReconcileDropsGoneAndRefreshesIP(t *testing.T) {
	list, _ := storeAll(t,
		testSSHEntry("miraculix", "thies", "boxes", "web", "10.0.0.2"),
		testSSHEntry("miraculix", "thies", "boxes", "gone", "10.0.0.3"),
		testSSHEntry("miraculix", "thies", "boxes", "stopped", "10.0.0.4"),
		testSSHEntry("gutemine", "thies", "boxes", "elsewhere", "10.0.0.5"),
	)
	live := map[string]sshConfigLiveMachine{
		"boxes:web":     {PrivateIP: "10.0.0.20"},
		"boxes:stopped": {},
	}
	got, changes := reconcileSSHConfigEntries(list, "miraculix", "thies", live)
	byAlias := map[string]string{}
	for _, entry := range got {
		byAlias[entry.Alias] = entry.HostName
	}
	want := map[string]string{"web.boxes": "10.0.0.20", "stopped.boxes": "10.0.0.4", "elsewhere.boxes": "10.0.0.5"}
	if !reflect.DeepEqual(byAlias, want) || len(changes) != 2 {
		t.Fatalf("entries %v changes %v", byAlias, changes)
	}
}

func TestSSHConfigIncludeGoesFirstOnce(t *testing.T) {
	user := "Host *\n    ServerAliveInterval 30\n"
	once, changed := ensureSSHConfigInclude(user, "~/.config/sandcastle/ssh_config", "/home/u/.config/sandcastle/ssh_config")
	if !changed || !strings.HasPrefix(once, "Include ~/.config/sandcastle/ssh_config\n") || !strings.HasSuffix(once, user) {
		t.Fatalf("first include:\n%s", once)
	}
	twice, changed := ensureSSHConfigInclude(once, "~/.config/sandcastle/ssh_config", "/home/u/.config/sandcastle/ssh_config")
	if changed || twice != once {
		t.Fatalf("second include changed the file:\n%s", twice)
	}
	absolute := "include /home/u/.config/sandcastle/ssh_config\n" + user
	if _, changed := ensureSSHConfigInclude(absolute, "~/.config/sandcastle/ssh_config", "/home/u/.config/sandcastle/ssh_config"); changed {
		t.Fatal("an absolute Include of the same file was not recognised")
	}
}

func TestSSHConfigStoreWritesFileAndInclude(t *testing.T) {
	dir := t.TempDir()
	userConfig := filepath.Join(dir, "ssh", "config")
	if err := os.MkdirAll(filepath.Dir(userConfig), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(userConfig, []byte("Host *\n    User me\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	store := sshConfigStore{FilePath: filepath.Join(dir, "sandcastle", "ssh_config"), UserSSHPath: userConfig, IncludePath: "~/x/ssh_config"}
	stored, err := store.Store(testSSHEntry("miraculix", "thies", "boxes", "web", "10.0.0.2"))
	if err != nil || stored.Alias != "web.boxes" {
		t.Fatalf("store: %+v %v", stored, err)
	}
	info, err := os.Stat(store.FilePath)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("ssh_config mode: %v %v", info, err)
	}
	user, _ := os.ReadFile(userConfig)
	if !strings.HasPrefix(string(user), "Include ~/x/ssh_config\n") || !store.Included() {
		t.Fatalf("~/.ssh/config:\n%s", user)
	}
	if err := store.Remove(stored.sshConfigIdentity); err != nil {
		t.Fatal(err)
	}
	if entries, _ := loadSSHConfigEntries(store.FilePath); len(entries) != 0 {
		t.Fatalf("entry survived Remove: %+v", entries)
	}
}

func TestSSHConfigRemoveNeverCreatesTheFile(t *testing.T) {
	dir := t.TempDir()
	store := sshConfigStore{FilePath: filepath.Join(dir, "ssh_config"), UserSSHPath: filepath.Join(dir, "config"), IncludePath: "~/x"}
	if err := store.Remove(sshConfigIdentity{"miraculix", "thies", "boxes", "web"}); err != nil {
		t.Fatal(err)
	}
	if changes, apply, err := store.Reconcile("miraculix", "thies", nil); err != nil || len(changes) != 0 || apply() != nil {
		t.Fatalf("reconcile on a missing file: %v %v", changes, err)
	}
	for _, path := range []string{store.FilePath, store.UserSSHPath} {
		if _, err := os.Stat(path); !os.IsNotExist(err) {
			t.Fatalf("%s was created", path)
		}
	}
}
