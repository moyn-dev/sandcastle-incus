package cli

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

func sshConfigTestHome(t *testing.T, optIn string) (commandConfig, *bytes.Buffer, string) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	if optIn != "" {
		if err := scconfig.SaveSandcastleConfig(scconfig.DefaultConfigPath(), scconfig.SandcastleConfig{SSHConfig: optIn}); err != nil {
			t.Fatal(err)
		}
	}
	var stderr bytes.Buffer
	config := commandConfig{stderr: &stderr}
	config.adminConfig.Remote = "de01"
	config.adminConfig.Tenant = "thies"
	return config, &stderr, home
}

func connectedWeb() dialedV2Machine {
	return dialedV2Machine{
		project:      "boxes",
		machine:      "web",
		loginUser:    "thies",
		privateIP:    "10.131.0.5",
		identityFile: "/k/sandcastle_ed25519.pub",
		hostKeyAlias: "web.boxes.thies.sc",
	}
}

func TestConnectWritesNoSSHConfigWhenOptedOut(t *testing.T) {
	config, stderr, home := sshConfigTestHome(t, "off")
	if alias := storeConnectedSSHConfigEntry(config, connectedWeb()); alias != "" {
		t.Fatalf("ssh-config off returned alias %q", alias)
	}
	for _, path := range []string{sshConfigFilePath(), filepath.Join(home, ".ssh", "config")} {
		if _, err := os.Stat(path); !os.IsNotExist(err) {
			t.Fatalf("ssh-config off: %s was written", path)
		}
	}
	if stderr.Len() != 0 {
		t.Fatalf("ssh-config off printed %q", stderr.String())
	}
}

func TestConnectStoresEntryAndIncludeByDefault(t *testing.T) {
	config, stderr, home := sshConfigTestHome(t, "")
	if alias := storeConnectedSSHConfigEntry(config, connectedWeb()); alias != "web.boxes" {
		t.Fatalf("alias = %q", alias)
	}
	if stderr.Len() != 0 {
		t.Fatalf("the store printed %q", stderr.String())
	}
	if entries, err := loadSSHConfigEntries(sshConfigFilePath()); err != nil || len(entries) != 1 || entries[0].HostName != "10.131.0.5" {
		t.Fatalf("entries %+v %v", entries, err)
	}
	user, err := os.ReadFile(filepath.Join(home, ".ssh", "config"))
	if err != nil || string(user) != "Include ~/.config/sandcastle/ssh_config\n" {
		t.Fatalf("~/.ssh/config = %q %v", user, err)
	}
}

func TestConnectStoresEntryAndIncludeWhenOptedIn(t *testing.T) {
	config, stderr, home := sshConfigTestHome(t, "on")
	if alias := storeConnectedSSHConfigEntry(config, connectedWeb()); alias != "web.boxes" {
		t.Fatalf("alias = %q", alias)
	}
	if stderr.Len() != 0 {
		t.Fatalf("the store printed %q", stderr.String())
	}
	entries, err := loadSSHConfigEntries(sshConfigFilePath())
	if err != nil || len(entries) != 1 {
		t.Fatalf("entries %+v %v", entries, err)
	}
	if e := entries[0]; e.HostName != "10.131.0.5" || e.User != "thies" || e.IdentityFile != "/k/sandcastle_ed25519" || e.HostKeyAlias != "web.boxes.thies.sc" || e.Tenant != "thies" {
		t.Fatalf("entry %+v", e)
	}
	user, err := os.ReadFile(filepath.Join(home, ".ssh", "config"))
	if err != nil || string(user) != "Include ~/.config/sandcastle/ssh_config\n" {
		t.Fatalf("~/.ssh/config = %q %v", user, err)
	}

	bare := connectedWeb()
	bare.machine, bare.bare = "raw", true
	storeConnectedSSHConfigEntry(config, bare)
	if entries, _ := loadSSHConfigEntries(sshConfigFilePath()); len(entries) != 1 {
		t.Fatalf("a bare Machine got an entry: %+v", entries)
	}

	dropDeletedSSHConfigEntries(config, "de01", "thies", []machineActionResult{{Project: "boxes", Machine: "web", Error: "busy"}})
	if entries, _ := loadSSHConfigEntries(sshConfigFilePath()); len(entries) != 1 {
		t.Fatal("a failed delete dropped the entry")
	}
	dropDeletedSSHConfigEntries(config, "de01", "thies", []machineActionResult{{Project: "boxes", Machine: "web"}})
	if entries, _ := loadSSHConfigEntries(sshConfigFilePath()); len(entries) != 0 {
		t.Fatalf("delete left %+v", entries)
	}
}

func TestFixSSHKeyWritesSSHConfigFileEntry(t *testing.T) {
	dir := t.TempDir()
	store := sshConfigStore{FilePath: filepath.Join(dir, "ssh_config"), UserSSHPath: filepath.Join(dir, "config"), IncludePath: "~/x"}
	entry := testSSHEntry("miraculix", "thies", "boxes", "web", "10.0.0.2")

	status, err := syncSSHConfigFileEntry(store, entry, true)
	if err != nil || !strings.HasPrefix(status, "NEEDS FIX") {
		t.Fatalf("check-only status %q %v", status, err)
	}
	if _, err := os.Stat(store.FilePath); !os.IsNotExist(err) {
		t.Fatal("check-only wrote the file")
	}
	if status, err := syncSSHConfigFileEntry(store, entry, false); err != nil || !strings.HasPrefix(status, "updated (Host web.boxes") {
		t.Fatalf("fix status %q %v", status, err)
	}
	if status, err := syncSSHConfigFileEntry(store, entry, true); err != nil || !strings.HasPrefix(status, "current") {
		t.Fatalf("re-check status %q %v", status, err)
	}
	entry.HostName = "10.0.0.9"
	if status, _ := syncSSHConfigFileEntry(store, entry, true); !strings.HasPrefix(status, "NEEDS FIX") {
		t.Fatalf("a moved IP checks as %q", status)
	}
}

func TestSSHConfigKeySetAndUnset(t *testing.T) {
	var cfg scconfig.SandcastleConfig
	for _, step := range []struct {
		value string
		on    bool
	}{{"off", false}, {"on", true}, {"OFF", false}, {"", true}} {
		if err := setConfigValue(&cfg, "ssh-config", step.value); err != nil {
			t.Fatal(err)
		}
		if cfg.SSHConfigEnabled() != step.on {
			t.Fatalf("after set %q: enabled = %v", step.value, !step.on)
		}
	}
	if err := setConfigValue(&cfg, "ssh-config", "yes"); err == nil {
		t.Fatal("ssh-config accepted yes")
	}
}

func runStubbedSSHSession(t *testing.T, config commandConfig, dialed dialedV2Machine) {
	t.Helper()
	bin := t.TempDir()
	if err := os.WriteFile(filepath.Join(bin, "ssh"), []byte("#!/bin/sh\nexit 0\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin)
	t.Setenv("VERBOSE", "")
	dialed.sshArgs = []string{"thies@10.131.0.5"}
	if err := runSSHSession(context.Background(), config, dialed, nil); err != nil {
		t.Fatal(err)
	}
}

func TestConnectPrintsOneLineNamingTheStoredAlias(t *testing.T) {
	config, stderr, _ := sshConfigTestHome(t, "")
	runStubbedSSHSession(t, config, connectedWeb())
	if got, want := stderr.String(), "Connecting to /de01/thies/boxes/web: ssh web.boxes\n"; got != want {
		t.Fatalf("stderr = %q, want %q", got, want)
	}
}

func TestConnectPrintsUserAtIPWhenNoEntryIsStored(t *testing.T) {
	want := "Connecting to /de01/thies/boxes/web: ssh thies@10.131.0.5\n"
	t.Run("ssh-config off", func(t *testing.T) {
		config, stderr, _ := sshConfigTestHome(t, "off")
		runStubbedSSHSession(t, config, connectedWeb())
		if got := stderr.String(); got != want {
			t.Fatalf("stderr = %q, want %q", got, want)
		}
	})
	t.Run("no pinned host key", func(t *testing.T) {
		config, stderr, _ := sshConfigTestHome(t, "")
		dialed := connectedWeb()
		dialed.hostKeyAlias = ""
		runStubbedSSHSession(t, config, dialed)
		if got := stderr.String(); got != want {
			t.Fatalf("stderr = %q, want %q", got, want)
		}
	})
}
