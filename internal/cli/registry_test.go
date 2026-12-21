package cli

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
)

type fakeRegistryManager struct {
	deploys   []incusx.RegistryDeployRequest
	zot       [][]byte
	opened    []string
	refs      []incusx.RegistryRef
	destroyed []string
}

func (f *fakeRegistryManager) DeployRegistry(_ context.Context, req incusx.RegistryDeployRequest) (incusx.RegistryDeployResult, error) {
	f.deploys = append(f.deploys, req)
	zot, err := req.Zot("amd64")
	if err != nil {
		return incusx.RegistryDeployResult{}, err
	}
	f.zot = append(f.zot, zot)
	host := strings.ToLower(req.Hostname)
	f.refs = []incusx.RegistryRef{{Prefix: "sc2", Tenant: req.Tenant, IncusProject: "sc2-" + req.Tenant + "-services",
		Record: incusx.RegistryRecord{Project: "services", Machine: "registry", Hostname: host, Volume: "sandcastle-registry-registry", Pool: "default"}}}
	return incusx.RegistryDeployResult{Tenant: req.Tenant, Project: "services", IncusProject: "sc2-" + req.Tenant + "-services", Machine: "registry",
		Hostname: host, Address: host, Volume: "sandcastle-registry-registry", ZotVersion: req.ZotVersion}, nil
}

func (f *fakeRegistryManager) OpenRegistryPort(_ context.Context, project, instance string) (bool, error) {
	f.opened = append(f.opened, project+"/"+instance)
	return len(f.opened) == 1, nil
}

func (f *fakeRegistryManager) RegistryStatus(_ context.Context, prefix, tenant string) (incusx.RegistryStatus, error) {
	ref := f.refs[0]
	return incusx.RegistryStatus{Prefix: prefix, Tenant: tenant, IncusProject: ref.IncusProject, Machine: ref.Record.Machine, State: "Running",
		Hostname: ref.Record.Hostname, Address: ref.Record.Hostname, Volume: ref.Record.Volume, VolumePresent: true, Version: "zot v2.1.24",
		Unit: "active", Health: "zot answers /v2/", Repositories: []string{"sandcastle/kitchen-base"}}, nil
}

func (f *fakeRegistryManager) DestroyRegistry(_ context.Context, prefix, tenant string, deleteData bool) error {
	f.destroyed = append(f.destroyed, prefix+"/"+tenant+map[bool]string{true: " with data", false: ""}[deleteData])
	return nil
}

func (f *fakeRegistryManager) ListRegistries() ([]incusx.RegistryRef, error) { return f.refs, nil }

func registryTestZot(t *testing.T) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "zot")
	if err := os.WriteFile(path, []byte("zot-binary"), 0o755); err != nil {
		t.Fatal(err)
	}
	return path
}

// The first deploy makes the push credential in the operator's config
// directory, mode 0600, and hands the manager its password; neither the text
// nor the JSON output carries it. A second deploy reuses it.
func TestRegistryDeployKeepsThePushCredentialWithTheOperator(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	manager, hostnames := &fakeRegistryManager{}, sidecarRoutedServices()
	config := commandConfig{registry: manager, kitchenHostnames: hostnames}
	zot := registryTestZot(t)
	args := []string{"registry", "deploy", "--tenant", "acme", "--hostname", "Registry.Example.com", "--zot-binary", zot}

	out, err := executeAdminForTestWithConfig(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(home, ".config", "sandcastle", "registry", "sc2-acme.json")
	info, err := os.Stat(path)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("credential file %s: %v, %v", path, info, err)
	}
	var cred RegistryCredential
	data, _ := os.ReadFile(path)
	if err := json.Unmarshal(data, &cred); err != nil || len(cred.Password) != 64 || cred.Username != incusx.RegistryPushUser || cred.Registry != "registry.example.com" {
		t.Fatalf("credential = %+v, %v", cred, err)
	}
	if got := manager.deploys[0]; got.PushPassword != cred.Password || got.Tenant != "acme" || got.ZotVersion != "local" || string(manager.zot[0]) != "zot-binary" {
		t.Fatalf("request = %+v", got)
	}
	if strings.Contains(out, cred.Password) {
		t.Fatalf("the password is in the output:\n%s", out)
	}
	for _, want := range []string{"Reachable on the tailnet: https://registry.example.com", "push credential " + path, "tailnet hostname registry.example.com", "open port 5000"} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}
	if len(hostnames.claims) != 1 || *hostnames.claims[0].Port != incusx.RegistryPort || hostnames.claims[0].Hostname != "registry.example.com" {
		t.Fatalf("claims = %+v", hostnames.claims)
	}

	out, err = executeAdminForTestWithConfig(t, config, append(args, "--output", "json")...)
	if err != nil {
		t.Fatal(err)
	}
	if manager.deploys[1].PushPassword != cred.Password {
		t.Fatal("a second deploy must reuse the credential")
	}
	if strings.Contains(out, cred.Password) {
		t.Fatalf("the password is in the JSON output:\n%s", out)
	}
	var payload map[string]any
	if err := json.Unmarshal([]byte(out), &payload); err != nil || payload["address"] != "registry.example.com" || payload["credentialFile"] != path {
		t.Fatalf("JSON = %v, %v", payload, err)
	}

	if _, err := executeAdminForTestWithConfig(t, config, append(args, "--rotate-credential")...); err != nil {
		t.Fatal(err)
	}
	if manager.deploys[2].PushPassword == cred.Password {
		t.Fatal("--rotate-credential must make a new password")
	}
}

func TestRegistryDeployRefusesAProjectWithoutSidecarRouting(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	manager := &fakeRegistryManager{}
	hostnames := &fakeKitchenHostnames{routing: authapp.ProjectRoutingResult{Domain: "services.example.com", Routing: authapp.RoutingMachine}}
	_, err := executeAdminForTestWithConfig(t, commandConfig{registry: manager, kitchenHostnames: hostnames},
		"registry", "deploy", "--tenant", "acme", "--hostname", "registry.example.com", "--zot-binary", registryTestZot(t))
	if err == nil || !strings.Contains(err.Error(), "sc project routing services sidecar") {
		t.Fatalf("want the routing refusal, got %v", err)
	}
	if len(hostnames.claims) != 0 {
		t.Fatal("nothing may be claimed")
	}
}

func TestRegistryDeployNoHostnameClaimsNothing(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	manager := &fakeRegistryManager{}
	out, err := executeAdminForTestWithConfig(t, commandConfig{registry: manager},
		"registry", "deploy", "--tenant", "acme", "--hostname", "registry.example.com", "--zot-binary", registryTestZot(t), "--no-hostname")
	if err != nil {
		t.Fatal(err)
	}
	if len(manager.opened) != 0 || !strings.Contains(out, "Not reachable by name.") {
		t.Fatalf("opened %v, output:\n%s", manager.opened, out)
	}
}

func TestRegistryStatusReportsTheAddressAndCredentialFile(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	manager := &fakeRegistryManager{}
	out, err := executeAdminForTestWithConfig(t, commandConfig{registry: manager}, "registry", "status")
	if err != nil || !strings.Contains(out, "No registry is deployed on this install.") {
		t.Fatalf("empty status: %q, %v", out, err)
	}
	if _, err := executeAdminForTestWithConfig(t, commandConfig{registry: manager},
		"registry", "deploy", "--tenant", "acme", "--hostname", "registry.example.com", "--zot-binary", registryTestZot(t), "--no-hostname"); err != nil {
		t.Fatal(err)
	}
	out, err = executeAdminForTestWithConfig(t, commandConfig{registry: manager}, "registry", "status", "--output", "json")
	if err != nil {
		t.Fatal(err)
	}
	var statuses []map[string]any
	if err := json.Unmarshal([]byte(out), &statuses); err != nil || len(statuses) != 1 {
		t.Fatalf("status JSON %q: %v", out, err)
	}
	if got := statuses[0]; got["address"] != "registry.example.com" || got["credential"] != true ||
		got["credentialFile"] != filepath.Join(home, ".config", "sandcastle", "registry", "sc2-acme.json") {
		t.Fatalf("status = %v", got)
	}
}

func TestRegistryDestroyNeedsYesAndKeepsDataByDefault(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	manager := &fakeRegistryManager{refs: []incusx.RegistryRef{{Prefix: "sc2", Tenant: "acme", IncusProject: "sc2-acme-services",
		Record: incusx.RegistryRecord{Project: "services", Machine: "registry", Hostname: "registry.example.com", Volume: "sandcastle-registry-registry"}}}}
	config := commandConfig{registry: manager, stdin: strings.NewReader("")}
	if _, _, err := executeAdminForTestWithConfigAndStderr(t, config, "registry", "destroy"); err == nil {
		t.Fatal("a destroy without --yes must be refused")
	}
	out, err := executeAdminForTestWithConfig(t, config, "registry", "destroy", "--yes")
	if err != nil {
		t.Fatal(err)
	}
	if len(manager.destroyed) != 1 || manager.destroyed[0] != "sc2/acme" || !strings.Contains(out, "keeps its images") {
		t.Fatalf("destroyed %v, output:\n%s", manager.destroyed, out)
	}
	if _, err := executeAdminForTestWithConfig(t, config, "registry", "destroy", "--yes", "--delete-data"); err != nil {
		t.Fatal(err)
	}
	if manager.destroyed[1] != "sc2/acme with data" {
		t.Fatalf("destroyed %v", manager.destroyed)
	}
}
