package cli

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// kitchenBaseInstall is an install whose registry is deployed, with its push credential on this computer.
func kitchenBaseInstall(t *testing.T) (commandConfig, *[]kitchenbase.LoadOptions, string) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("HOME", home)
	manager := &fakeRegistryManager{refs: []incusx.RegistryRef{{Prefix: "sc2", Tenant: "acme", IncusProject: "sc2-acme-services",
		Record: incusx.RegistryRecord{Project: "services", Machine: "registry", Hostname: "registry.example.com", Volume: "sandcastle-registry-registry"}}}}
	if err := writeRegistryCredential(registryCredentialPath("sc2", "acme"), RegistryCredential{Registry: "registry.example.com", Username: "sandcastle", Password: "install-secret"}); err != nil {
		t.Fatal(err)
	}
	var loads []kitchenbase.LoadOptions
	config := commandConfig{registry: manager, kitchenBaseLoad: func(_ context.Context, o kitchenbase.LoadOptions) (kitchenbase.LoadResult, error) {
		loads = append(loads, o)
		return kitchenbase.LoadResult{Registry: o.Registry.Address, Repository: kitchenbase.Repository, Version: "1", IndexDigest: "sha256:index1",
			ApprovalsSerial: 2, ContractVersion: 1, Platforms: []kitchenbase.LoadedPlatform{{Platform: "linux/amd64", ManifestDigest: "sha256:amd64"}}}, nil
	}}
	return config, &loads, filepath.Join(home, ".config", "sandcastle", "registry", "sc2-acme.kitchen-base.json")
}

var kitchenBaseRelease = []string{"image", "kitchen-base", "load", "--approvals", "a.json", "--allowed-signers", "signers", "--artifacts", "dir"}

// With only --tenant, the load pushes to the install's registry with its credential, records the digests beside
// the credential, and `sc-adm registry status --output json` reads them back. The password is in no output.
func TestKitchenBaseLoadIntoTheInstallsRegistry(t *testing.T) {
	config, loads, recordPath := kitchenBaseInstall(t)
	out, err := executeAdminForTestWithConfig(t, config, append(kitchenBaseRelease, "--tenant", "acme")...)
	if err != nil {
		t.Fatal(err)
	}
	if got := (*loads)[0].Registry; got.Address != "registry.example.com" || got.Username != "sandcastle" || got.Password != "install-secret" || got.PlainHTTP || got.CAFile != "" {
		t.Fatalf("registry = %+v", got)
	}

	var record kitchenbase.LoadRecord
	data, err := os.ReadFile(recordPath)
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(data, &record); err != nil || record.Registry != "registry.example.com" || len(record.Versions) != 1 ||
		record.Versions[0].IndexDigest != "sha256:index1" || record.Versions[0].ApprovalsSerial != 2 || record.Versions[0].Platforms[0].ManifestDigest != "sha256:amd64" {
		t.Fatalf("record = %s, %v", data, err)
	}

	status, err := executeAdminForTestWithConfig(t, config, "registry", "status", "--output", "json")
	if err != nil {
		t.Fatal(err)
	}
	var statuses []registryStatusOutput
	if err := json.Unmarshal([]byte(status), &statuses); err != nil || statuses[0].KitchenBaseFile != recordPath || statuses[0].KitchenBase == nil ||
		statuses[0].KitchenBase.Versions[0].IndexDigest != "sha256:index1" {
		t.Fatalf("status = %s, %v", status, err)
	}
	for _, o := range []string{out, status} {
		if strings.Contains(o, "install-secret") {
			t.Fatalf("the password is in the output:\n%s", o)
		}
	}
}

// Without --registry the install's registry is the default; explicit --username and --password-file win.
func TestKitchenBaseLoadExplicitCredentialWins(t *testing.T) {
	config, loads, _ := kitchenBaseInstall(t)
	pw := filepath.Join(t.TempDir(), "pw")
	os.WriteFile(pw, []byte("other-secret\n"), 0o600)
	if _, err := executeAdminForTestWithConfig(t, config, append(kitchenBaseRelease, "--username", "pusher", "--password-file", pw)...); err != nil {
		t.Fatal(err)
	}
	if got := (*loads)[0].Registry; got.Address != "registry.example.com" || got.Username != "pusher" || got.Password != "other-secret" {
		t.Fatalf("registry = %+v", got)
	}
}

// --registry alone is another registry: nothing of the install is used or recorded. With --tenant, a --registry
// that is not the install's is refused, so the install's password never reaches it.
func TestKitchenBaseLoadIntoAnotherRegistry(t *testing.T) {
	config, loads, recordPath := kitchenBaseInstall(t)
	pw := filepath.Join(t.TempDir(), "pw")
	os.WriteFile(pw, []byte("other-secret\n"), 0o600)
	args := append(kitchenBaseRelease, "--registry", "127.0.0.1:5472", "--username", "pusher", "--password-file", pw)
	if _, err := executeAdminForTestWithConfig(t, config, args...); err != nil {
		t.Fatal(err)
	}
	if got := (*loads)[0].Registry; got.Address != "127.0.0.1:5472" || got.Password != "other-secret" {
		t.Fatalf("registry = %+v", got)
	}
	if _, err := os.Stat(recordPath); !os.IsNotExist(err) {
		t.Fatalf("a load into another registry wrote the install's record: %v", err)
	}

	_, err := executeAdminForTestWithConfig(t, config, append(kitchenBaseRelease, "--tenant", "acme", "--registry", "evil.example")...)
	if err == nil || !strings.Contains(err.Error(), "is not the install's registry") || len(*loads) != 1 {
		t.Fatalf("err = %v, loads = %d", err, len(*loads))
	}
}

// Destroying the registry with its data drops the record of what it held; a destroy that keeps the volume keeps it.
func TestRegistryDestroyWithDataDropsTheKitchenBaseRecord(t *testing.T) {
	config, _, recordPath := kitchenBaseInstall(t)
	if _, err := executeAdminForTestWithConfig(t, config, append(kitchenBaseRelease, "--tenant", "acme")...); err != nil {
		t.Fatal(err)
	}
	if _, err := executeAdminForTestWithConfig(t, config, "registry", "destroy", "--yes"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(recordPath); err != nil {
		t.Fatalf("a destroy that keeps the images dropped the record: %v", err)
	}
	if _, err := executeAdminForTestWithConfig(t, config, "registry", "destroy", "--yes", "--delete-data"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(recordPath); !os.IsNotExist(err) {
		t.Fatalf("the record outlived the images: %v", err)
	}
}
