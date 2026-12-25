package cli

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type fakeKitchenManager struct {
	deploys   []incusx.KitchenDeployRequest
	binaries  []incusx.KitchenBinaries
	published []string
	tunnels   []string
	opened    []string
	destroyed []string
	stripped  []string
	stripErr  error
	kitchens  []incusx.KitchenRef
	simulated bool
	// noGitHubApp makes a deploy report a Kitchen that has no GitHub App of its own.
	noGitHubApp bool
	// repositorySecrets is the Kitchen's listing of secret leftovers in the deploy.
	repositorySecrets []string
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
	if req.Settings.GitHubClientID == "" && req.Settings.SimulateGitHubToken == "" {
		result.GitHubAppSetupURL = "https://" + req.Hostname + "/setup/github-app?token=one-time"
	}
	result.GitHubAppMissing = f.noGitHubApp
	result.RepositorySecrets = f.repositorySecrets
	if req.Settings.OnePasswordVault != "" {
		result.OnePasswordVault, result.OnePasswordVaultChecked = req.Settings.OnePasswordVault, true
	}
	return result, nil
}

func (f *fakeKitchenManager) InstallKitchenTunnel(_ context.Context, project, instance, hostname, runToken string) error {
	f.tunnels = append(f.tunnels, project+"/"+instance+" "+hostname+" "+runToken)
	f.published = append(f.published, hostname)
	return nil
}

func (f *fakeKitchenManager) OpenKitchenPort(_ context.Context, project, instance string, port int) (bool, error) {
	want := fmt.Sprintf("%s/%s %d", project, instance, port)
	if slices.Contains(f.opened, want) {
		return false, nil
	}
	f.opened = append(f.opened, want)
	return true, nil
}

// fakeKitchenHostnames is the Auth App as a deploy claims the Kitchen's
// tailnet hostname at it.
type fakeKitchenHostnames struct {
	stubAuthHostnames
	routing authapp.ProjectRoutingResult
	claims  []authapp.MachineHostnameRequest
	held    map[string]bool
}

func (f *fakeKitchenHostnames) GetProjectRouting(_ context.Context, project string) (authapp.ProjectRoutingResult, error) {
	routing := f.routing
	routing.Project = project
	return routing, nil
}

func (f *fakeKitchenHostnames) AddMachineHostname(_ context.Context, req authapp.MachineHostnameRequest, project, machine string) (authapp.MachineHostnamesResult, error) {
	f.claims = append(f.claims, req)
	key := project + ":" + machine + " " + req.Hostname
	held := f.held[key]
	if f.held == nil {
		f.held = map[string]bool{}
	}
	f.held[key] = true
	return authapp.MachineHostnamesResult{Tenant: req.Tenant, Project: project, Machine: machine, Hostname: req.Hostname, AlreadyHeld: held}, nil
}

func sidecarRoutedServices() *fakeKitchenHostnames {
	return &fakeKitchenHostnames{routing: authapp.ProjectRoutingResult{Domain: "services.example.com", Routing: authapp.RoutingSidecarOnly}}
}

func (f *fakeKitchenManager) KitchenStatus(_ context.Context, prefix, tenant string) (incusx.KitchenStatus, error) {
	return incusx.KitchenStatus{
		Tenant: tenant, IncusProject: prefix + "-" + tenant + "-services", Machine: "kitchen", State: "Running",
		Hostname: "kitchen.example.com", LaunchPath: "/sc2/acme/boxes", BinaryVersion: "v0.30.0",
		SimulateGitHub:     f.simulated,
		Units:              map[string]string{incusx.KitchenWebUnit: "active", incusx.KitchenQueueUnit: "active", incusx.KitchenBakeUnit: "active"},
		Health:             `{"status":"ok"}`,
		CredentialProjects: []string{"sc2-acme-boxes"},
	}, nil
}

func (f *fakeKitchenManager) DestroyKitchen(_ context.Context, prefix, tenant string) error {
	f.destroyed = append(f.destroyed, prefix+"/"+tenant)
	return nil
}

func (f *fakeKitchenManager) StripRevokedKeys(_ context.Context, prefix, tenantName string) ([]tenant.MachineKeyStatus, error) {
	f.stripped = append(f.stripped, prefix+"/"+tenantName)
	return []tenant.MachineKeyStatus{
		{IncusProject: prefix + "-" + tenantName + "-zp", Machine: "web", Type: "container", State: tenant.MachineKeysEffective,
			RevokedKeys: &tenant.RevokedKeysReport{Removed: 1, Lines: []string{"- removed SHA256:abc (kitchen@kitchen) from ~/.ssh/authorized_keys"}}},
		{IncusProject: prefix + "-" + tenantName + "-zp", Machine: "off", Type: "container", State: tenant.MachineKeysStopped, Detail: "stopped"},
	}, f.stripErr
}

func (f *fakeKitchenManager) ListKitchens() ([]incusx.KitchenRef, error) {
	return f.kitchens, nil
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
	args := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--publish")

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
		strings.Join(req.Settings.Admins, ",") != "alice,bob" || req.Settings.BoxImage != "kitchen-box-latest" ||
		req.Settings.ArchiveDays != 0 {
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
	for _, want := range []string{"Launch Project: /sc2/acme/boxes", "restricted to sc2-acme-boxes", "Published on the public internet: https://kitchen.example.com"} {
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
	if !strings.Contains(out, "Nothing changed.") || !strings.Contains(out, "Published on the public internet: https://kitchen.example.com") {
		t.Fatalf("second run output:\n%s", out)
	}
}

func TestKitchenDeployNoPublishLeavesTheHostnameAlone(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager, tunnels := &fakeKitchenManager{}, &fakeKitchenTunnelClient{}
	out, _, err := executeAdminForTestWithConfigAndStderr(t, commandConfig{kitchen: manager, kitchenTunnels: tunnels},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if len(tunnels.requests) != 0 || len(manager.tunnels) != 0 {
		t.Fatal("--no-publish must not provision a Machine Tunnel")
	}
	if !strings.Contains(out, "Not reachable by name.") {
		t.Fatalf("output:\n%s", out)
	}
	if got := manager.deploys[0].Settings; got.SimulateGitHubToken != "sim" || got.GitHubClientID != "" {
		t.Fatalf("simulated GitHub needs no client id: %+v", got)
	}
}

func TestKitchenDeployFetchDeny(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager}
	args := kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish")
	if _, _, err := executeAdminForTestWithConfigAndStderr(t, config,
		append(args, "--fetch-deny", "203.0.113.9,2001:DB8::1", "--fetch-deny", "192.0.2.1")...); err != nil {
		t.Fatal(err)
	}
	if got, want := strings.Join(manager.deploys[0].Settings.FetchDeny, ","), "192.0.2.1,2001:db8::1,203.0.113.9"; got != want {
		t.Fatalf("FetchDeny = %s, want %s", got, want)
	}
	_, _, err := executeAdminForTestWithConfigAndStderr(t, config, append(args, "--fetch-deny", "203.0.113.0/24")...)
	if err == nil || !strings.Contains(err.Error(), "--fetch-deny") || len(manager.deploys) != 1 {
		t.Fatalf("a range must be refused before the deploy: %v", err)
	}
}

// Issue #277: the Kitchen sets up its own GitHub App, so a deploy needs no
// client id. It asks nothing about one and prints the Kitchen's setup link.
func TestKitchenDeployWithoutAClientIDPrintsTheSetupLink(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager, stdin: strings.NewReader("")},
		kitchenDeployArgs(kitchen, sc, "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[0].Settings; got.GitHubClientID != "" || got.GitHubClientSecret != "" {
		t.Fatalf("no client was given: %+v", got)
	}
	if strings.Contains(out, "client id:") || strings.Contains(out, "client secret:") {
		t.Fatalf("the deploy must not ask for a client id:\n%s", out)
	}
	if !strings.Contains(out, "https://kitchen.example.com/setup/github-app?token=one-time") {
		t.Fatalf("output lacks the setup link:\n%s", out)
	}
}

func TestKitchenDeployWithAClientIDPrintsNoSetupLink(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[0].Settings; got.GitHubClientID != "Iv1.abc" || got.GitHubClientSecret != "top-s3cret" {
		t.Fatalf("the override did not reach the deploy: %+v", got)
	}
	if strings.Contains(out, "/setup/github-app") {
		t.Fatalf("an App registered by hand needs no setup link:\n%s", out)
	}
}

func TestKitchenDeployWarnsThatAKitchenWithoutItsAppLaunchesNoBox(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{noGitHubApp: true}
	out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"WARNING: this Kitchen has no GitHub App of its own, so it launches no Box.",
		"A Kitchen admin signs in and sets the App up at https://kitchen.example.com/setup/github-app",
	} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}
	if strings.Contains(out, "?token=") {
		t.Fatalf("the warning is no setup link:\n%s", out)
	}
}

// Issue #338: the Kitchen's listing of repository secrets from before GitHub's
// repository id is on the deploy's output as the Kitchen printed it, under a
// line that says nothing was placed. A deploy with no such secret says nothing
// about them.
func TestKitchenDeployPrintsTheSecretLeftovers(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, _ := kitchenTestFiles(t)
	listing := []string{
		"acme/old: candidate",
		"  GitHub now: repository 41, acme/old, created 2020-01-01T00:00:00Z.",
		"  If you know it is the repository the values were set for: kitchen secrets:place-leftovers acme/old --id 41 --yes",
	}
	deploy := func(manager *fakeKitchenManager) string {
		t.Helper()
		out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager}, kitchenDeployArgs(kitchen, sc, "--no-publish")...)
		if err != nil {
			t.Fatal(err)
		}
		return out
	}

	out := deploy(&fakeKitchenManager{repositorySecrets: listing})
	for _, want := range []string{
		"Repository secrets from before the Kitchen stored GitHub's repository id are with no repository.\n",
		"Nothing was placed.\n",
		"\n  acme/old: candidate\n    GitHub now: repository 41, acme/old, created 2020-01-01T00:00:00Z.\n    If you know it is the repository the values were set for: kitchen secrets:place-leftovers acme/old --id 41 --yes",
	} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}
	if out := deploy(&fakeKitchenManager{}); strings.Contains(out, "Repository secrets") {
		t.Fatalf("a deploy with no secret left over says nothing about them:\n%s", out)
	}
}

func TestKitchenDeployRefusesHalfAGitHubClient(t *testing.T) {
	kitchen, sc, secret := kitchenTestFiles(t)
	for name, test := range map[string]struct {
		env  string
		args []string
	}{
		"client id without a secret":         {"", []string{"--github-client-id", "Iv1.abc"}},
		"secret file without a client id":    {"", []string{"--github-client-secret-file", secret}},
		"secret from the environment, alone": {"from-env-s3cret", nil},
	} {
		t.Run(name, func(t *testing.T) {
			t.Setenv(kitchenGitHubClientSecretEnv, test.env)
			manager := &fakeKitchenManager{}
			_, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager, stdin: strings.NewReader("")},
				kitchenDeployArgs(kitchen, sc, append(test.args, "--no-publish")...)...)
			if err == nil || !strings.Contains(err.Error(), "go together") {
				t.Fatalf("err = %v", err)
			}
			if len(manager.deploys) != 0 {
				t.Fatal("nothing may be deployed before the inputs are complete")
			}
		})
	}
}

func TestKitchenDeployTakesTheSecretFromTheEnvironmentAndDoesNotPrintIt(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "from-env-s3cret")
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	out, stderr, err := executeAdminForTestWithConfigAndStderr(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[0].Settings.GitHubClientSecret; got != "from-env-s3cret" {
		t.Fatalf("secret = %q", got)
	}
	if strings.Contains(out+stderr, "from-env-s3cret") {
		t.Fatalf("the client secret is in the output:\n%s\n%s", out, stderr)
	}
}

func TestKitchenDeployPrefersTheSecretFlagOverTheEnvironment(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "from-env")
	kitchen, sc, secretFile := kitchenTestFiles(t)
	for flag, want := range map[string][]string{
		"from-flag":  {"--github-client-secret", "from-flag"},
		"top-s3cret": {"--github-client-secret-file", secretFile},
	} {
		manager := &fakeKitchenManager{}
		args := append(kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--no-publish"), want...)
		if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager}, args...); err != nil {
			t.Fatal(err)
		}
		if got := manager.deploys[0].Settings.GitHubClientSecret; got != flag {
			t.Fatalf("with %v the secret is %q, want %q: what the operator typed wins over the environment", want, got, flag)
		}
	}
}

func TestKitchenDeployWarnsLoudlyAboutSimulatedGitHub(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secretFile := kitchenTestFiles(t)
	const warning = "WARNING: simulated GitHub mode ENABLED for the Kitchen at kitchen.example.com."
	_, stderr, err := executeAdminForTestWithConfigAndStderr(t, commandConfig{kitchen: &fakeKitchenManager{}},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim-t0ken", "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(stderr, warning) || !strings.Contains(stderr, "DO NOT run this in production") {
		t.Fatalf("stderr lacks the warning:\n%s", stderr)
	}
	if strings.Contains(stderr, "sim-t0ken") {
		t.Fatalf("the simulate token is in the warning:\n%s", stderr)
	}

	_, stderr, err = executeAdminForTestWithConfigAndStderr(t, commandConfig{kitchen: &fakeKitchenManager{}},
		kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secretFile, "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(stderr, "simulated") {
		t.Fatalf("a deploy with a real GitHub App must not warn:\n%s", stderr)
	}
}

func TestKitchenDeployWithoutALoginSaysHowToPublish(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	admin := testAdminConfig()
	admin.AuthToken = ""
	_, _, err := executeAdminForTestWithConfigAndStderr(t, commandConfig{kitchen: manager, adminConfig: admin},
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

func kitchenRefs() []incusx.KitchenRef {
	record := incusx.KitchenRecord{Project: "services", Machine: "kitchen"}
	return []incusx.KitchenRef{
		{Prefix: "sc2", Tenant: "acme", IncusProject: "sc2-acme-services", Record: record},
		{Prefix: "tc2", Tenant: "acme", IncusProject: "tc2-acme-services", Record: record}, // neighbour install
	}
}

func TestKitchenStatusShowsThisInstallsKitchen(t *testing.T) {
	manager := &fakeKitchenManager{kitchens: kitchenRefs()}
	out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager}, "kitchen", "status", "--prefix", "sc2")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"sc2-acme-services/kitchen", "Hostname: kitchen.example.com", "Credential: restricted to sc2-acme-boxes", "kitchen-web.service active"} {
		if !strings.Contains(out, want) {
			t.Fatalf("status lacks %q:\n%s", want, out)
		}
	}
	if strings.Contains(out, "tc2-acme-services") || strings.Contains(out, "SIMULATED") {
		t.Fatalf("a neighbour install's Kitchen leaked, or a real GitHub App is shown as simulated:\n%s", out)
	}

	manager.simulated = true
	out, err = executeAdminForTestWithConfig(t, commandConfig{kitchen: manager}, "kitchen", "status", "--prefix", "sc2")
	if err != nil || !strings.Contains(out, "GitHub: SIMULATED") || !strings.Contains(out, "DO NOT run this in production") {
		t.Fatalf("status must show simulate mode: out = %q, err = %v", out, err)
	}

	out, err = executeAdminForTestWithConfig(t, commandConfig{kitchen: &fakeKitchenManager{}}, "kitchen", "status", "--prefix", "sc2")
	if err != nil || !strings.Contains(out, "No Kitchen is deployed") {
		t.Fatalf("out = %q, err = %v", out, err)
	}
}

func TestKitchenDestroyNeedsConfirmation(t *testing.T) {
	manager := &fakeKitchenManager{kitchens: kitchenRefs()}
	config := commandConfig{kitchen: manager, stdin: strings.NewReader("")}
	if _, err := executeAdminForTestWithConfig(t, config, "kitchen", "destroy", "--prefix", "sc2"); err == nil || len(manager.destroyed) != 0 {
		t.Fatalf("destroy without --yes must be refused: err = %v, destroyed = %v", err, manager.destroyed)
	}
	_, err := executeAdminForTestWithConfig(t, config, "kitchen", "destroy", "--yes")
	if err == nil || !strings.Contains(err.Error(), "sc2-acme-services/kitchen, tc2-acme-services/kitchen") || len(manager.destroyed) != 0 {
		t.Fatalf("with two Kitchens on the remote the command must ask which: err = %v, destroyed = %v", err, manager.destroyed)
	}
	out, err := executeAdminForTestWithConfig(t, config, "kitchen", "destroy", "--prefix", "sc2", "--yes")
	if err != nil {
		t.Fatal(err)
	}
	if len(manager.destroyed) != 1 || manager.destroyed[0] != "sc2/acme" || !strings.Contains(out, "Kitchen sc2-acme-services/kitchen destroyed") || !strings.Contains(out, "Boxes were left in place") {
		t.Fatalf("destroyed = %v, out = %q", manager.destroyed, out)
	}
	// The Kitchen's key then leaves the Machines of that install's tenant,
	// and each Machine is reported, the stopped one included.
	if len(manager.stripped) != 1 || manager.stripped[0] != "sc2/acme" {
		t.Fatalf("stripped = %v", manager.stripped)
	}
	for _, want := range []string{
		"Revoked keys on the Machines of tenant acme:\n",
		"sc2-acme-zp/web (container): effective; revoked keys: 1 removed, none present\n    - removed SHA256:abc (kitchen@kitchen) from ~/.ssh/authorized_keys\n",
		"sc2-acme-zp/off (container): stopped: stopped\n",
	} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}
}

// By the time the strip runs the Kitchen is gone and its key is no longer
// published. A Machine the strip could not clean fails the command and names
// the catch-up, not a second destroy.
func TestKitchenDestroyNamesTheCatchUpWhenAMachineKeepsTheKey(t *testing.T) {
	manager := &fakeKitchenManager{kitchens: kitchenRefs()[:1], stripErr: errors.New("1 Machine(s) still hold a revoked key in ~/.ssh or could not be asked")}
	out, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager, stdin: strings.NewReader("")}, "kitchen", "destroy", "--yes")
	if err == nil || !strings.Contains(err.Error(), "1 Machine(s) still hold a revoked key") || !strings.Contains(err.Error(), "sc-adm tenant keys-migrate acme") {
		t.Fatalf("err = %v", err)
	}
	if len(manager.destroyed) != 1 || !strings.Contains(out, "sc2-acme-zp/web (container)") {
		t.Fatalf("destroyed = %v, out = %q", manager.destroyed, out)
	}
}

func TestKitchenDeployTakesCleanupsModeAndWaits(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	if _, err := executeAdminForTestWithConfig(t, config, base...); err != nil {
		t.Fatal(err)
	}
	fresh := manager.deploys[0].Settings
	if fresh.Cleanup != "off" || fresh.CleanupIdleDays != 3 || fresh.CleanupStoppedDays != 30 ||
		fresh.CleanupClosedDays != 7 || fresh.CleanupEveryHours != 24 {
		t.Fatalf("a deploy that says nothing of Cleanup got %+v, want off and 3, 30, 7 days, 24 hours", fresh)
	}

	if _, err := executeAdminForTestWithConfig(t, config, append(base,
		"--cleanup", "Report", "--cleanup-idle-days", "0.00002", "--cleanup-stopped-days", "1.5",
		"--cleanup-closed-days", "1", "--cleanup-every-hours", "0.5")...); err != nil {
		t.Fatal(err)
	}
	set := manager.deploys[1].Settings
	if set.Cleanup != "report" || set.CleanupIdleDays != 0.00002 || set.CleanupStoppedDays != 1.5 ||
		set.CleanupClosedDays != 1 || set.CleanupEveryHours != 0.5 {
		t.Fatalf("Settings = %+v, want what the flags gave", set)
	}

	for _, refused := range [][]string{
		{"--cleanup", "on"},
		{"--cleanup-idle-days", "0"},
		{"--cleanup-stopped-days", "-1"},
		{"--cleanup-closed-days", "NaN"},
		{"--cleanup-every-hours", "+Inf"},
		{"--cleanup-stopped-days", "3000000"},
		{"--cleanup-every-hours", "876001"},
	} {
		_, err := executeAdminForTestWithConfig(t, config, append(base, refused...)...)
		if err == nil || !strings.Contains(err.Error(), refused[0]+" must be") {
			t.Fatalf("%v: err = %v, want it refused", refused, err)
		}
	}
	if len(manager.deploys) != 2 {
		t.Fatalf("a refused Cleanup setting deployed: %d deploys", len(manager.deploys))
	}
}

func TestKitchenDeployTakesTheBoxToken(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	for _, given := range []struct{ flag, want string }{{"", ""}, {" Launcher ", "launcher"}, {"APP", "app"}} {
		args := base
		if given.flag != "" {
			args = append(slices.Clone(base), "--box-token", given.flag)
		}
		if _, err := executeAdminForTestWithConfig(t, config, args...); err != nil {
			t.Fatal(err)
		}
		if got := manager.deploys[len(manager.deploys)-1].Settings.BoxToken; got != given.want {
			t.Fatalf("--box-token %q gave %q, want %q", given.flag, got, given.want)
		}
	}

	_, err := executeAdminForTestWithConfig(t, config, append(slices.Clone(base), "--box-token", "user")...)
	if err == nil || !strings.Contains(err.Error(), "--box-token must be app or launcher") {
		t.Fatalf("err = %v, want --box-token refused", err)
	}
	if len(manager.deploys) != 3 {
		t.Fatalf("a refused --box-token deployed: %d deploys", len(manager.deploys))
	}
}

func TestKitchenDeployTakesTheAdmission(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	for _, given := range []struct{ flag, want string }{{"", ""}, {" Network ", "network"}, {"ORGANIZATION", "organization"}} {
		args := base
		if given.flag != "" {
			args = append(slices.Clone(base), "--admission", given.flag)
		}
		if _, err := executeAdminForTestWithConfig(t, config, args...); err != nil {
			t.Fatal(err)
		}
		deployed := manager.deploys[len(manager.deploys)-1]
		if deployed.Settings.Admission != given.want || deployed.Publish {
			t.Fatalf("--admission %q gave %q (publish %v), want %q on the tailnet", given.flag, deployed.Settings.Admission, deployed.Publish, given.want)
		}
	}

	// Under network the organization is only the default owner, so it is not asked for.
	withoutOrg := slices.DeleteFunc(slices.Clone(base), func(arg string) bool { return arg == "--github-org" || arg == "acme-org" })
	if _, err := executeAdminForTestWithConfig(t, config, append(withoutOrg, "--admission", "network")...); err != nil {
		t.Fatalf("a network Kitchen needs no --github-org: %v", err)
	}
	if got := manager.deploys[len(manager.deploys)-1].Settings.GitHubOrg; got != "" {
		t.Fatalf("github org = %q, want none", got)
	}

	for _, refused := range []struct {
		args []string
		want string
	}{
		{[]string{"--admission", "tailnet"}, "--admission must be organization or network"},
		{[]string{"--admission", "network", "--publish"}, "deploy it without --publish"},
	} {
		_, err := executeAdminForTestWithConfig(t, config, append(slices.Clone(base), refused.args...)...)
		if err == nil || !strings.Contains(err.Error(), refused.want) {
			t.Fatalf("%v: err = %v, want %q", refused.args, err, refused.want)
		}
	}
	if len(manager.deploys) != 4 {
		t.Fatalf("a refused --admission deployed: %d deploys", len(manager.deploys))
	}
}

func TestKitchenStatusNamesTheAdmissionAndWarnsOfATunnel(t *testing.T) {
	status := incusx.KitchenStatus{Tenant: "acme", Machine: "kitchen", Admission: "organization", TunnelHostnames: []string{"kitchen.example.com"}}
	if out := formatKitchenStatus(status); !strings.Contains(out, "Machine Tunnel: kitchen.example.com\nAdmission: organization") || strings.Contains(out, "WARNING") {
		t.Fatalf("an organization Kitchen with a tunnel:\n%s", out)
	}
	status.Admission = "network"
	if out := formatKitchenStatus(status); !strings.Contains(out, "Admission: network\nWARNING: this Kitchen lets in everyone who reaches it") {
		t.Fatalf("a network Kitchen with a tunnel is not warned of:\n%s", out)
	}
	status.TunnelHostnames = nil
	if out := formatKitchenStatus(status); !strings.Contains(out, "Admission: network") || strings.Contains(out, "WARNING") {
		t.Fatalf("a network Kitchen on the tailnet:\n%s", out)
	}
}

func TestKitchenDeployTakesTheArchiveKeepTime(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	if _, err := executeAdminForTestWithConfig(t, config, append(base, "--archive-days", "30")...); err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[0].Settings.ArchiveDays; got != 30 {
		t.Fatalf("ArchiveDays = %d, want 30", got)
	}

	if _, err := executeAdminForTestWithConfig(t, config, append(base, "--archive-days", "0")...); err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[1].Settings.ArchiveDays; got != 0 {
		t.Fatalf("ArchiveDays = %d, want 0: every archive kept for good", got)
	}

	_, err := executeAdminForTestWithConfig(t, config, append(base, "--archive-days", "-1")...)
	if err == nil || !strings.Contains(err.Error(), "--archive-days must be 0 (keep every archive for good) or more") {
		t.Fatalf("err = %v, want the keep time refused", err)
	}
	if len(manager.deploys) != 2 {
		t.Fatalf("a refused keep time deployed: %d deploys", len(manager.deploys))
	}
}

func TestKitchenDeployTurnsOnHerdrLinks(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	if _, err := executeAdminForTestWithConfig(t, config, base...); err != nil {
		t.Fatal(err)
	}
	if _, err := executeAdminForTestWithConfig(t, config, append(base, "--herdr-links")...); err != nil {
		t.Fatal(err)
	}
	if manager.deploys[0].Settings.HerdrLinks || !manager.deploys[1].Settings.HerdrLinks {
		t.Fatalf("HerdrLinks = %v then %v, want false then true", manager.deploys[0].Settings.HerdrLinks, manager.deploys[1].Settings.HerdrLinks)
	}
}

func TestKitchenDeployKeepsTheGitCacheOnUnlessTurnedOff(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	if _, err := executeAdminForTestWithConfig(t, config, base...); err != nil {
		t.Fatal(err)
	}
	if _, err := executeAdminForTestWithConfig(t, config, append(base, "--git-cache=false")...); err != nil {
		t.Fatal(err)
	}
	if manager.deploys[0].Settings.NoGitCache || !manager.deploys[1].Settings.NoGitCache {
		t.Fatalf("NoGitCache = %v then %v, want false then true", manager.deploys[0].Settings.NoGitCache, manager.deploys[1].Settings.NoGitCache)
	}
}

func TestKitchenDeployOwnGitHubAppGoesAloneToTheDeploy(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--own-github-app", "--no-publish")...); err != nil {
		t.Fatal(err)
	}
	if len(manager.deploys) != 1 || !manager.deploys[0].Settings.OwnGitHubApp {
		t.Fatalf("deploys = %+v", manager.deploys)
	}
	for _, with := range [][]string{
		{"--github-client-id", "Iv1.abc", "--github-client-secret", "s3cret"},
		{"--simulate-github-token", "sim"},
	} {
		manager := &fakeKitchenManager{}
		_, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager},
			kitchenDeployArgs(kitchen, sc, append(with, "--own-github-app", "--no-publish")...)...)
		if err == nil || !strings.Contains(err.Error(), "--own-github-app") || len(manager.deploys) != 0 {
			t.Fatalf("%v: err = %v, deploys %d", with, err, len(manager.deploys))
		}
	}
}

func TestKitchenDeployTakesTheBrainSummariesAndKeepsTheirSecretsOutOfTheOutput(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	t.Setenv(kitchenBrainTokenEnv, "")
	t.Setenv(kitchenSummaryModelKeyEnv, "model-s3cret-from-env")
	kitchen, sc, secret := kitchenTestFiles(t)
	tokenFile := filepath.Join(t.TempDir(), "brain-token")
	if err := os.WriteFile(tokenFile, []byte("brain-s3cret\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	args := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret,
		"--brain-url", "http://mock.test", "--brain-token-file", tokenFile, "--brain-page-url", "https://brain.example.com/p/",
		"--summary-model-url", "http://mock.test", "--summary-model", "test-model")

	out, err := executeAdminForTestWithConfig(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	got := manager.deploys[0].Settings
	if got.BrainURL != "http://mock.test" || got.BrainToken != "brain-s3cret" || got.BrainPageURL != "https://brain.example.com/p/" ||
		got.SummaryModelURL != "http://mock.test" || got.SummaryModelKey != "model-s3cret-from-env" || got.SummaryModel != "test-model" {
		t.Fatalf("settings = %+v", got)
	}
	for _, leaked := range []string{"brain-s3cret", "model-s3cret-from-env"} {
		if strings.Contains(out, leaked) {
			t.Fatalf("deploy output shows a secret %q:\n%s", leaked, out)
		}
	}
}

func TestKitchenDeployWithoutBrainSettingsLeavesSummariesOff(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	t.Setenv(kitchenBrainTokenEnv, "")
	t.Setenv(kitchenSummaryModelKeyEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	if _, err := executeAdminForTestWithConfig(t, config, base...); err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[0].Settings; got.BrainURL != "" || got.BrainToken != "" || got.SummaryModelURL != "" || got.SummaryModelKey != "" {
		t.Fatalf("settings = %+v, want brain summaries off", got)
	}

	_, err := executeAdminForTestWithConfig(t, config, append(base, "--brain-url", "http://mock.test", "--brain-token", "t")...)
	if err == nil || !strings.Contains(err.Error(), "missing --summary-model-url, the summary model key") {
		t.Fatalf("err = %v, want half the brain settings refused", err)
	}
	if len(manager.deploys) != 1 {
		t.Fatalf("a refused deploy reached the manager: %d deploys", len(manager.deploys))
	}
}

func TestKitchenDeployTakesAGitHubAddressAndExtraSettings(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	envFile := filepath.Join(t.TempDir(), "kitchen.env")
	if err := os.WriteFile(envFile, []byte("# the model proxy\nKITCHEN_PROXY_URL=http://proxy.example.com\n\nKITCHEN_PROXY_API_KEY = k=1 \nKITCHEN_NOTE==literal\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	manager := &fakeKitchenManager{}
	if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish",
			"--github-url", "https://github.example.com", "--env-file", envFile)...); err != nil {
		t.Fatal(err)
	}
	got := manager.deploys[0].Settings
	if got.GitHubURL != "https://github.example.com" {
		t.Fatalf("GitHub address = %q", got.GitHubURL)
	}
	want := []incusx.KitchenEnvLine{{Key: "KITCHEN_PROXY_URL", Value: "http://proxy.example.com"}, {Key: "KITCHEN_PROXY_API_KEY", Value: "k=1"}, {Key: "KITCHEN_NOTE", Value: "=literal"}}
	if !slices.Equal(got.Extra, want) {
		t.Fatalf("extra settings = %+v", got.Extra)
	}

	for name, content := range map[string]string{
		"a setting the deploy writes": "KITCHEN_ADMINS=mallory\n",
		"a line without =":            "KITCHEN_PROXY_URL\n",
	} {
		if err := os.WriteFile(envFile, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
		refused := &fakeKitchenManager{}
		if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: refused},
			kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish", "--env-file", envFile)...); err == nil || len(refused.deploys) != 0 {
			t.Errorf("%s: err = %v, deploys = %d", name, err, len(refused.deploys))
		}
	}
	// A refused line is named by its number, never its content: a padded
	// token pasted on a line of its own would split at its first =.
	for name, content := range map[string]string{
		"a padded token on its own line": "# proxy\nc2stcHJveHktczNjcmV0LXRva2Vu==\n",
		"a value that is not UTF-8":      "# proxy\nKITCHEN_PROXY_API_KEY=s3cret\xff\n",
		"a lowercase name":               "# proxy\nkitchen_proxy=s3cret\n",
		"a padded Base32 token":          "# proxy\nJBSWY3DPEHPK3PXP====\n",
		"a value with a noncharacter":    "# proxy\nKITCHEN_PROXY_API_KEY=s3cret\uFDD0\n",
		"a value with a NUL":             "# proxy\nKITCHEN_PROXY_API_KEY=s3cret\x00\n",
		"a value over 64 KiB":            "# proxy\nKITCHEN_PROXY_API_KEY=s3cret" + strings.Repeat("x", 64<<10) + "\n",
	} {
		if err := os.WriteFile(envFile, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
		refused := &fakeKitchenManager{}
		_, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: refused},
			kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish", "--env-file", envFile)...)
		if err == nil || len(refused.deploys) != 0 || !strings.Contains(err.Error(), "line 2") ||
			strings.Contains(err.Error(), "c2stcHJve") || strings.Contains(err.Error(), "JBSWY3DP") || strings.Contains(err.Error(), "s3cret") || strings.Contains(err.Error(), "kitchen_proxy") {
			t.Errorf("%s: err = %v, deploys = %d", name, err, len(refused.deploys))
		}
	}
	refused := &fakeKitchenManager{}
	if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: refused},
		kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish", "--github-url", "github.example.com")...); err == nil || len(refused.deploys) != 0 {
		t.Errorf("a GitHub address without a scheme: err = %v, deploys = %d", err, len(refused.deploys))
	}
}

// An unreadable Kitchen record in one install: that install's update reports
// the Kitchen as failed and still updates everything else, and the neighbour
// install on the same Incus remote does not see the row at all.
func TestUpdateReportsAnUnreadableKitchenAndUpdatesTheRest(t *testing.T) {
	broken := incusx.ComponentVersion{Kind: meta.KindKitchen, Project: "tc2-beta", Tenant: "beta", Error: "the Kitchen record is not readable"}
	components := append(kitchenFleet(), broken)

	neighbour, err := selectUpdateTargets(filterInstallComponents(components, "sc2", ""), nil, false)
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	if failed := applyComponentUpdates(&out, neighbour, "v0.31.0", func(incusx.ComponentVersion) error { return nil }); failed != 0 || strings.Contains(out.String(), "tc2-") {
		t.Fatalf("a bad record of install tc2 must not touch install sc2: failed = %d\n%s", failed, out.String())
	}

	targets, err := selectUpdateTargets(filterInstallComponents(components, "tc2", ""), nil, false)
	if err != nil {
		t.Fatal(err)
	}
	out.Reset()
	var updated []string
	failed := applyComponentUpdates(&out, targets, "v0.31.0", func(target incusx.ComponentVersion) error {
		updated = append(updated, target.Project+"/"+target.Instance)
		return nil
	})
	if failed != 1 {
		t.Fatalf("failed = %d, want the Kitchen alone\n%s", failed, out.String())
	}
	if len(updated) != len(targets)-1 || slices.Contains(updated, "tc2-beta/") {
		t.Fatalf("every target but the unreadable Kitchen is updated: %v", updated)
	}
	for _, want := range []string{"ok   auth-app tc2-infra/tc2-auth-app → v0.31.0", "ok   broker tc2-broker/tc2-broker → v0.31.0", "ok   kitchen tc2-acme-services/kitchen → v0.31.0", "FAIL kitchen tc2-beta: the Kitchen record is not readable"} {
		if !strings.Contains(out.String(), want) {
			t.Fatalf("output lacks %q:\n%s", want, out.String())
		}
	}

	var table bytes.Buffer
	renderFleetTable(commandConfig{stdout: &table, stderr: io.Discard}, filterInstallComponents(components, "tc2", ""), "v0.31.0", nil)
	if !strings.Contains(table.String(), "not updatable: the Kitchen record is not readable") {
		t.Fatalf("--check must show the Kitchen as not updatable:\n%s", table.String())
	}
}

func TestKitchenDeployTurnsOnePasswordOnAndKeepsTheTokenOutOfTheOutput(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	t.Setenv(kitchenOnePasswordTokenEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	tokenFile := filepath.Join(t.TempDir(), "op-token")
	if err := os.WriteFile(tokenFile, []byte("ops_fromTheFile\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	manager := &fakeKitchenManager{}
	config := commandConfig{kitchen: manager, kitchenHostnames: sidecarRoutedServices()}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret)

	out, err := executeAdminForTestWithConfig(t, config, append(base, "--1password-vault", "Kitchen secrets", "--1password-token-file", tokenFile)...)

	if err != nil {
		t.Fatal(err)
	}
	req := manager.deploys[0]
	if got := req.Settings; got.OnePasswordVault != "Kitchen secrets" || got.OnePasswordToken != "ops_fromTheFile" || got.NoOnePassword {
		t.Fatalf("settings = %+v", got)
	}
	if req.OnePasswordCLI == nil {
		t.Fatal("the deploy has no op to install")
	}
	for _, want := range []string{
		`1Password: the Kitchen reads Repository secrets from vault "Kitchen secrets" (the token sees this vault and no other).`,
		"The deploy did not check what the token may do in the vault",
		"Give its service account read access to this vault and nothing more.",
	} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}
	if strings.Contains(out, "ops_fromTheFile") {
		t.Fatalf("deploy output shows the token:\n%s", out)
	}

	t.Setenv(kitchenOnePasswordTokenEnv, "ops_fromTheEnvironment")
	if _, err := executeAdminForTestWithConfig(t, config, append(base, "--1password-vault", "Kitchen secrets")...); err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[1].Settings.OnePasswordToken; got != "ops_fromTheEnvironment" {
		t.Fatalf("token = %q, want the environment's", got)
	}
}

func TestKitchenDeployRefusesHalfOfOnePassword(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	tokenFile := filepath.Join(t.TempDir(), "op-token")
	if err := os.WriteFile(tokenFile, []byte("ops_token"), 0o600); err != nil {
		t.Fatal(err)
	}
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish")
	for _, refused := range []struct {
		name, envToken string
		args           []string
	}{
		{"a vault without a token", "", []string{"--1password-vault", "Kitchen"}},
		{"a token file without a vault", "", []string{"--1password-token-file", tokenFile}},
		{"a token in the environment without a vault", "ops_token", nil},
		{"--no-1password beside a vault", "", []string{"--no-1password", "--1password-vault", "Kitchen"}},
		{"--no-1password beside a token", "ops_token", []string{"--no-1password"}},
	} {
		t.Run(refused.name, func(t *testing.T) {
			t.Setenv(kitchenOnePasswordTokenEnv, refused.envToken)
			manager := &fakeKitchenManager{}
			_, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager}, append(base, refused.args...)...)
			if err == nil || len(manager.deploys) != 0 {
				t.Fatalf("err = %v, deploys = %d", err, len(manager.deploys))
			}
			if strings.Contains(err.Error(), "ops_token") {
				t.Fatalf("the refusal shows the token: %v", err)
			}
		})
	}

	t.Setenv(kitchenOnePasswordTokenEnv, "")
	for _, given := range []struct {
		args []string
		off  bool
	}{{nil, false}, {[]string{"--no-1password"}, true}} {
		manager := &fakeKitchenManager{}
		if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager}, append(base, given.args...)...); err != nil {
			t.Fatal(err)
		}
		if got := manager.deploys[0].Settings; got.OnePasswordVault != "" || got.OnePasswordToken != "" || got.NoOnePassword != given.off {
			t.Fatalf("%v: settings = %+v", given.args, got)
		}
	}
}

func TestKitchenDeployServesTheHostnameOnTheTailnetByDefault(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager, tunnels, hostnames := &fakeKitchenManager{}, &fakeKitchenTunnelClient{}, sidecarRoutedServices()
	config := commandConfig{kitchen: manager, kitchenTunnels: tunnels, kitchenHostnames: hostnames}
	args := kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim")

	out, err := kitchenDeployOutput(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	if len(tunnels.requests) != 0 || len(manager.tunnels) != 0 {
		t.Fatal("a deploy without --publish must not put the Kitchen on the public internet")
	}
	if len(hostnames.claims) != 1 {
		t.Fatalf("claims = %+v", hostnames.claims)
	}
	if got := hostnames.claims[0]; got.Tenant != "acme" || got.Hostname != "kitchen.example.com" || got.Port == nil || *got.Port != 8080 {
		t.Fatalf("claim = %+v", got)
	}
	if !slices.Equal(manager.opened, []string{"sc2-acme-services/kitchen 8080"}) {
		t.Fatalf("opened ports = %v", manager.opened)
	}
	for _, want := range []string{"Reachable on the tailnet: https://kitchen.example.com", "not on the public internet", "tailnet hostname kitchen.example.com", "open port 8080"} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}

	out, err = kitchenDeployOutput(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out, "Nothing changed.") || !strings.Contains(out, "Reachable on the tailnet: https://kitchen.example.com") {
		t.Fatalf("second run output:\n%s", out)
	}
}

func TestKitchenDeployKeepsATunnelAnEarlierDeployPublished(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager, tunnels, hostnames := &fakeKitchenManager{published: []string{"kitchen.example.com"}}, &fakeKitchenTunnelClient{}, sidecarRoutedServices()
	out, err := kitchenDeployOutput(t, commandConfig{kitchen: manager, kitchenTunnels: tunnels, kitchenHostnames: hostnames},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim")...)
	if err != nil {
		t.Fatal(err)
	}
	if len(hostnames.claims) != 0 || len(tunnels.requests) != 0 || len(manager.opened) != 0 {
		t.Fatalf("the published Kitchen must be left as it is: claims %v, tunnels %v, ports %v", hostnames.claims, tunnels.requests, manager.opened)
	}
	if !strings.Contains(out, "Published on the public internet: https://kitchen.example.com") ||
		!strings.Contains(out, "sc tunnel unpublish services:kitchen --hostname kitchen.example.com") {
		t.Fatalf("output:\n%s", out)
	}
}

func TestKitchenDeployOnTheTailnetNeedsASidecarRoutedProject(t *testing.T) {
	for name, routing := range map[string]authapp.ProjectRoutingResult{
		"no project domain": {},
		"machine routing":   {Domain: "services.example.com", Routing: authapp.RoutingMachine},
	} {
		t.Run(name, func(t *testing.T) {
			kitchen, sc, _ := kitchenTestFiles(t)
			manager, hostnames := &fakeKitchenManager{}, &fakeKitchenHostnames{routing: routing}
			_, err := kitchenDeployOutput(t, commandConfig{kitchen: manager, kitchenHostnames: hostnames},
				kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim")...)
			if err == nil || !strings.Contains(err.Error(), "sc project set-domain services") || !strings.Contains(err.Error(), "is deployed") {
				t.Fatalf("err = %v", err)
			}
			if len(hostnames.claims) != 0 || len(manager.opened) != 0 {
				t.Fatalf("nothing may be claimed or opened: %v %v", hostnames.claims, manager.opened)
			}
		})
	}
}

func TestKitchenDeployRefusesPublishAndNoPublishTogether(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	_, err := kitchenDeployOutput(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--publish", "--no-publish")...)
	if err == nil || !strings.Contains(err.Error(), "exclude each other") || len(manager.deploys) != 0 {
		t.Fatalf("err = %v, deploys = %d", err, len(manager.deploys))
	}
}

// #622: --unset-env reaches the deploy, a deploy-owned name or one the same
// run sets is refused before the deploy, and the output names the extra
// settings without their values.
func TestKitchenDeployUnsetsExtraSettingsByName(t *testing.T) {
	t.Setenv(kitchenGitHubClientSecretEnv, "")
	kitchen, sc, secret := kitchenTestFiles(t)
	base := kitchenDeployArgs(kitchen, sc, "--github-client-id", "Iv1.abc", "--github-client-secret-file", secret, "--no-publish")
	manager := &fakeKitchenManager{}
	if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: manager},
		append(base, "--unset-env", "KITCHEN_PROXY_API_KEY", "--unset-env", "KITCHEN_DAILY_PAGE_FETCHES")...); err != nil {
		t.Fatal(err)
	}
	if got := manager.deploys[0].Settings.UnsetExtra; !slices.Equal(got, []string{"KITCHEN_PROXY_API_KEY", "KITCHEN_DAILY_PAGE_FETCHES"}) {
		t.Fatalf("UnsetExtra = %q", got)
	}

	envFile := filepath.Join(t.TempDir(), "kitchen.env")
	if err := os.WriteFile(envFile, []byte("KITCHEN_PROXY_URL=http://p\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	for name, args := range map[string][]string{
		"a setting the deploy writes":   {"--unset-env", "KITCHEN_ADMINS"},
		"a name the same run also sets": {"--env-file", envFile, "--unset-env", "KITCHEN_PROXY_URL"},
	} {
		refused := &fakeKitchenManager{}
		if _, err := executeAdminForTestWithConfig(t, commandConfig{kitchen: refused}, append(slices.Clone(base), args...)...); err == nil || len(refused.deploys) != 0 {
			t.Errorf("%s: err = %v, deploys = %d", name, err, len(refused.deploys))
		}
	}

	out := formatKitchenDeploy(incusx.KitchenDeployResult{ExtraEnv: incusx.KitchenExtraEnvChange{
		Kept: []string{"KITCHEN_PROXY_URL"}, Added: []string{"KITCHEN_DAILY_PAGE_FETCHES"}, Removed: []string{"KITCHEN_PROXY_API_KEY"},
	}}, reachedNothing)
	for _, want := range []string{
		"Extra settings kept: KITCHEN_PROXY_URL",
		"Extra settings set by --env-file: KITCHEN_DAILY_PAGE_FETCHES",
		"Extra settings removed by --unset-env: KITCHEN_PROXY_API_KEY",
	} {
		if !strings.Contains(out, want) {
			t.Errorf("output lacks %q:\n%s", want, out)
		}
	}
}

// A redeploy that keeps the extra settings and changes nothing still ends
// with "Nothing changed." (e2e 18g2).
func TestKitchenDeployOutputEndsWithNothingChangedAfterKeptSettings(t *testing.T) {
	out := strings.TrimSpace(formatKitchenDeploy(incusx.KitchenDeployResult{ExtraEnv: incusx.KitchenExtraEnvChange{
		Kept: []string{"KITCHEN_PROXY_URL"},
	}}, reachedNothing))
	if lines := strings.Split(out, "\n"); lines[len(lines)-1] != "Nothing changed." {
		t.Fatalf("the output does not end with Nothing changed.:\n%s", out)
	}
}
