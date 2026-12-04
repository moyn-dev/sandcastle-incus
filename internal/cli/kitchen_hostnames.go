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

// claimKitchenLaunchDomain makes domain the Project Domain of the Launch
// Project, as `sc project set-domain` does, so every Box gets the derived
// Machine Public Hostname <box>.<domain>. A domain the project holds already
// changes nothing.
func claimKitchenLaunchDomain(ctx context.Context, config commandConfig, result *incusx.KitchenDeployResult, domain string) error {
	if domain == "" {
		return nil
	}
	client := config.authProjects
	if client == nil {
		token := strings.TrimSpace(config.adminConfig.AuthToken)
		baseURL := kitchenAuthHostname(config, "")
		if token == "" || baseURL == "" {
			return fmt.Errorf("a Project Domain is claimed through the Auth App: run `sc login` as a person with Tenant Access to %s and run this command again, or leave out --launch-domain", result.Tenant)
		}
		client = authapp.DeviceClient{BaseURL: baseURL, AuthToken: token, Tenant: result.Tenant}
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
