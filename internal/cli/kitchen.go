package cli

import (
	"bufio"
	"context"
	"errors"
	"fmt"
	"net/url"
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

// kitchenBrainTokenEnv and kitchenSummaryModelKeyEnv carry the brain's token and
// the summary model's key without putting them on a command line.
const (
	kitchenBrainTokenEnv      = "SANDCASTLE_KITCHEN_BRAIN_TOKEN"
	kitchenSummaryModelKeyEnv = "SANDCASTLE_KITCHEN_SUMMARY_MODEL_KEY"
)

// kitchenOnePasswordTokenEnv carries the 1Password service account token. The
// token has no flag of its own: a flag value lands in the shell history.
const kitchenOnePasswordTokenEnv = "SANDCASTLE_KITCHEN_1PASSWORD_TOKEN"

// kitchenGHCRPullTokenEnv carries the classic token every Box pulls from
// ghcr.io with.
const kitchenGHCRPullTokenEnv = "SANDCASTLE_KITCHEN_GHCR_PULL_TOKEN"

// kitchenManager is the Incus side of the Kitchen's commands
// (incusx.TenantCreator in production; a fake in tests).
type kitchenManager interface {
	DeployKitchen(context.Context, incusx.KitchenDeployRequest) (incusx.KitchenDeployResult, error)
	InstallKitchenTunnel(ctx context.Context, project, instance, hostname, runToken string) error
	OpenKitchenPort(ctx context.Context, project, instance string, port int) (bool, error)
	KitchenStatus(ctx context.Context, installPrefix, tenant string) (incusx.KitchenStatus, error)
	DestroyKitchen(ctx context.Context, installPrefix, tenant string) error
	revokedKeyStripper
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
	command.AddCommand(newAdminKitchenAdmissionCommand(config, opts))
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
		githubURL, envFile                                            string
		unsetEnv                                                      []string
		publish, noPublish                                            bool
		archiveDays                                                   int
		herdrLinks                                                    bool
		gitCache                                                      bool
		launchDomain                                                  string
		ownGitHubApp                                                  bool
		brainURL, brainToken, brainTokenFile, brainPageURL            string
		summaryModelURL, summaryModelKey, summaryModelKeyFile         string
		summaryModel                                                  string
		cleanup                                                       string
		cleanupIdleDays, cleanupStoppedDays                           float64
		cleanupClosedDays, cleanupEveryHours                          float64
		boxToken, admission                                           string
		onePasswordVault, onePasswordTokenFile                        string
		noOnePassword                                                 bool
		ghcrPullTokenFile                                             string
		noGHCRPull                                                    bool
		fetchDeny                                                     []string
	)
	command := &cobra.Command{
		Use:   "deploy",
		Short: "Deploy the Kitchen as a Machine of a Shared Tenant, or converge an existing one",
		Long: "Creates the Launch Project and a services project in the Shared Tenant when they are missing, " +
			"creates the Kitchen's Machine, installs the Kitchen binary and sc, writes the environment file and " +
			"the units (web server, queue worker, scheduler), migrates, starts, and waits for /healthz. The " +
			"Kitchen gets a certificate of its own, restricted to the Launch Project, and an SSH key.\n\n" +
			"The Kitchen's hostname is reachable on the tailnet only: the deploy claims it for the Kitchen's " +
			"Machine, so its DNS record holds the tenant sidecar's private address and the sidecar serves it " +
			"with a Let's Encrypt certificate. That needs a Public DNS Zone covering the hostname, a Project " +
			"Domain on the Kitchen's project with sidecar routing, and `sc login` as a person with Tenant Access " +
			"to the Shared Tenant. Putting the Kitchen on the public internet is an explicit step: --publish " +
			"publishes the hostname through a Machine Tunnel instead. A Machine Tunnel an earlier deploy " +
			"published is kept until an operator removes it with `sc tunnel unpublish`. --no-publish leaves " +
			"the hostname alone.\n\n" +
			"Running the command again converges and changes nothing, and finishes a run that was interrupted. " +
			"A tenant has one Kitchen: a deploy that names another --project or --machine than the existing " +
			"Kitchen is refused, and so is a new --hostname while the old one is still published.\n\n" +
			"The Kitchen sets up its own GitHub App: without --github-client-id the command prints a one-time " +
			"setup link, valid for a day, until the Kitchen has its App. Open it in a browser, confirm on GitHub, " +
			"and install the App on the organization. Every run prints a new link and ends the one before. " +
			"--github-client-id with a client secret stays as an override for an App registered by hand. A run " +
			"that names neither a client nor --simulate-github-token keeps what the Kitchen was deployed with, so " +
			"an upgrade never ends sign-in; --own-github-app drops it and the Kitchen sets up its own App. The " +
			"secret is read from --github-client-secret-file or " + kitchenGitHubClientSecretEnv +
			", so it stays out of the shell history; --github-client-secret wins over the environment variable.\n\n" +
			"With --1password-vault and the token of a 1Password service account, the Kitchen also reads Repository " +
			"secrets from that vault: one item per repository, titled owner/repo. A value set in the Kitchen wins. " +
			"The token is read from --1password-token-file or " + kitchenOnePasswordTokenEnv + ", never from a flag " +
			"value. The deploy installs op on the Kitchen's Machine and refuses a token that sees another vault, or " +
			"not this one. It cannot check what the token may do in the vault: give the service account read access " +
			"to that vault and nothing more. A later run that names neither keeps them; --no-1password drops them.\n\n" +
			"With --ghcr-pull-token-file (or " + kitchenGHCRPullTokenEnv + "), every Box pulls from ghcr.io with " +
			"that token, through a Docker credential helper; a `docker login ghcr.io` on the Box wins over it. " +
			"GHCR refuses the GitHub App's token for an organization's private images. The token must be a " +
			"classic token whose only scope is read:packages; the deploy asks GitHub and refuses any other. " +
			"Everyone who can reach a Box can read it. A later run that names none keeps it; --no-ghcr-pull drops it.\n\n" +
			"--box-token launcher gives every Box its launcher's GitHub user token instead of the GitHub App's: " +
			"anyone who reaches the Box acts on GitHub as the launcher, for up to 8 hours. A later run that names " +
			"no --box-token keeps the mode; --box-token app goes back to the App's token.\n\n" +
			"--admission network lets in everyone who reaches the Kitchen, with any GitHub account, and GitHub " +
			"decides each repository: a Box launches for any repository the person can read, of any owner, and " +
			"--github-org becomes optional (the default owner of a short reference such as repo#12). The tailnet " +
			"is then the admission, so the deploy refuses --admission network with --publish, and while the " +
			"Kitchen's Machine records a Machine Tunnel; the refusal names the `sc tunnel unpublish` command. A " +
			"later run that names no --admission keeps it; --admission organization goes back to the members of " +
			"--github-org.\n\n" +
			"--env-file adds settings this command has no flag for, such as the model proxy. A later run keeps " +
			"them without the file; a line of a new --env-file replaces the kept one of the same name, and " +
			"--unset-env KEY (repeatable) removes one. The command prints the names of the extra settings it kept, " +
			"set and removed, never their values.\n\n" +
			"Every Tenant Member of the Shared Tenant can reach the Kitchen's Machine as root, and with it " +
			"everything the Kitchen holds. See the Kitchen section of docs/usage.html.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx := cmd.Context()
			reach, err := kitchenReachFrom(publish, noPublish)
			if err != nil {
				return err
			}
			simulate := strings.TrimSpace(simulateGitHubToken) != ""
			secret, err := kitchenClientSecret(githubClientSecret, githubClientSecretFile)
			if err != nil {
				return err
			}
			extra, err := kitchenExtraEnv(envFile)
			if err != nil {
				return err
			}
			denied, err := incusx.ParseKitchenFetchDeny(fetchDeny)
			if err != nil {
				return fmt.Errorf("--fetch-deny: %w", err)
			}
			if err := incusx.ValidateKitchenUnsetEnv(unsetEnv, extra); err != nil {
				return err
			}
			if githubURL = strings.TrimSpace(githubURL); githubURL != "" {
				if address, err := url.Parse(githubURL); err != nil || (address.Scheme != "https" && address.Scheme != "http") || address.Host == "" {
					return fmt.Errorf("--github-url %q is not an http or https URL", githubURL)
				}
			}
			in := bufio.NewReader(config.stdin)
			hostname = promptIfBlank(config.stdout, in, hostname, "Kitchen hostname (e.g. kitchen.example.com)")
			tenantName = promptIfBlank(config.stdout, in, tenantName, "Shared Tenant")
			admission = strings.ToLower(strings.TrimSpace(admission))
			if admission != "" && !slices.Contains(incusx.KitchenAdmissions, admission) {
				return fmt.Errorf("--admission must be organization or network, got %q", admission)
			}
			if admission == "network" && reach == kitchenOnInternet {
				return fmt.Errorf("--admission network lets in everyone who reaches the Kitchen, so the Kitchen stays on the tailnet: deploy it without --publish")
			}
			required := []struct{ label, value string }{{"hostname", hostname}, {"tenant", tenantName}}
			if admission != "network" {
				githubOrg = promptIfBlank(config.stdout, in, githubOrg, "GitHub organization of the Launch Project")
				required = append(required, struct{ label, value string }{"github-org", githubOrg})
			}
			admins = promptIfBlank(config.stdout, in, admins, "Kitchen admins (GitHub logins, comma-separated)")
			required = append(required, struct{ label, value string }{"admins", admins})
			if !simulate && (strings.TrimSpace(githubClientID) == "") != (strings.TrimSpace(secret) == "") {
				return fmt.Errorf("the GitHub App's client id and client secret go together: give both for an App registered by hand, or neither and the Kitchen sets up its own")
			}
			if ownGitHubApp && (simulate || strings.TrimSpace(githubClientID) != "" || strings.TrimSpace(secret) != "") {
				return fmt.Errorf("--own-github-app drops the client and the simulate token an earlier deploy gave: give it without them")
			}
			for _, r := range required {
				if strings.TrimSpace(r.value) == "" {
					return fmt.Errorf("%s is required", r.label)
				}
			}
			if archiveDays < 0 {
				return fmt.Errorf("--archive-days must be 0 (keep every archive for good) or more, got %d", archiveDays)
			}
			brain, err := kitchenBrainSettings(brainURL, brainToken, brainTokenFile, summaryModelURL, summaryModelKey, summaryModelKeyFile)
			if err != nil {
				return err
			}
			onePasswordToken, err := kitchenSecret("1password-token", "", onePasswordTokenFile, kitchenOnePasswordTokenEnv)
			if err != nil {
				return err
			}
			onePassword := incusx.KitchenSettings{
				OnePasswordVault: strings.TrimSpace(onePasswordVault),
				OnePasswordToken: onePasswordToken,
				NoOnePassword:    noOnePassword,
			}
			if err := incusx.ValidateKitchenOnePassword(onePassword); err != nil {
				return err
			}
			ghcrPullToken, err := kitchenSecret("ghcr-pull-token", "", ghcrPullTokenFile, kitchenGHCRPullTokenEnv)
			if err != nil {
				return err
			}
			var ghcrPullUser string
			switch {
			case noGHCRPull && ghcrPullToken != "":
				return fmt.Errorf("--no-ghcr-pull drops the pull token: give it without --ghcr-pull-token-file and without %s", kitchenGHCRPullTokenEnv)
			case ghcrPullToken != "":
				if ghcrPullUser, err = checkGHCRPullToken(ctx, ghcrPullToken); err != nil {
					return err
				}
			}
			cleanup = strings.ToLower(strings.TrimSpace(cleanup))
			if !slices.Contains(incusx.KitchenCleanupModes, cleanup) {
				return fmt.Errorf("--cleanup must be off, report or act, got %q", cleanup)
			}
			boxToken = strings.ToLower(strings.TrimSpace(boxToken))
			if boxToken != "" && !slices.Contains(incusx.KitchenBoxTokenModes, boxToken) {
				return fmt.Errorf("--box-token must be app or launcher, got %q", boxToken)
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
			if launchDomain, err = kitchenLaunchDomain(launchDomain); err != nil {
				return err
			}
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
			domainClient, err := kitchenLaunchDomainClient(config, tenantName, launchDomain)
			if err != nil {
				return err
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
					HerdrLinks:          herdrLinks,
					NoGitCache:          !gitCache,
					FetchDeny:           denied,
					OwnGitHubApp:        ownGitHubApp,
					BrainURL:            brain.BrainURL,
					BrainToken:          brain.BrainToken,
					BrainPageURL:        brainPageURL,
					SummaryModelURL:     brain.SummaryModelURL,
					SummaryModelKey:     brain.SummaryModelKey,
					SummaryModel:        summaryModel,
					Cleanup:             cleanup,
					CleanupIdleDays:     cleanupIdleDays,
					CleanupStoppedDays:  cleanupStoppedDays,
					CleanupClosedDays:   cleanupClosedDays,
					CleanupEveryHours:   cleanupEveryHours,
					BoxToken:            boxToken,
					Admission:           admission,
					GitHubURL:           githubURL,
					OnePasswordVault:    onePassword.OnePasswordVault,
					OnePasswordToken:    onePassword.OnePasswordToken,
					NoOnePassword:       onePassword.NoOnePassword,
					GHCRPullUser:        ghcrPullUser,
					GHCRPullToken:       ghcrPullToken,
					NoGHCRPull:          noGHCRPull,
					Extra:               extra,
					UnsetExtra:          unsetEnv,
				},
				Binaries:       kitchenBinarySource(ctx, config, kitchenBinaryPath, scBinaryPath),
				OnePasswordCLI: kitchenOnePasswordCLISource(ctx, config),
				Publish:        reach == kitchenOnInternet,
			})
			if err != nil {
				return err
			}
			if len(result.CreatedProjects) > 0 {
				extendKitchenTenantMembers(ctx, config, result.Tenant)
			}
			reached, err := reachKitchen(ctx, config, manager, &result, reach)
			if err != nil {
				return fmt.Errorf("the Kitchen is deployed and answers /healthz, but https://%s does not reach it: %w", result.Hostname, err)
			}
			if err := claimKitchenLaunchDomain(ctx, domainClient, &result, launchDomain); err != nil {
				return fmt.Errorf("the Kitchen is deployed and answers /healthz, but its Launch Project did not claim %s: %w", launchDomain, err)
			}
			if err := routeKitchenLaunchProjectViaSidecar(ctx, domainClient, config.stderr, &result, launchDomain); err != nil {
				// The deploy and the claim went through: what they changed is written before the error.
				written := writeOutput(config.stdout, opts.output, formatKitchenDeploy(result, reached), result)
				return errors.Join(fmt.Errorf("the Kitchen is deployed and its Launch Project holds %s, but it does not route through the tenant sidecar, so Box links do not resolve (retry with `sc project routing %s sidecar`): %w", launchDomain, result.LaunchProject, err), written)
			}
			return writeOutput(config.stdout, opts.output, formatKitchenDeploy(result, reached)+formatKitchenLaunchDomain(launchDomain), result)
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
	flags.StringVar(&githubClientID, "github-client-id", "", "client id of a GitHub App registered by hand, with its client secret (default: the Kitchen sets up its own App and this command prints the setup link)")
	flags.StringVar(&githubClientSecret, "github-client-secret", "", "client secret of the GitHub App registered by hand (prefer --github-client-secret-file or "+kitchenGitHubClientSecretEnv+")")
	flags.StringVar(&githubClientSecretFile, "github-client-secret-file", "", "read the GitHub App's client secret from this file")
	flags.BoolVar(&ownGitHubApp, "own-github-app", false, "drop the GitHub client or the simulate token an earlier deploy gave: the Kitchen sets up its own App")
	flags.StringVar(&admins, "admins", "", "comma-separated GitHub logins of the Kitchen admins; prompted if empty")
	flags.StringVar(&simulateGitHubToken, "simulate-github-token", "", "DEV ONLY: the Kitchen fabricates GitHub sign-ins gated by this shared secret, and needs no GitHub App")
	flags.StringVar(&boxImage, "box-image", incusx.KitchenDefaultBoxImage, "image alias a Box is launched from")
	flags.IntVar(&archiveDays, "archive-days", incusx.KitchenDefaultArchiveDays, "days the Kitchen keeps the archive of a deleted Box's agent sessions; 0 keeps every archive for good")
	flags.StringVar(&brainURL, "brain-url", "", "base URL of the brain that gets a summary of each deleted Box's sessions (MCP at <url>/mcp); summaries are off unless the brain and the summary model are both given")
	flags.StringVar(&brainToken, "brain-token", "", "the brain's bearer token (prefer --brain-token-file or "+kitchenBrainTokenEnv+")")
	flags.StringVar(&brainTokenFile, "brain-token-file", "", "read the brain's token from this file")
	flags.StringVar(&brainPageURL, "brain-page-url", "", "where a person reads a brain page: the page's slug is appended to make the archive's link (default: the archive shows the slug)")
	flags.StringVar(&summaryModelURL, "summary-model-url", "", "base URL of the model provider that writes the summaries (Anthropic Messages API at <url>/v1/messages)")
	flags.StringVar(&summaryModelKey, "summary-model-key", "", "the summary model's API key (prefer --summary-model-key-file or "+kitchenSummaryModelKeyEnv+")")
	flags.StringVar(&summaryModelKeyFile, "summary-model-key-file", "", "read the summary model's API key from this file")
	flags.StringVar(&summaryModel, "summary-model", incusx.KitchenDefaultSummaryModel, "the model that writes the summaries")
	flags.StringVar(&cleanup, "cleanup", incusx.KitchenDefaultCleanup, "the mode Cleanup of idle Boxes starts in: off, report (decide and note, change nothing) or act (stop and delete); the mode a Kitchen admin sets in the Kitchen wins over it")
	flags.Float64Var(&cleanupIdleDays, "cleanup-idle-days", incusx.KitchenDefaultCleanupIdleDays, "days a running Box may go unused before Cleanup stops it; a fraction is allowed")
	flags.Float64Var(&cleanupStoppedDays, "cleanup-stopped-days", incusx.KitchenDefaultCleanupStoppedDays, "days a stopped Box with all work pushed stays before Cleanup archives and deletes it")
	flags.Float64Var(&cleanupClosedDays, "cleanup-closed-days", incusx.KitchenDefaultCleanupClosedDays, "the same wait when the Box's issue or pull request is closed or merged")
	flags.Float64Var(&cleanupEveryHours, "cleanup-every-hours", incusx.KitchenDefaultCleanupEveryHours, "hours between two scheduled runs of Cleanup")
	flags.StringVar(&boxToken, "box-token", "", "the GitHub token a Box gets: app (the Kitchen's GitHub App) or launcher (the launcher's own GitHub user token; anyone who reaches the Box acts as the launcher for up to 8 hours); default app, and a run that names none keeps what the Kitchen has")
	flags.StringVar(&admission, "admission", "", "who the Kitchen lets in: organization (the active members of --github-org) or network (everyone who reaches it on the tailnet, with any GitHub account; refused with --publish or a kept Machine Tunnel); default organization, and a run that names none keeps what the Kitchen has")
	flags.StringVar(&onePasswordVault, "1password-vault", "", "1Password vault the Kitchen also reads Repository secrets from, one item per repository titled owner/repo; needs the service account's token from --1password-token-file or "+kitchenOnePasswordTokenEnv)
	flags.StringVar(&onePasswordTokenFile, "1password-token-file", "", "read the 1Password service account token from this file; the account needs read access to the vault and nothing more")
	flags.StringVar(&ghcrPullTokenFile, "ghcr-pull-token-file", "", "read the token every Box pulls from ghcr.io with from this file: a classic GitHub token whose only scope is read:packages")
	flags.BoolVar(&noGHCRPull, "no-ghcr-pull", false, "drop the ghcr.io pull token an earlier deploy gave (a run that names none keeps it)")
	flags.BoolVar(&noOnePassword, "no-1password", false, "stop reading 1Password: drop the vault and the token an earlier deploy gave (a run that names neither keeps them)")
	flags.StringVar(&kitchenBinaryPath, "kitchen-binary", "", "local Kitchen binary to install (default: the release asset of this version, verified against checksums.txt)")
	flags.StringVar(&scBinaryPath, "sc-binary", "", "local sandcastle binary to install as sc (default: this binary when it runs on Linux with the Machine's architecture, else the release asset)")
	flags.StringVar(&incusAddress, "incus-address", "", "where sc on the Kitchen's Machine reaches the host's Incus API (default: https://<tenant gateway>:<host port>)")
	flags.StringVar(&authHostnameIn, "auth-hostname", "", "the install's Auth Hostname (default: the one this CLI is logged in to)")
	flags.StringVar(&githubURL, "github-url", "", "GitHub's web address when it is not github.com: a GitHub Enterprise Server (written as GITHUB_URL)")
	flags.StringVar(&envFile, "env-file", "", "file of KEY=value lines for Kitchen settings this command has no flag for, such as KITCHEN_PROXY_URL; added to the environment file, replacing a kept line of the same name (a later run without it keeps them)")
	flags.StringArrayVar(&unsetEnv, "unset-env", nil, "remove this extra setting, kept from an earlier --env-file, from the environment file; repeatable")
	flags.StringSliceVar(&fetchDeny, "fetch-deny", nil, "further public IP addresses of the Incus host or the Kitchen that the Kitchen's web fetch refuses, comma-separated or repeated; naming any REPLACES the ones an earlier deploy was given, so name all of them (the only way to remove one). The deploy adds the ones the Incus server and the remote's hostname report; a run that names none keeps the list")
	flags.BoolVar(&publish, "publish", false, "publish the Kitchen's hostname on the public internet through a Machine Tunnel (default: reachable on the tailnet only)")
	flags.BoolVar(&noPublish, "no-publish", false, "leave the Kitchen's hostname alone: neither the tailnet name nor a Machine Tunnel")
	flags.BoolVar(&herdrLinks, "herdr-links", false, "show a link on each running Box that adds it to herdr, and serve the herdr-add handler")
	flags.BoolVar(&gitCache, "git-cache", true, "let Boxes clone from bare mirrors on the Launch Project's /workspace volume, which every Box of the project can read; --git-cache=false turns it off")
	flags.StringVar(&launchDomain, "launch-domain", "", "Project Domain the Launch Project claims, so each Box gets the public hostname <box>.<domain> (needs a Public DNS Zone covering it and `sc login`)")
	return command
}

// kitchenExtraEnv reads --env-file: KEY=value lines for settings the deploy
// has no flag for. A value is taken as written, to the end of the line. A
// line it refuses is named by its number, never its content: a token pasted
// on a line of its own would otherwise reach the output.
func kitchenExtraEnv(path string) ([]incusx.KitchenEnvLine, error) {
	if path = strings.TrimSpace(path); path == "" {
		return nil, nil
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read the env file: %w", err)
	}
	var extra []incusx.KitchenEnvLine
	for number, line := range strings.Split(string(data), "\n") {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		// systemd logs a value that is not UTF-8 to the journal.
		if len(line) > incusx.KitchenEnvMaxLine || !incusx.IsKitchenEnvText(line) {
			return nil, fmt.Errorf("%s line %d is not text systemd reads (invalid UTF-8, a noncharacter, a NUL, or longer than 64 KiB)", path, number+1)
		}
		key, value, ok := strings.Cut(line, "=")
		if key = strings.TrimSpace(key); !ok || !incusx.IsKitchenEnvName(key) {
			return nil, fmt.Errorf("%s line %d is not KEY=value with a setting name of capital letters, digits and _", path, number+1)
		}
		if value = strings.TrimSpace(value); incusx.IsKitchenEnvPadding(value) {
			return nil, fmt.Errorf("%s line %d has a value of nothing but \"=\", as a padded token pasted on a line of its own has", path, number+1)
		}
		extra = append(extra, incusx.KitchenEnvLine{Key: key, Value: value})
	}
	if err := incusx.ValidateKitchenExtraEnv(extra); err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	return extra, nil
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

// kitchenSecret resolves an optional secret as kitchenClientSecret does: the
// file, the flag, then the environment variable env.
func kitchenSecret(flagName, flagValue, file, env string) (string, error) {
	if file = strings.TrimSpace(file); file != "" {
		if strings.TrimSpace(flagValue) != "" {
			return "", fmt.Errorf("use either --%s or --%s-file, not both", flagName, flagName)
		}
		data, err := os.ReadFile(file)
		if err != nil {
			return "", fmt.Errorf("read --%s-file: %w", flagName, err)
		}
		if value := strings.TrimSpace(string(data)); value != "" {
			return value, nil
		}
		return "", fmt.Errorf("--%s-file %s is empty", flagName, file)
	}
	if value := strings.TrimSpace(flagValue); value != "" {
		return value, nil
	}
	return strings.TrimSpace(os.Getenv(env)), nil
}

// kitchenBrainSettings resolves the brain summaries' settings. Summaries need
// all four of the brain's URL and token and the model's URL and key; a deploy
// that names some of them and not the others is refused rather than left off
// in silence.
func kitchenBrainSettings(brainURL, brainToken, brainTokenFile, modelURL, modelKey, modelKeyFile string) (incusx.KitchenSettings, error) {
	token, err := kitchenSecret("brain-token", brainToken, brainTokenFile, kitchenBrainTokenEnv)
	if err != nil {
		return incusx.KitchenSettings{}, err
	}
	key, err := kitchenSecret("summary-model-key", modelKey, modelKeyFile, kitchenSummaryModelKeyEnv)
	if err != nil {
		return incusx.KitchenSettings{}, err
	}
	settings := incusx.KitchenSettings{
		BrainURL:        strings.TrimSpace(brainURL),
		BrainToken:      token,
		SummaryModelURL: strings.TrimSpace(modelURL),
		SummaryModelKey: key,
	}
	var given, missing []string
	for _, setting := range []struct{ name, value string }{
		{"--brain-url", settings.BrainURL},
		{"the brain token", settings.BrainToken},
		{"--summary-model-url", settings.SummaryModelURL},
		{"the summary model key", settings.SummaryModelKey},
	} {
		if setting.value == "" {
			missing = append(missing, setting.name)
		} else {
			given = append(given, setting.name)
		}
	}
	if len(given) > 0 && len(missing) > 0 {
		return incusx.KitchenSettings{}, fmt.Errorf("brain summaries need --brain-url, a brain token, --summary-model-url and a summary model key; missing %s", strings.Join(missing, ", "))
	}
	return settings, nil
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

// kitchenOnePasswordCLISource answers the pinned op for the Machine's
// architecture, from 1Password's download and checked against its pinned sum.
// The deploy asks for it only when the Kitchen reads 1Password.
func kitchenOnePasswordCLISource(ctx context.Context, config commandConfig) func(string) ([]byte, error) {
	return func(arch string) ([]byte, error) {
		fmt.Fprintf(config.stdout, "Downloading op %s, the 1Password CLI, for linux/%s...\n", update.OnePasswordCLIVersion, arch)
		return (&update.Checker{}).FetchOnePasswordCLI(ctx, arch)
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

// kitchenSecretLeftoverLines is what a deploy and an update print about the
// repository secrets that wait for an operator: the Kitchen's own listing,
// under one line that says what it is. Nothing when none waits.
func kitchenSecretLeftoverLines(listing []string) []string {
	if len(listing) == 0 {
		return nil
	}
	lines := []string{
		"Repository secrets from before the Kitchen stored GitHub's repository id are with no repository.",
		"  No page shows them and no Box gets them until an operator places them. Nothing was placed.",
		"  The commands below run on the Kitchen's Machine (`kitchen secrets:leftovers` prints this again):",
	}
	for _, line := range listing {
		lines = append(lines, "  "+line)
	}
	return lines
}

func formatKitchenDeploy(result incusx.KitchenDeployResult, reached kitchenReached) string {
	lines := []string{
		fmt.Sprintf("Kitchen: machine %s in project %s of tenant %s (Incus project %s)", result.Machine, result.Project, result.Tenant, result.IncusProject),
		fmt.Sprintf("Launch Project: %s (Incus project %s)", result.LaunchPath, result.LaunchIncusProject),
		fmt.Sprintf("Credential: certificate %s, restricted to %s", shortFingerprint(result.Fingerprint), result.LaunchIncusProject),
		"Health: " + result.Health,
	}
	lines = append(lines, formatKitchenReach(result, reached))
	for _, names := range []struct {
		what  string
		names []string
	}{
		{"kept", result.ExtraEnv.Kept},
		{"set by --env-file", result.ExtraEnv.Added},
		{"removed by --unset-env", result.ExtraEnv.Removed},
	} {
		if len(names.names) > 0 {
			lines = append(lines, "Extra settings "+names.what+": "+strings.Join(names.names, ", "))
		}
	}
	// The extra settings come first, so a run that changes nothing still
	// ends with "Nothing changed.".
	if len(result.Changed) == 0 {
		lines = append(lines, "Nothing changed.")
	} else {
		lines = append(lines, "Changed: "+strings.Join(result.Changed, ", "))
	}
	if result.OnePasswordVault != "" {
		how := "kept from the earlier deploy; --no-1password drops it"
		if result.OnePasswordVaultChecked {
			how = "the token sees this vault and no other"
		}
		lines = append(lines,
			fmt.Sprintf("1Password: the Kitchen reads Repository secrets from vault %q (%s).", result.OnePasswordVault, how),
			"  The deploy did not check what the token may do in the vault: op cannot say that for a token.",
			"  Give its service account read access to this vault and nothing more. Every Tenant Member of "+result.Tenant+" can read the token.")
	}
	if result.Admission == "network" {
		lines = append(lines, "Admission: network. Everyone who reaches the Kitchen signs in with any GitHub account, and GitHub decides each repository.")
	}
	if result.GHCRPullUser != "" {
		how := "the token's only scope is read:packages"
		if result.GHCRPullKept {
			how = "kept from the earlier deploy; --no-ghcr-pull drops it"
		}
		lines = append(lines,
			fmt.Sprintf("ghcr.io: every Box pulls with the token of %s (%s).", result.GHCRPullUser, how),
			"  It reads every package "+result.GHCRPullUser+" can read. Everyone who can reach a Box can read the token.")
	}
	if result.GitHubAppSetupURL != "" {
		lines = append(lines,
			"GitHub App: not set up yet. Open this link once, within a day, to create the Kitchen's GitHub App:",
			"  "+result.GitHubAppSetupURL,
			"  It is the only way in until then, so keep it to yourself. This command prints a new one each time it runs.")
	}
	if result.GitHubAppMissing {
		lines = append(lines,
			"WARNING: this Kitchen has no GitHub App of its own, so it launches no Box.",
			"  It signs people in with the GitHub client given at deploy. A Box gets its GitHub token from the",
			"  Kitchen's own GitHub App and never a person's, so a launch is refused until the App exists.",
			"  A Kitchen admin signs in and sets the App up at https://"+result.Hostname+"/setup/github-app")
	}
	lines = append(lines, kitchenSecretLeftoverLines(result.RepositorySecrets)...)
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
	if status.Admission != "" {
		lines = append(lines, "Admission: "+status.Admission)
	}
	if status.Admission == "network" && len(status.TunnelHostnames) > 0 {
		lines = append(lines, "WARNING: this Kitchen lets in everyone who reaches it, and a Machine Tunnel puts it on the public internet, so every GitHub account can sign in. Remove the tunnel with `sc tunnel unpublish`, or deploy with --admission organization.")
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
			"database, and removes the tenant's Kitchen record. Its SSH key leaves the published key file " +
			"and is then removed from ~/.ssh/authorized_keys on every running Machine of the tenant, which " +
			"are listed; `sc-adm tenant keys-migrate` cleans a Machine that was stopped. The Launch Project, its Boxes and the services project stay. A Kitchen that still " +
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
			return stripRevokedKeys(cmd.Context(), config, nil, manager, kitchen.Prefix, kitchen.Tenant)
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "Shared Tenant whose Kitchen to remove")
	command.Flags().StringVar(&prefix, "prefix", "", "install to act on when several share this Incus remote")
	command.Flags().BoolVar(&yes, "yes", false, "confirm the removal")
	return command
}
