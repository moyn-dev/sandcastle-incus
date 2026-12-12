package cli

import (
	"context"
	"fmt"
	"io"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
)

// kitchenLaunchDomain normalizes --launch-domain. Empty means the deploy
// leaves the Launch Project's Project Domain as it is.
func kitchenLaunchDomain(value string) (string, error) {
	if strings.TrimSpace(value) == "" {
		return "", nil
	}
	domain, err := authapp.NormalizeProjectDomain(value)
	if err != nil {
		return "", fmt.Errorf("--launch-domain: %w", err)
	}
	return domain, nil
}

// kitchenLaunchDomainClient is the Auth App client that claims the Launch
// Project's domain. It is resolved before the deploy, so a missing login
// stops the command before anything is created.
func kitchenLaunchDomainClient(config commandConfig, tenantName, domain string) (authProjectClient, error) {
	if domain == "" {
		return nil, nil
	}
	if config.authProjects != nil {
		return config.authProjects, nil
	}
	token := strings.TrimSpace(config.adminConfig.AuthToken)
	baseURL := kitchenAuthHostname(config, "")
	if token == "" || baseURL == "" {
		return nil, fmt.Errorf("a Project Domain is claimed through the Auth App: run `sc login` as a person with Tenant Access to %s, or leave out --launch-domain", tenantName)
	}
	return authapp.DeviceClient{BaseURL: baseURL, AuthToken: token, Tenant: tenantName}, nil
}

// claimKitchenLaunchDomain makes domain the Project Domain of the Launch
// Project, as `sc project set-domain` does, so every Box gets the derived
// Machine Public Hostname <box>.<domain>. A domain the project holds already
// changes nothing.
func claimKitchenLaunchDomain(ctx context.Context, client authProjectClient, result *incusx.KitchenDeployResult, domain string) error {
	if domain == "" {
		return nil
	}
	claimed, err := client.SetProjectDomain(ctx, result.LaunchProject, domain, false)
	if err != nil {
		return err
	}
	if !claimed.AlreadyClaimed {
		result.Changed = append(result.Changed, "project domain "+domain)
	}
	return nil
}

// routeKitchenLaunchProjectViaSidecar flips the Launch Project to sidecar
// routing, as `sc project routing <project> sidecar` does: a Box's port links
// are <port>-<box>.<domain>, which only the tenant sidecar serves (ADR-0037
// step 6). A Project that routes through the sidecar already, sidecar-only
// included, is left as it is. The Launch Project is meant to hold only Boxes,
// so every deploy flips a machine routing back, also one an operator set; it
// says so on stderr, which keeps JSON on stdout intact.
func routeKitchenLaunchProjectViaSidecar(ctx context.Context, client authProjectClient, stderr io.Writer, result *incusx.KitchenDeployResult, domain string) error {
	if domain == "" {
		return nil
	}
	current, err := client.GetProjectRouting(ctx, result.LaunchProject)
	if err != nil {
		return err
	}
	if current.Routing != authapp.RoutingMachine {
		return nil
	}
	if _, err := client.SetProjectRouting(ctx, result.LaunchProject, authapp.RoutingSidecar); err != nil {
		return err
	}
	result.Changed = append(result.Changed, "project routing "+string(authapp.RoutingSidecar))
	fmt.Fprintf(stderr, "routing %s through the tenant sidecar (ADR-0037); set it back with `sc project routing %s machine`, which a later deploy flips again\n", result.LaunchProject, result.LaunchProject)
	return nil
}

func formatKitchenLaunchDomain(domain string) string {
	if domain == "" {
		return ""
	}
	return fmt.Sprintf("\nBox hostnames: https://<box>.%s for T3 and https://<port>-<box>.%s for a port the Box opens, served by the tenant sidecar", domain, domain)
}
