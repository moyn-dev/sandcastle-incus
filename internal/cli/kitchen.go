package cli

import (
	"bufio"
	"context"
	"fmt"
	"os"
	"runtime"
	"slices"
	"sort"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/update"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

// kitchenGitHubClientSecretEnv carries the GitHub App's client secret without
// putting it on a command line.
const kitchenGitHubClientSecretEnv = "SANDCASTLE_KITCHEN_GITHUB_CLIENT_SECRET"

// kitchenManager is the Incus side of the Kitchen's commands
// (incusx.TenantCreator in production; a fake in tests).
type kitchenManager interface {
	DeployKitchen(context.Context, incusx.KitchenDeployRequest) (incusx.KitchenDeployResult, error)
	InstallKitchenTunnel(ctx context.Context, project, instance, hostname, runToken string) error
	KitchenStatus(ctx context.Context, installPrefix, tenant string) (incusx.KitchenStatus, error)
	DestroyKitchen(ctx context.Context, installPrefix, tenant string) error
	ListKitchens() ([]incusx.KitchenRef, error)
}

// kitchenTunnelClient provisions the Kitchen's Machine Tunnel at the Auth App.
type kitchenTunnelClient interface {
	ProvisionMachineTunnel(context.Context, authapp.MachineTunnelRequest) (authapp.MachineTunnelResult, error)
}

func kitchenManagerFor(config commandConfig) kitchenManager {
	if config.kitchen != nil {
		return config.kitchen
	}
	return config.tenantCreator
}

func newAdminKitchenCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "kitchen",
		Short: "Deploy and inspect the Kitchen, the optional service that launches a Box for a GitHub repository, issue or pull request",
	}
	command.AddCommand(newAdminKitchenDeployCommand(config, opts))
	command.AddCommand(newAdminKitchenStatusCommand(config, opts))
	command.AddCommand(newAdminKitchenDestroyCommand(config))
	return command
}

func newAdminKitchenDeployCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var (
		hostname, tenantName, launchProject, githubOrg                string
		servicesProject, machine, machineImage                        string
		githubClientID, githubClientSecret, githubClientSecretFile    string
		admins, simulateGitHubToken, boxImage                         string
		kitchenBinaryPath, scBinaryPath, incusAddress, authHostnameIn string
		noPublish                                                     bool
		archiveDays                                                   int
		cleanup                                                       string
		cleanupIdleDays, cleanupStoppedDays                           float64
		cleanupClosedDays, cleanupEveryHours                          float64
	)
	command := &cobra.Command{
		Use:   "deploy",
		Short: "Deploy the Kitchen as a Machine of a Shared Tenant, or converge an existing one",
		Long: "Creates the Launch Project and a services project in the Shared Tenant when they are missing, " +
			"creates the Kitchen's Machine, installs the Kitchen binary and sc, writes the environment file and " +
			"the units (web server, queue worker, scheduler), migrates, starts, and waits for /healthz. The " +
			"Kitchen gets a certificate of its own, restricted to the Launch Project, and an SSH key. Unless " +
			"--no-publish is given, the Kitchen's hostname is published through a Machine Tunnel: that needs " +
			"a Public DNS Zone covering the hostname and `sc login` as a person with Tenant Access to the " +
			"Shared Tenant.\n\n" +
			"Running the command again converges and changes nothing, and finishes a run that was interrupted. " +
			"A tenant has one Kitchen: a deploy that names another --project or --machine than the existing " +
			"Kitchen is refused, and so is a new --hostname while the old one is still published. The GitHub " +
			"App's client secret is read from --github-client-secret-file or " + kitchenGitHubClientSecretEnv +
			", so it stays out of the shell history; --github-client-secret wins over the environment variable.\n\n" +
			"Every Tenant Member of the Shared Tenant can reach the Kitchen's Machine as root, and with it " +
			"everything the Kitchen holds. See the Kitchen section of docs/usage.html.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx := cmd.Context()
			simulate := strings.TrimSpace(simulateGitHubToken) != ""
			secret, err := kitchenClientSecret(githubClientSecret, githubClientSecretFile)
			if err != nil {
				return err
			}
			in := bufio.NewReader(config.stdin)
			hostname = promptIfBlank(config.stdout, in, hostname, "Kitchen hostname (e.g. kitchen.example.com)")
			tenantName = promptIfBlank(config.stdout, in, tenantName, "Shared Tenant")
			githubOrg = promptIfBlank(config.stdout, in, githubOrg, "GitHub organization of the Launch Project")
			if !simulate {
				githubClientID = promptIfBlank(config.stdout, in, githubClientID, "GitHub App client id")
				secret = promptIfBlank(config.stdout, in, secret, "GitHub App client secret")
			}
			admins = promptIfBlank(config.stdout, in, admins, "Kitchen admins (GitHub logins, comma-separated)")
			required := []struct{ label, value string }{
				{"hostname", hostname}, {"tenant", tenantName}, {"github-org", githubOrg}, {"admins", admins},
			}
			if !simulate {
				required = append(required,
					struct{ label, value string }{"github-client-id", githubClientID},
					struct{ label, value string }{"github-client-secret", secret})
			}
			for _, r := range required {
				if strings.TrimSpace(r.value) == "" {
					return fmt.Errorf("%s is required", r.label)
				}
			}
			if archiveDays < 1 {
				return fmt.Errorf("--archive-days must be at least 1, got %d", archiveDays)
			}
			cleanup = strings.ToLower(strings.TrimSpace(cleanup))
			if !slices.Contains(incusx.KitchenCleanupModes, cleanup) {
				return fmt.Errorf("--cleanup must be off, report or act, got %q", cleanup)
			}
			for _, wait := range []struct {
				flag    string
				value   float64
				longest float64
			}{
				{"--cleanup-idle-days", cleanupIdleDays, incusx.KitchenLongestCleanupDays},
				{"--cleanup-stopped-days", cleanupStoppedDays, incusx.KitchenLongestCleanupDays},
				{"--cleanup-closed-days", cleanupClosedDays, incusx.KitchenLongestCleanupDays},
				{"--cleanup-every-hours", cleanupEveryHours, incusx.KitchenLongestCleanupDays * 24},
			} {
				if !(wait.value > 0 && wait.value <= wait.longest) {
					return fmt.Errorf("%s must be a number above 0 and at most %v, got %v", wait.flag, wait.longest, wait.value)
				}
			}
			tenantName = strings.ToLower(strings.TrimSpace(tenantName))
			if simulate {
				fmt.Fprintf(config.stderr, "WARNING: simulated GitHub mode ENABLED for the Kitchen at %s. POST /auth/simulate accepts a shared token and signs the caller in without GitHub. DO NOT run this in production.\n", strings.TrimSpace(hostname))
			}
			config, err := detectAdminPrefix(ctx, config, tenantName)
			if err != nil {
				return err
			}
			authHostname := kitchenAuthHostname(config, authHostnameIn)
			if authHostname == "" {
				return fmt.Errorf("the install's Auth Hostname is not known here; pass --auth-hostname")
			}
			manager := kitchenManagerFor(config)
			result, err := manager.DeployKitchen(ctx, incusx.KitchenDeployRequest{
				InstallPrefix:   config.adminConfig.IncusProjectPrefix,
				Tenant:          tenantName,
				ServicesProject: servicesProject,
				Machine:         machine,
				MachineImage:    machineImage,
				LaunchProject:   launchProject,
				Hostname:        hostname,
				AuthHostname:    authHostname,
				IncusAddress:    incusAddress,
				Settings: incusx.KitchenSettings{
					GitHubOrg:           githubOrg,
					GitHubClientID:      githubClientID,
					GitHubClientSecret:  secret,
					Admins:              splitCommaList(admins),
					SimulateGitHubToken: simulateGitHubToken,
					BoxImage:            boxImage,
					ArchiveDays:         archiveDays,
					Cleanup:             cleanup,
					CleanupIdleDays:     cleanupIdleDays,
					CleanupStoppedDays:  cleanupStoppedDays,
					CleanupClosedDays:   cleanupClosedDays,
					CleanupEveryHours:   cleanupEveryHours,
				},
				Binaries: kitchenBinarySource(ctx, config, kitchenBinaryPath, scBinaryPath),
			})
			if err != nil {
				return err
			}
			if len(result.CreatedProjects) > 0 {
				extendKitchenTenantMembers(ctx, config, result.Tenant)
			}
			published, err := publishKitchen(ctx, config, manager, &result, noPublish)
			if err != nil {
				return fmt.Errorf("the Kitchen is deployed and answers /healthz, but is not published: %w", err)
			}
			return writeOutput(config.stdout, opts.output, formatKitchenDeploy(result, published, noPublish), result)
		},
	}
	flags := command.Flags()
	flags.StringVar(&hostname, "hostname", "", "the Kitchen's public hostname; prompted if empty")
	flags.StringVar(&tenantName, "tenant", "", "Shared Tenant that holds the Kitchen and the Launch Project; prompted if empty")
	flags.StringVar(&launchProject, "launch-project", incusx.KitchenDefaultLaunchProject, "Launch Project: the project Boxes are created in (created if missing)")
	flags.StringVar(&githubOrg, "github-org", "", "GitHub organization the Launch Project is mapped to; prompted if empty")
	flags.StringVar(&servicesProject, "project", incusx.KitchenDefaultServicesProject, "project of the Shared Tenant the Kitchen's Machine lives in (created if missing; never the Launch Project)")
	flags.StringVar(&machine, "machine", incusx.KitchenDefaultMachine, "name of the Kitchen's Machine")
	flags.StringVar(&machineImage, "machine-image", incusx.KitchenDefaultMachineImage, "image the Kitchen's Machine is created from")
	flags.StringVar(&githubClientID, "github-client-id", "", "client id of the install's GitHub App; prompted if empty")
	flags.StringVar(&githubClientSecret, "github-client-secret", "", "client secret of the GitHub App (prefer --github-client-secret-file or "+kitchenGitHubClientSecretEnv+"; prompted if empty)")
	flags.StringVar(&githubClientSecretFile, "github-client-secret-file", "", "read the GitHub App's client secret from this file")
	flags.StringVar(&admins, "admins", "", "comma-separated GitHub logins of the Kitchen admins; prompted if empty")
	flags.StringVar(&simulateGitHubToken, "simulate-github-token", "", "DEV ONLY: the Kitchen fabricates GitHub sign-ins gated by this shared secret (github-client-id/secret become optional)")
	flags.StringVar(&boxImage, "box-image", incusx.KitchenDefaultBoxImage, "image alias a Box is launched from")
	flags.IntVar(&archiveDays, "archive-days", incusx.KitchenDefaultArchiveDays, "days the Kitchen keeps the archive of a deleted Box's agent sessions")
	flags.StringVar(&cleanup, "cleanup", incusx.KitchenDefaultCleanup, "the mode Cleanup of idle Boxes starts in: off, report (decide and note, change nothing) or act (stop and delete); the mode a Kitchen admin sets in the Kitchen wins over it")
	flags.Float64Var(&cleanupIdleDays, "cleanup-idle-days", incusx.KitchenDefaultCleanupIdleDays, "days a running Box may go unused before Cleanup stops it; a fraction is allowed")
	flags.Float64Var(&cleanupStoppedDays, "cleanup-stopped-days", incusx.KitchenDefaultCleanupStoppedDays, "days a stopped Box with all work pushed stays before Cleanup archives and deletes it")
	flags.Float64Var(&cleanupClosedDays, "cleanup-closed-days", incusx.KitchenDefaultCleanupClosedDays, "the same wait when the Box's issue or pull request is closed or merged")
	flags.Float64Var(&cleanupEveryHours, "cleanup-every-hours", incusx.KitchenDefaultCleanupEveryHours, "hours between two scheduled runs of Cleanup")
	flags.StringVar(&kitchenBinaryPath, "kitchen-binary", "", "local Kitchen binary to install (default: the release asset of this version, verified against checksums.txt)")
	flags.StringVar(&scBinaryPath, "sc-binary", "", "local sandcastle binary to install as sc (default: this binary when it runs on Linux with the Machine's architecture, else the release asset)")
	flags.StringVar(&incusAddress, "incus-address", "", "where sc on the Kitchen's Machine reaches the host's Incus API (default: https://<tenant gateway>:<host port>)")
	flags.StringVar(&authHostnameIn, "auth-hostname", "", "the install's Auth Hostname (default: the one this CLI is logged in to)")
	flags.BoolVar(&noPublish, "no-publish", false, "leave the Kitchen unpublished: no Machine Tunnel for its hostname")
	return command
}

// kitchenClientSecret resolves the secret from the file, the flag or the
// environment, in that order: what the operator typed for this run wins over
// what the shell carries. Empty means "not given": the caller prompts.
func kitchenClientSecret(flagValue, file string) (string, error) {
	if file = strings.TrimSpace(file); file != "" {
		if strings.TrimSpace(flagValue) != "" {
			return "", fmt.Errorf("use either --github-client-secret or --github-client-secret-file, not both")
		}
		data, err := os.ReadFile(file)
		if err != nil {
			return "", fmt.Errorf("read the client secret file: %w", err)
		}
		if value := strings.TrimSpace(string(data)); value != "" {
			return value, nil
		}
		return "", fmt.Errorf("client secret file %s is empty", file)
	}
	if value := strings.TrimSpace(flagValue); value != "" {
		return value, nil
	}
	return strings.TrimSpace(os.Getenv(kitchenGitHubClientSecretEnv)), nil
}

// kitchenAuthHostname is the Auth Hostname a deploy records. It never guesses
// from a remote's name: the Install Name of the Launch Project's path is
// derived from it.
func kitchenAuthHostname(config commandConfig, override string) string {
	for _, candidate := range []string{override, os.Getenv("SANDCASTLE_AUTH_HOSTNAME"), config.adminConfig.AuthHostname, recordedInstallHostname(config.adminConfig.Remote)} {
		if host := normalizeAuthHostname(candidate); host != "" {
			return host
		}
	}
	return ""
}

// kitchenBinarySource answers the pair of binaries for the Machine's
// architecture: local files when given, else the release assets of the
// running version.
func kitchenBinarySource(ctx context.Context, config commandConfig, kitchenPath, scPath string) func(string) (incusx.KitchenBinaries, error) {
	return func(arch string) (incusx.KitchenBinaries, error) {
		kitchenPath, scPath = strings.TrimSpace(kitchenPath), strings.TrimSpace(scPath)
		var binaries incusx.KitchenBinaries
		var release *update.Release
		checker := &update.Checker{Token: update.TokenFromEnv()}
		resolve := func(what, flag string) (update.Release, error) {
			if release != nil {
				return *release, nil
			}
			if update.IsDevBuild(version) {
				return update.Release{}, fmt.Errorf("this is a development build (%s) with no release to take %s from; pass %s", version, what, flag)
			}
			resolved, err := checker.ResolveRelease(ctx, update.NormalizeTag(version))
			if err != nil {
				return update.Release{}, fmt.Errorf("resolve release %s: %w", version, err)
			}
			release = &resolved
			return resolved, nil
		}

		if kitchenPath != "" {
			data, err := os.ReadFile(kitchenPath)
			if err != nil {
				return binaries, fmt.Errorf("read the Kitchen binary: %w", err)
			}
			binaries.Kitchen = data
		} else {
			rel, err := resolve("the Kitchen binary", "--kitchen-binary")
			if err != nil {
				return binaries, err
			}
			fmt.Fprintf(config.stdout, "Downloading %s (%s)...\n", update.KitchenAssetName(arch), rel.TagName)
			if binaries.Kitchen, err = checker.FetchKitchenBinary(ctx, rel, arch); err != nil {
				return binaries, err
			}
			binaries.Version = rel.TagName
		}

		switch {
		case scPath != "":
			data, err := os.ReadFile(scPath)
			if err != nil {
				return binaries, fmt.Errorf("read the sc binary: %w", err)
			}
			binaries.SC = data
		case runtime.GOOS == "linux" && runtime.GOARCH == arch:
			exe, err := os.Executable()
			if err != nil {
				return binaries, fmt.Errorf("locate this binary (pass --sc-binary): %w", err)
			}
			if binaries.SC, err = os.ReadFile(exe); err != nil {
				return binaries, fmt.Errorf("read this binary: %w", err)
			}
		default:
			// This binary cannot run on the Machine (another OS or
			// architecture), so the Machine gets the release's.
			rel, err := resolve("a linux/"+arch+" sc", "--sc-binary")
			if err != nil {
				return binaries, err
			}
			fmt.Fprintf(config.stdout, "Downloading %s (%s)...\n", update.AssetName("linux", arch), rel.TagName)
			if binaries.SC, err = checker.FetchBinary(ctx, rel, "linux", arch); err != nil {
				return binaries, err
			}
		}
		return binaries, nil
	}
}

// extendKitchenTenantMembers gives the Shared Tenant's members the projects a
// deploy just created, as `sc-adm tenant grant` would on a re-run. A member
// who cannot be extended is reported, not fatal: the Kitchen does not depend
// on it.
func extendKitchenTenantMembers(ctx context.Context, config commandConfig, tenantName string) {
	summary, found := adminTenantSummary(ctx, config, tenantName)
	if !found || config.trustManager == nil {
		return
	}
	for _, member := range summary.Members {
		plan, err := usertrust.PlanTenantGrant(config.adminConfig, usertrust.TenantAccessRequest{
			Tenant:      summary.Tenant,
			User:        member,
			AppProjects: summary.ProjectShortNames(),
			Personal:    naming.ValidateTenantName(summary.Tenant) != nil,
		})
		if err == nil {
			err = usertrust.GrantMember(ctx, config.trustManager, config.adminConfig, plan, member)
		}
		if err != nil {
			fmt.Fprintf(config.stderr, "note: tenant member %s was not given the new projects (%v); run `sc-adm tenant grant %s %s`\n", member, err, summary.Tenant, member)
		}
	}
}

// publishKitchen publishes the Kitchen's hostname through a Machine Tunnel,
// unless it already is. It reports whether the hostname is published.
func publishKitchen(ctx context.Context, config commandConfig, manager kitchenManager, result *incusx.KitchenDeployResult, noPublish bool) (bool, error) {
	recorded := slices.Contains(result.TunnelHostnames, result.Hostname)
	pending := slices.Contains(result.TunnelPendingHostnames, result.Hostname)
	if recorded && !pending {
		return true, nil
	}
	if noPublish {
		return false, nil
	}
	client := config.kitchenTunnels
	if client == nil {
		token := strings.TrimSpace(config.adminConfig.AuthToken)
		baseURL := kitchenAuthHostname(config, "")
		if token == "" || baseURL == "" {
			return false, fmt.Errorf("a Machine Tunnel is provisioned by the Auth App: run `sc login` as a person with Tenant Access to %s and run this command again, or pass --no-publish", result.Tenant)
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
		return false, err
	}
	if err := manager.InstallKitchenTunnel(ctx, result.IncusProject, result.Machine, result.Hostname, provisioned.Token); err != nil {
		return false, err
	}
	result.TunnelHostnames = append(result.TunnelHostnames, result.Hostname)
	result.Changed = append(result.Changed, "machine tunnel "+result.Hostname)
	return true, nil
}

func formatKitchenDeploy(result incusx.KitchenDeployResult, published, noPublish bool) string {
	lines := []string{
		fmt.Sprintf("Kitchen: machine %s in project %s of tenant %s (Incus project %s)", result.Machine, result.Project, result.Tenant, result.IncusProject),
		fmt.Sprintf("Launch Project: %s (Incus project %s)", result.LaunchPath, result.LaunchIncusProject),
		fmt.Sprintf("Credential: certificate %s, restricted to %s", shortFingerprint(result.Fingerprint), result.LaunchIncusProject),
		"Health: " + result.Health,
	}
	switch {
	case published:
		lines = append(lines, "Published: https://"+result.Hostname+" (Machine Tunnel)")
	case noPublish:
		lines = append(lines, fmt.Sprintf("Not published. To publish it later, run this command without --no-publish, or: sc tunnel publish %s:%s --port %d --hostname %s",
			result.Project, result.Machine, incusx.KitchenPort, result.Hostname))
	}
	if len(result.Changed) == 0 {
		lines = append(lines, "Nothing changed.")
	} else {
		lines = append(lines, "Changed: "+strings.Join(result.Changed, ", "))
	}
	return strings.Join(lines, "\n")
}

// findKitchens lists the Kitchens on this Incus remote, from the tenants'
// Kitchen records, narrowed to one install or one tenant when asked.
func findKitchens(config commandConfig, manager kitchenManager, prefixFlag, tenantName string) ([]incusx.KitchenRef, error) {
	all, err := manager.ListKitchens()
	if err != nil {
		return nil, err
	}
	prefix := ""
	if flag := strings.TrimSpace(prefixFlag); flag != "" {
		prefix = naming.NormalizeV2Prefix(flag)
	} else if envPrefixExplicit() {
		prefix = naming.NormalizeV2Prefix(config.adminConfig.IncusProjectPrefix)
	}
	tenantName = strings.ToLower(strings.TrimSpace(tenantName))
	var kitchens []incusx.KitchenRef
	for _, kitchen := range all {
		if (prefix == "" || kitchen.Prefix == prefix) && (tenantName == "" || kitchen.Tenant == tenantName) {
			kitchens = append(kitchens, kitchen)
		}
	}
	return kitchens, nil
}

func newAdminKitchenStatusCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var tenantName, prefix string
	command := &cobra.Command{
		Use:   "status",
		Short: "Show the install's Kitchen: its Machine, units, /healthz, hostname and the scope of its credential",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			manager := kitchenManagerFor(config)
			kitchens, err := findKitchens(config, manager, prefix, tenantName)
			if err != nil {
				return err
			}
			if len(kitchens) == 0 {
				return writeOutput(config.stdout, opts.output, "No Kitchen is deployed on this install.", []incusx.KitchenStatus{})
			}
			statuses := make([]incusx.KitchenStatus, 0, len(kitchens))
			var text []string
			for _, k := range kitchens {
				status, err := manager.KitchenStatus(cmd.Context(), k.Prefix, k.Tenant)
				if err != nil {
					return err
				}
				statuses = append(statuses, status)
				text = append(text, formatKitchenStatus(status))
			}
			return writeOutput(config.stdout, opts.output, strings.Join(text, "\n\n"), statuses)
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "show only this Shared Tenant's Kitchen")
	command.Flags().StringVar(&prefix, "prefix", "", "install to look at when several share this Incus remote")
	return command
}

func formatKitchenStatus(status incusx.KitchenStatus) string {
	lines := []string{
		fmt.Sprintf("Kitchen: %s/%s (tenant %s), %s, version %s", status.IncusProject, status.Machine, status.Tenant, strings.ToLower(status.State), orUnknown(status.BinaryVersion)),
		"Hostname: " + orUnknown(status.Hostname),
		"Launch Project: " + orUnknown(status.LaunchPath),
	}
	if status.SimulateGitHub {
		lines = append(lines, "GitHub: SIMULATED. Sign-in needs only the simulate token. DO NOT run this in production.")
	}
	units := make([]string, 0, len(status.Units))
	for unit, state := range status.Units {
		units = append(units, unit+" "+state)
	}
	sort.Strings(units)
	if len(units) > 0 {
		lines = append(lines, "Units: "+strings.Join(units, ", "))
	}
	switch {
	case status.Health != "":
		lines = append(lines, "Health: "+status.Health)
	case status.HealthError != "":
		lines = append(lines, "Health: FAILED: "+status.HealthError)
	}
	if len(status.TunnelHostnames) > 0 {
		lines = append(lines, "Machine Tunnel: "+strings.Join(status.TunnelHostnames, ", "))
	} else {
		lines = append(lines, "Machine Tunnel: none")
	}
	if len(status.CredentialProjects) > 0 {
		lines = append(lines, "Credential: restricted to "+strings.Join(status.CredentialProjects, ", "))
	} else {
		lines = append(lines, "Credential: not trusted")
	}
	return strings.Join(lines, "\n")
}

func newAdminKitchenDestroyCommand(config commandConfig) *cobra.Command {
	var tenantName, prefix string
	var yes bool
	command := &cobra.Command{
		Use:   "destroy",
		Short: "Remove the Kitchen's Machine and its credential; the Launch Project and its Boxes stay",
		Long: "Removes the Kitchen's certificate from the trust store, deletes its Machine with the Kitchen's " +
			"database, and removes the tenant's Kitchen record, with which its SSH key leaves the tenant's " +
			"Machines. The Launch Project, its Boxes and the services project stay. A Kitchen that still " +
			"publishes a Machine Tunnel is refused, and the refusal names the `sc tunnel unpublish` command " +
			"to run first. A destroy that stopped midway is finished by running it again.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			manager := kitchenManagerFor(config)
			kitchens, err := findKitchens(config, manager, prefix, tenantName)
			if err != nil {
				return err
			}
			switch len(kitchens) {
			case 0:
				return fmt.Errorf("no Kitchen is deployed on this install")
			case 1:
			default:
				names := make([]string, 0, len(kitchens))
				for _, k := range kitchens {
					names = append(names, k.IncusProject+"/"+k.Record.Machine)
				}
				return fmt.Errorf("this Incus remote has %d Kitchens (%s); pass --tenant, and --prefix when installs share the remote, to choose one", len(kitchens), strings.Join(names, ", "))
			}
			kitchen := kitchens[0]
			name := kitchen.IncusProject + "/" + kitchen.Record.Machine
			if !yes {
				ok, err := confirmMissingYes(config, fmt.Sprintf("Delete the Kitchen %s with its database?", name), "refusing to destroy the Kitchen without --yes")
				if err != nil {
					return err
				}
				if !ok {
					return fmt.Errorf("destroy canceled")
				}
			}
			if err := manager.DestroyKitchen(cmd.Context(), kitchen.Prefix, kitchen.Tenant); err != nil {
				return err
			}
			fmt.Fprintf(config.stdout, "Kitchen %s destroyed. Its Launch Project and Boxes were left in place.\n", name)
			return nil
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "Shared Tenant whose Kitchen to remove")
	command.Flags().StringVar(&prefix, "prefix", "", "install to act on when several share this Incus remote")
	command.Flags().BoolVar(&yes, "yes", false, "confirm the removal")
	return command
}
