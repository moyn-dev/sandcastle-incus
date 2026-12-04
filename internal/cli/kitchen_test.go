package cli

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

type fakeKitchenManager struct {
	deploys    []incusx.KitchenDeployRequest
	binaries   []incusx.KitchenBinaries
	published  []string
	tunnels    []string
	destroyed  []string
	components []incusx.ComponentVersion
}

func (f *fakeKitchenManager) DeployKitchen(_ context.Context, req incusx.KitchenDeployRequest) (incusx.KitchenDeployResult, error) {
	f.deploys = append(f.deploys, req)
	binaries, err := req.Binaries("amd64")
	if err != nil {
		return incusx.KitchenDeployResult{}, err
	}
	f.binaries = append(f.binaries, binaries)
	result := incusx.KitchenDeployResult{
		Tenant: req.Tenant, Project: "services", IncusProject: "sc2-" + req.Tenant + "-services", Machine: "kitchen",
		LaunchProject: req.LaunchProject, LaunchIncusProject: "sc2-" + req.Tenant + "-" + req.LaunchProject,
		LaunchPath: "/sc2/" + req.Tenant + "/" + req.LaunchProject, Hostname: req.Hostname,
		Fingerprint: "0123456789abcdef0123", Health: `{"status":"ok"}`,
		TunnelHostnames: f.published,
	}
	if len(f.deploys) == 1 {
		result.Changed = []string{"/usr/local/bin/kitchen"}
	}
	return result, nil
}

func (f *fakeKitchenManager) InstallKitchenTunnel(_ context.Context, project, instance, hostname, runToken string) error {
	f.tunnels = append(f.tunnels, project+"/"+instance+" "+hostname+" "+runToken)
	f.published = append(f.published, hostname)
	return nil
}

func (f *fakeKitchenManager) KitchenStatus(_ context.Context, project, instance string) (incusx.KitchenStatus, error) {
	return incusx.KitchenStatus{
		Tenant: "acme", IncusProject: project, Machine: instance, State: "Running",
		Hostname: "kitchen.example.com", LaunchPath: "/sc2/acme/boxes", BinaryVersion: "v0.30.0",
		Units:              map[string]string{incusx.KitchenWebUnit: "active", incusx.KitchenQueueUnit: "active"},
		Health:             `{"status":"ok"}`,
		CredentialProjects: []string{"sc2-acme-boxes"},
	}, nil
}

func (f *fakeKitchenManager) DestroyKitchen(_ context.Context, prefix, project, instance string) error {
	f.destroyed = append(f.destroyed, project+"/"+instance)
	return nil
}

func (f *fakeKitchenManager) ListBinaryVersions() ([]incusx.ComponentVersion, error) {
	return f.components, nil
}

type fakeKitchenTunnelClient struct {
	requests []authapp.MachineTunnelRequest
}

func (f *fakeKitchenTunnelClient) ProvisionMachineTunnel(_ context.Context, req authapp.MachineTunnelRequest) (authapp.MachineTunnelResult, error) {
	f.requests = append(f.requests, req)
	return authapp.MachineTunnelResult{Hostname: req.Hostname, Token: "run-token", Port: req.Port}, nil
}

func kitchenTestFiles(t *testing.T) (kitchen, sc, secret string) {
	t.Helper()
	dir := t.TempDir()
	kitchen, sc, secret = filepath.Join(dir, "kitchen"), filepath.Join(dir, "sandcastle"), filepath.Join(dir, "secret")
	for path, content := range map[string]string{kitchen: "kitchen-binary", sc: "sc-binary", secret: "  top-s3cret\n"} {
		if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	return kitchen, sc, secret
}

func kitchenDeployArgs(kitchen, sc string, extra ...string) []string {
	return append([]string{
		"kitchen", "deploy",
		"--hostname", "kitchen.example.com", "--tenant", "Acme", "--github-org", "acme-org",
		"--admins", "alice, bob", "--auth-hostname", "sc2.example.com",
		"--kitchen-binary", kitchen, "--sc-binary", sc,
	}, extra...)
}

func TestKitchenDeployPublishesOnceAndKeepsTheSecretOutOfTheOutput(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager, tunnels := &fakeKitchenManager{}, &fakeKitchenTunnelClient{}
	config := commandConfig{kitchen: manager, kitchenTunnels: tunnels}
	args := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	out, err := executeAdminForTestWithConfig(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	req := manager.deploys[0]
	if req.Tenant != "acme" || req.Hostname != "kitchen.example.com" || req.LaunchProject != "boxes" ||
		req.AuthHostname != "sc2.example.com" {
		t.Fatalf("request = %+v", req)
	}
	if req.Settings.GitHubClientSecret != "top-s3cret" || req.Settings.GitHubOrg != "acme-org" ||
		strings.Join(req.Settings.Admins, ",") != "alice,bob" || req.Settings.BoxImage != "kitchen-box-latest" {
		t.Fatalf("settings = %+v", req.Settings)
	}
	if got := manager.binaries[0]; string(got.Kitchen) != "kitchen-binary" || string(got.SC) != "sc-binary" || got.Version != "" {
		t.Fatalf("local binaries not used: %q %q %q", got.Kitchen, got.SC, got.Version)
	}
	if strings.Contains(out, "top-s3cret") {
		t.Fatalf("the client secret is in the output:\n%s", out)
	}
	if len(tunnels.requests) != 1 {
		t.Fatalf("tunnel requests = %+v", tunnels.requests)
	}
	if got := tunnels.requests[0]; got.Tenant != "acme" || got.Project != "services" || got.Machine != "kitchen" ||
		got.Hostname != "kitchen.example.com" || got.Port != 8080 {
		t.Fatalf("tunnel request = %+v", got)
	}
	if len(manager.tunnels) != 1 || manager.tunnels[0] != "sc2-acme-services/kitchen kitchen.example.com run-token" {
		t.Fatalf("connector installs = %v", manager.tunnels)
	}
	for _, want := range []string{"Launch Project: /sc2/acme/boxes", "restricted to sc2-acme-boxes", "Published: https://kitchen.example.com"} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}

	out, err = executeAdminForTestWithConfig(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	if len(tunnels.requests) != 1 || len(manager.tunnels) != 1 {
		t.Fatalf("a second deploy must not provision the tunnel again: %d requests", len(tunnels.requests))
	}
	if !strings.Contains(out, "Nothing changed.") || !strings.Contains(out, "Published: https://kitchen.example.com") {
		t.Fatalf("second run output:\n%s", out)
	}
}

func TestKitchenDeployNoPublishLeavesTheHostnameAlone(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager, tunnels := &fakeKitchenManager{}, &fakeKitchenTunnelClient{}
	out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager, kitchenTunnels: tunnels},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if len(tunnels.requests) != 0 || len(manager.tunnels) != 0 {
		t.Fatal("--no-publish must not provision a Machine Tunnel")
	}
	if !strings.Contains(out, "Not published.") || !strings.Contains(out, "sc tunnel publish services:kitchen --port 8080 --hostname kitchen.example.com") {
		t.Fatalf("output:\n%s", out)
	}
	if got := manager.deploys[0].Settings; got.SimulateGitHubToken != "sim" || got.GitHubClientID != "" {
		t.Fatalf("simulated GitHub needs no client id: %+v", got)
	}
}

func TestKitchenDeployRequiresGitHubCredentialsWithoutTheSimulateToken(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	_, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager, stdin: strings.NewReader("")},
		kitchenDeployArgs(kitchen, sc, "--no-publish")...)
	if err == nil || !strings.Contains(err.Error(), "github-client-id is required") {
		t.Fatalf("err = %v", err)
	}
	if len(manager.deploys) != 0 {
		t.Fatal("nothing may be deployed before the inputs are complete")
	}
}

func TestKitchenDeployTakesTheSecretFromTheEnvironment(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "from-env")
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--no-publish")...); err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[0].Settings.GitHubClientSecret; got != "from-env" {
		t.Fatalf("secret = %q", got)
	}
}

func TestKitchenDeployWithoutALoginSaysHowToPublish(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	admin := testAdminConfig()
	admin.AuthToken = ""
	_, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager, adminConfig: admin},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim")...)
	if err == nil || !strings.Contains(err.Error(), "is deployed") || !strings.Contains(err.Error(), "--no-publish") {
		t.Fatalf("err = %v", err)
	}
	if len(manager.deploys) != 1 {
		t.Fatal("the deploy itself must have run")
	}
}

func TestKitchenBinarySourceRefusesADevelopmentBuildWithoutALocalKitchen(t *testing.T) {
	_, sc, _ := kitchenTestFiles(t)
	source := kitchenBinarySource(context.Background(), commandConfig{}, "", sc)
	if _, err := source("amd64"); err == nil || !strings.Contains(err.Error(), "--kitchen-binary") {
		t.Fatalf("err = %v", err)
	}
}

func kitchenFleet() []incusx.ComponentVersion {
	return append(fleet(),
		incusx.ComponentVersion{Kind: meta.KindKitchen, Project: "sc2-acme-services", Instance: "kitchen", Tenant: "acme", BinaryVersion: "v0.30.0", Architecture: "amd64"},
		incusx.ComponentVersion{Kind: meta.KindKitchen, Project: "tc2-acme-services", Instance: "kitchen", Tenant: "acme"}, // neighbour install
	)
}

func TestUpdateTargetsIncludeThisInstallsKitchen(t *testing.T) {
	targets, err := selectUpdateTargets(filterInstallComponents(kitchenFleet(), "sc2", ""), nil, false)
	if err != nil {
		t.Fatal(err)
	}
	var kitchens []string
	for _, target := range targets {
		if target.Kind == meta.KindKitchen {
			kitchens = append(kitchens, target.Project)
		}
	}
	if len(kitchens) != 1 || kitchens[0] != "sc2-acme-services" {
		t.Fatalf("kitchen targets = %v", kitchens)
	}
	if without, _ := selectUpdateTargets(filterInstallComponents(fleet(), "sc2", ""), nil, false); len(without) != len(targets)-1 {
		t.Fatalf("an install without a Kitchen must keep its targets: %d vs %d", len(without), len(targets))
	}
}

func TestKitchenStatusShowsThisInstallsKitchen(t *testing.T) {
	manager := &fakeKitchenManager{components: kitchenFleet()}
	out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager}, "kitchen", "status", "--prefix", "sc2")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"sc2-acme-services/kitchen", "Hostname: kitchen.example.com", "Credential: restricted to sc2-acme-boxes", "kitchen-web.service active"} {
		if !strings.Contains(out, want) {
			t.Fatalf("status lacks %q:\n%s", want, out)
		}
	}
	if strings.Contains(out, "tc2-acme-services") {
		t.Fatalf("a neighbour install's Kitchen leaked:\n%s", out)
	}

	out, err = executeAdminForTestWithConfig(t, commandConfig{kitchen: &fakeKitchenManager{components: fleet()}}, "kitchen", "status", "--prefix", "sc2")
	if err != nil || !strings.Contains(out, "No Kitchen is deployed") {
		t.Fatalf("out = %q, err = %v", out, err)
	}
}

func TestKitchenDestroyNeedsConfirmation(t *testing.T) {
	manager := &fakeKitchenManager{components: kitchenFleet()}
	config := commandConfig{kitchen: manager, stdin: strings.NewReader("")}
	if _, err := executeAdminForTestWithConfig(t, config, "kitchen", "destroy", "--prefix", "sc2"); err == nil || len(manager.destroyed) != 0 {
		t.Fatalf("destroy without --yes must be refused: err = %v, destroyed = %v", err, manager.destroyed)
	}
	out, err := executeAdminForTestWithConfig(t, config, "kitchen", "destroy", "--prefix", "sc2", "--yes")
	if err != nil {
		t.Fatal(err)
	}
	if len(manager.destroyed) != 1 || manager.destroyed[0] != "sc2-acme-services/kitchen" || !strings.Contains(out, "Boxes were left in place") {
		t.Fatalf("destroyed = %v, out = %q", manager.destroyed, out)
	}
}
