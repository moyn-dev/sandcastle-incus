package cli

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
)

// kitchenReach is how a deploy makes the Kitchen's hostname reachable.
// Sandcastle serves on the tailnet unless an operator asks for the public
// internet, so the tailnet is the default and --publish the explicit step.
type kitchenReach int

const (
	// kitchenOnTailnet claims the hostname for the Kitchen's Machine: its DNS
	// record holds the tenant sidecar's private address, and the sidecar ends
	// TLS and routes to the Kitchen's port (ADR-0037).
	kitchenOnTailnet kitchenReach = iota
	// kitchenOnInternet publishes the hostname through a Machine Tunnel.
	kitchenOnInternet
	// kitchenUnnamed leaves the hostname alone.
	kitchenUnnamed
)

func kitchenReachFrom(publish, noPublish bool) (kitchenReach, error) {
	switch {
	case publish && noPublish:
		return 0, errors.New("--publish and --no-publish exclude each other")
	case publish:
		return kitchenOnInternet, nil
	case noPublish:
		return kitchenUnnamed, nil
	}
	return kitchenOnTailnet, nil
}

// kitchenReached is what reachKitchen did, for the deploy's output.
type kitchenReached int

const (
	reachedNothing kitchenReached = iota
	reachedTailnet
	reachedInternet
	// reachedInternetEarlier is a Machine Tunnel an earlier deploy published,
	// which a deploy without --publish keeps: it never removes a publication.
	reachedInternetEarlier
)

// kitchenHostnameClient claims the Kitchen's hostname on the tailnet.
type kitchenHostnameClient interface {
	authMachineHostnameClient
	GetProjectRouting(ctx context.Context, project string) (authapp.ProjectRoutingResult, error)
}

// reachKitchen makes the Kitchen's hostname reachable the way the deploy was
// asked to. It converges: a hostname the Kitchen holds already changes
// nothing.
func reachKitchen(ctx context.Context, config commandConfig, manager kitchenManager, result *incusx.KitchenDeployResult, reach kitchenReach) (kitchenReached, error) {
	tunneled := slices.Contains(result.TunnelHostnames, result.Hostname) && !slices.Contains(result.TunnelPendingHostnames, result.Hostname)
	switch {
	case tunneled && reach == kitchenOnInternet:
		return reachedInternet, nil
	case tunneled:
		return reachedInternetEarlier, nil
	case reach == kitchenUnnamed:
		return reachedNothing, nil
	case reach == kitchenOnInternet:
		return reachedInternet, publishKitchen(ctx, config, manager, result)
	}
	return reachedTailnet, claimKitchenOnTailnet(ctx, config, manager, result)
}

func claimKitchenOnTailnet(ctx context.Context, config commandConfig, manager kitchenManager, result *incusx.KitchenDeployResult) error {
	client, err := kitchenHostnames(config, result.Tenant)
	if err != nil {
		return err
	}
	routing, err := client.GetProjectRouting(ctx, result.Project)
	if err != nil {
		return err
	}
	if routing.Domain == "" || routing.Routing == authapp.RoutingMachine {
		return fmt.Errorf("the tenant sidecar serves the Kitchen's hostname only when project %s has a Project Domain and routes through the sidecar; run `sc project set-domain %s <domain>` and `sc project routing %s sidecar`, then this command again",
			result.Project, result.Project, result.Project)
	}
	port := incusx.KitchenPort
	claimed, err := client.AddMachineHostname(ctx, authapp.MachineHostnameRequest{Tenant: result.Tenant, Hostname: result.Hostname, Port: &port}, result.Project, result.Machine)
	if err != nil {
		return err
	}
	opened, err := manager.OpenKitchenPort(ctx, result.IncusProject, result.Machine, port)
	if err != nil {
		return err
	}
	if !claimed.AlreadyHeld {
		result.Changed = append(result.Changed, "tailnet hostname "+result.Hostname)
	}
	if opened {
		result.Changed = append(result.Changed, fmt.Sprintf("open port %d", port))
	}
	return nil
}

func kitchenHostnames(config commandConfig, tenantName string) (kitchenHostnameClient, error) {
	if config.kitchenHostnames != nil {
		return config.kitchenHostnames, nil
	}
	token := strings.TrimSpace(config.adminConfig.AuthToken)
	baseURL := kitchenAuthHostname(config, "")
	if token == "" || baseURL == "" {
		return nil, fmt.Errorf("the Kitchen's hostname is claimed through the Auth App: run `sc login` as a person with Tenant Access to %s and run this command again, or pass --no-publish", tenantName)
	}
	return authapp.DeviceClient{BaseURL: baseURL, AuthToken: token, Tenant: tenantName}, nil
}

// publishKitchen publishes the Kitchen's hostname on the public internet
// through a Machine Tunnel.
func publishKitchen(ctx context.Context, config commandConfig, manager kitchenManager, result *incusx.KitchenDeployResult) error {
	client := config.kitchenTunnels
	if client == nil {
		token := strings.TrimSpace(config.adminConfig.AuthToken)
		baseURL := kitchenAuthHostname(config, "")
		if token == "" || baseURL == "" {
			return fmt.Errorf("a Machine Tunnel is provisioned by the Auth App: run `sc login` as a person with Tenant Access to %s and run this command again, or leave out --publish", result.Tenant)
		}
		client = authapp.DeviceClient{BaseURL: baseURL, AuthToken: token, Tenant: result.Tenant}
	}
	provisioned, err := client.ProvisionMachineTunnel(ctx, authapp.MachineTunnelRequest{
		Tenant:   result.Tenant,
		Project:  result.Project,
		Machine:  result.Machine,
		Hostname: result.Hostname,
		Port:     incusx.KitchenPort,
	})
	if err != nil {
		return err
	}
	if err := manager.InstallKitchenTunnel(ctx, result.IncusProject, result.Machine, result.Hostname, provisioned.Token); err != nil {
		return err
	}
	result.TunnelHostnames = append(result.TunnelHostnames, result.Hostname)
	result.Changed = append(result.Changed, "machine tunnel "+result.Hostname)
	return nil
}

func formatKitchenReach(result incusx.KitchenDeployResult, reached kitchenReached) string {
	switch reached {
	case reachedTailnet:
		return "Reachable on the tailnet: https://" + result.Hostname + " (served by the tenant sidecar; not on the public internet)"
	case reachedInternet:
		return "Published on the public internet: https://" + result.Hostname + " (Machine Tunnel)"
	case reachedInternetEarlier:
		return fmt.Sprintf("Published on the public internet: https://%s (Machine Tunnel of an earlier deploy, kept). To serve it on the tailnet only: sc tunnel unpublish %s:%s --hostname %s, then run this command again without --publish",
			result.Hostname, result.Project, result.Machine, result.Hostname)
	}
	return fmt.Sprintf("Not reachable by name. Run this command again without --no-publish to serve https://%s on the tailnet, or with --publish for the public internet",
		result.Hostname)
}
