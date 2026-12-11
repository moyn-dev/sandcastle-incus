package cli

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func TestKitchenDeployClaimsTheLaunchDomainOnce(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager, projects := &fakeKitchenManager{}, &stubAuthProjects{}
	config := commandConfig{kitchen: manager, kitchenTunnels: &fakeKitchenTunnelClient{}, authProjects: projects}
	args := kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "Boxes.Example.COM.")

	out, err := kitchenDeployOutput(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Join(projects.calls, "|") != "set-domain boxes boxes.example.com false|get-routing boxes|set-routing boxes sidecar" {
		t.Fatalf("Auth App calls = %v", projects.calls)
	}
	for _, want := range []string{"project domain boxes.example.com", "project routing sidecar", "Box hostnames: https://<box>.boxes.example.com", "https://<port>-<box>.boxes.example.com"} {
		if !strings.Contains(out, want) {
			t.Fatalf("output lacks %q:\n%s", want, out)
		}
	}

	projects.alreadyClaimed = true
	projects.calls = nil
	out, err = kitchenDeployOutput(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Join(projects.calls, "|") != "set-domain boxes boxes.example.com false|get-routing boxes" {
		t.Fatalf("a second deploy must not set the routing again: calls = %v", projects.calls)
	}
	if !strings.Contains(out, "Nothing changed.") || !strings.Contains(out, "Box hostnames: https://<box>.boxes.example.com") {
		t.Fatalf("a second deploy with the domain claimed:\n%s", out)
	}
}

func TestKitchenDeploySaysWhenItRoutesTheLaunchProjectThroughTheSidecar(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	projects := &stubAuthProjects{}
	config := commandConfig{kitchen: &fakeKitchenManager{}, authProjects: projects}
	args := kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "boxes.example.com", "--output", "json")
	const flip = "routing boxes through the tenant sidecar (ADR-0037); set it back with `sc project routing boxes machine`"

	out, stderr, err := executeAdminForTestWithConfigAndStderr(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(stderr, flip) {
		t.Fatalf("a deploy that moves the Launch Project off machine routing must say so on stderr:\n%s", stderr)
	}
	if strings.Contains(out, flip) {
		t.Fatalf("the line must stay out of the JSON on stdout:\n%s", out)
	}

	_, stderr, err = executeAdminForTestWithConfigAndStderr(t, config, args...)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(stderr, "through the tenant sidecar") {
		t.Fatalf("a deploy that changes no routing must not say it does:\n%s", stderr)
	}
}

func TestKitchenDeployKeepsASidecarOnlyLaunchProject(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	projects := &stubAuthProjects{routing: authapp.RoutingSidecarOnly}
	_, err := kitchenDeployOutput(t, commandConfig{kitchen: &fakeKitchenManager{}, authProjects: projects},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "boxes.example.com")...)
	if err != nil {
		t.Fatal(err)
	}
	if projects.routing != authapp.RoutingSidecarOnly || strings.Contains(strings.Join(projects.calls, "|"), "set-routing") {
		t.Fatalf("a sidecar-only Launch Project must not be moved back to sidecar: calls = %v", projects.calls)
	}
}

func TestKitchenDeployReportsARoutingTheAuthAppRefuses(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	projects := &stubAuthProjects{routingFail: errString("tenant acme has legacy sidecar tailnet publications")}
	_, err := kitchenDeployOutput(t, commandConfig{kitchen: &fakeKitchenManager{}, authProjects: projects},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "boxes.example.com")...)
	if err == nil || !strings.Contains(err.Error(), "sc project routing boxes sidecar") || !strings.Contains(err.Error(), "legacy sidecar tailnet publications") {
		t.Fatalf("err = %v", err)
	}
}

func TestKitchenDeployRefusedRoutingStillWritesWhatChanged(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	projects := &stubAuthProjects{routingFail: errString("tenant acme has legacy sidecar tailnet publications")}
	out, err := kitchenDeployOutput(t, commandConfig{kitchen: &fakeKitchenManager{}, authProjects: projects},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "boxes.example.com", "--output", "json")...)
	if err == nil || !strings.Contains(err.Error(), "sc project routing boxes sidecar") {
		t.Fatalf("err = %v", err)
	}
	var result struct {
		LaunchProject string   `json:"launchProject"`
		Changed       []string `json:"changed"`
	}
	if jsonErr := json.Unmarshal([]byte(out), &result); jsonErr != nil {
		t.Fatalf("a deploy whose routing failed must still write its result as JSON: %v\n%q", jsonErr, out)
	}
	if result.LaunchProject != "boxes" || !strings.Contains(strings.Join(result.Changed, "|"), "project domain boxes.example.com") {
		t.Fatalf("the JSON must name what the deploy changed before the routing failed: %+v", result)
	}
}

func TestKitchenDeployWithoutALaunchDomainLeavesTheProjectDomainAlone(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	projects := &stubAuthProjects{}
	out, err := kitchenDeployOutput(t, commandConfig{kitchen: &fakeKitchenManager{}, authProjects: projects},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish")...)
	if err != nil {
		t.Fatal(err)
	}
	if len(projects.calls) != 0 || strings.Contains(out, "Box hostnames") {
		t.Fatalf("calls = %v, output:\n%s", projects.calls, out)
	}
}

func TestKitchenDeployRefusesABadLaunchDomainBeforeDeploying(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	_, err := kitchenDeployOutput(t, commandConfig{kitchen: manager, authProjects: &stubAuthProjects{}},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "not a domain")...)
	if err == nil || !strings.Contains(err.Error(), "--launch-domain") {
		t.Fatalf("err = %v", err)
	}
	if len(manager.deploys) != 0 {
		t.Fatal("a bad --launch-domain must refuse before anything is deployed")
	}
}

func TestKitchenDeployReportsALaunchDomainTheAuthAppRefuses(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	projects := &stubAuthProjects{fail: errString("project domain \"boxes.example.com\" is not under a registered Public DNS Zone")}
	_, err := kitchenDeployOutput(t, commandConfig{kitchen: &fakeKitchenManager{}, authProjects: projects},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "boxes.example.com")...)
	if err == nil || !strings.Contains(err.Error(), "did not claim boxes.example.com") || !strings.Contains(err.Error(), "not under a registered Public DNS Zone") {
		t.Fatalf("err = %v", err)
	}
}

type errString string

func (e errString) Error() string { return string(e) }

func TestListJSONNamesPublicHostnamesInThePathListing(t *testing.T) {
	useLoginHomeForTest(t)
	var stdout bytes.Buffer
	config := commandConfig{
		stdout:      &stdout,
		stderr:      &bytes.Buffer{},
		adminConfig: scconfig.Admin{Remote: "obelix", Tenant: "acme", Project: "boxes"},
		authResources: &fakeResourceClient{result: authapp.ResourceListResult{
			Tenant:  tenant.Summary{Tenant: "acme"},
			Project: "boxes",
			Machines: []meta.Machine{
				{Tenant: "acme", Project: "boxes", Name: "web", Type: "container", Running: true, PrivateIP: "10.0.0.5",
					PublicHostnames: []string{"*.web.boxes.example.com", "web.boxes.example.com"}, DefaultPort: 3773},
				{Tenant: "acme", Project: "boxes", Name: "db", Type: "container", PublicHostname: "db.boxes.example.com"},
				{Tenant: "acme", Project: "boxes", Name: "plain", Type: "container"},
			},
		}},
	}
	command := newListCommand(config, &rootOptions{output: outputJSON})
	command.SetArgs([]string{"."})
	if err := command.Execute(); err != nil {
		t.Fatal(err)
	}
	var payload struct {
		Listings []struct {
			Entries []map[string]any `json:"entries"`
		} `json:"listings"`
	}
	if err := json.Unmarshal(stdout.Bytes(), &payload); err != nil || len(payload.Listings) != 1 {
		t.Fatalf("sc ls --json . %q: %v", stdout.String(), err)
	}
	got := map[string]map[string]any{}
	for _, entry := range payload.Listings[0].Entries {
		got[entry["name"].(string)] = entry
	}
	if names, _ := json.Marshal(got["web"]["publicHostnames"]); string(names) != `["*.web.boxes.example.com","web.boxes.example.com"]` {
		t.Fatalf("web publicHostnames = %s", names)
	}
	if names, _ := json.Marshal(got["db"]["publicHostnames"]); string(names) != `["db.boxes.example.com"]` {
		t.Fatalf("a machine with only the single legacy key: publicHostnames = %s", names)
	}
	if got["web"]["defaultPort"] != float64(3773) || got["db"]["defaultPort"] != float64(3000) {
		t.Fatalf("defaultPort: web %v (stamped 3773), db %v (unstamped, so 3000)", got["web"]["defaultPort"], got["db"]["defaultPort"])
	}
	if _, ok := got["plain"]["publicHostnames"]; ok {
		t.Fatalf("a machine without a public name must carry no publicHostnames key: %v", got["plain"])
	}
}

// kitchenDeployOutput runs the admin CLI and returns stdout; the simulated
// GitHub warning on stderr is expected.
func kitchenDeployOutput(t *testing.T, config commandConfig, args ...string) (string, error) {
	t.Helper()
	out, _, err := executeAdminForTestWithConfigAndStderr(t, config, args...)
	return out, err
}

func TestKitchenDeployWithALaunchDomainNeedsALoginBeforeDeploying(t *testing.T) {
	kitchen, sc, _ := kitchenTestFiles(t)
	manager := &fakeKitchenManager{}
	_, err := kitchenDeployOutput(t, commandConfig{kitchen: manager},
		kitchenDeployArgs(kitchen, sc, "--simulate-github-token", "sim", "--no-publish", "--launch-domain", "boxes.example.com")...)
	if err == nil || !strings.Contains(err.Error(), "sc login") {
		t.Fatalf("err = %v", err)
	}
	if len(manager.deploys) != 0 {
		t.Fatal("a deploy that cannot claim its domain must stop before anything is deployed")
	}
}
