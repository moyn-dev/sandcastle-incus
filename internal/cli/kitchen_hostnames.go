package cli

import (
	"context"
	"fmt"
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

func formatKitchenLaunchDomain(domain string) string {
	if domain == "" {
		return ""
	}
	return fmt.Sprintf("\nBox hostnames: https://<box>.%s, served with the Launch Project's certificate", domain)
}
