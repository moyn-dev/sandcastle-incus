package cli

import (
	"bufio"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/update"
)

// registryManager is the Incus side of `sc-adm registry` (ADR-0041).
type registryManager interface {
	DeployRegistry(context.Context, incusx.RegistryDeployRequest) (incusx.RegistryDeployResult, error)
	OpenRegistryPort(ctx context.Context, project, instance string) (bool, error)
	RegistryStatus(ctx context.Context, installPrefix, tenant string) (incusx.RegistryStatus, error)
	DestroyRegistry(ctx context.Context, installPrefix, tenant string, deleteData bool) error
	ListRegistries() ([]incusx.RegistryRef, error)
}

func registryManagerFor(config commandConfig) registryManager {
	if config.registry != nil {
		return config.registry
	}
	return config.tenantCreator
}

// RegistryCredential is the operator's push credential. It lives only in the
// operator's config directory, mode 0600; the registry's Machine holds its
// bcrypt hash and nothing hands it to a Machine, Box or build worker.
type RegistryCredential struct {
	Registry string `json:"registry"`
	Username string `json:"username"`
	Password string `json:"password"`
}

// registryCredentialPath is where the push credential of an install's
// registry is kept: ~/.config/sandcastle/registry/<prefix>-<tenant>.json.
func registryCredentialPath(prefix, tenant string) string {
	return filepath.Join(scconfig.DefaultConfigDir(), "registry", naming.NormalizeV2Prefix(prefix)+"-"+tenant+".json")
}

// loadRegistryCredential reads the credential, or makes a new one when there
// is none or rotate is set. The file is written before the deploy, so a
// deploy that fails later still has the password its hash was made from.
func loadRegistryCredential(path, registry string, rotate bool) (cred RegistryCredential, created bool, err error) {
	if !rotate {
		data, err := os.ReadFile(path)
		switch {
		case err == nil:
			if err := json.Unmarshal(data, &cred); err != nil || cred.Password == "" {
				return RegistryCredential{}, false, fmt.Errorf("the push credential %s is not readable; move it away and deploy again, or deploy with --rotate-credential", path)
			}
			if cred.Registry != registry {
				cred.Registry = registry
				return cred, false, writeRegistryCredential(path, cred)
			}
			return cred, false, nil
		case !errors.Is(err, fs.ErrNotExist):
			return RegistryCredential{}, false, fmt.Errorf("read the push credential: %w", err)
		}
	}
	secret := make([]byte, 32)
	if _, err := rand.Read(secret); err != nil {
		return RegistryCredential{}, false, err
	}
	cred = RegistryCredential{Registry: registry, Username: incusx.RegistryPushUser, Password: hex.EncodeToString(secret)}
	return cred, true, writeRegistryCredential(path, cred)
}

func writeRegistryCredential(path string, cred RegistryCredential) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	data, _ := json.MarshalIndent(cred, "", "  ")
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, append(data, '\n'), 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}

func newAdminRegistryCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "registry",
		Short: "Run the install's private OCI registry, on the tailnet only (ADR-0041)",
		Long: "The install's OCI registry is zot on a Machine of a Shared Tenant's services project. It is opt-in: " +
			"nothing runs until `sc-adm registry deploy`. Anyone who reaches it may pull, and only the tailnet and the " +
			"tenant's Machines reach it; pushing needs the operator's push credential, which this command keeps in " +
			"~/.config/sandcastle/registry/ and gives to no Machine. A pushed tag is never moved to another manifest.",
	}
	command.AddCommand(newAdminRegistryDeployCommand(config, opts))
	command.AddCommand(newAdminRegistryStatusCommand(config, opts))
	command.AddCommand(newAdminRegistryLoginCommand(config))
	command.AddCommand(newAdminRegistryDestroyCommand(config))
	return command
}

func newAdminRegistryDeployCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var hostname, tenantName, servicesProject, machine, machineImage, zotBinaryPath string
	var rotate, noHostname bool
	command := &cobra.Command{
		Use:   "deploy",
		Short: "Deploy the install's OCI registry as a Machine of a Shared Tenant, or converge it",
		Long: "Creates the services project when it is missing, a custom volume for the images, and the registry's " +
			"Machine; installs zot " + update.ZotVersion + " (checked against its pinned SHA-256), its configuration and its unit; " +
			"and waits for zot to answer. zot listens on the Machine's loopback only.\n\n" +
			"The hostname is reachable on the tailnet only: the deploy claims it for the registry's Machine, so its " +
			"DNS record holds the tenant sidecar's private address and the sidecar serves it with the project's " +
			"Let's Encrypt certificate, which Docker and every Machine trust. That needs a Public DNS Zone covering " +
			"the hostname, a Project Domain on the project with sidecar routing, and `sc login` as a person with " +
			"Tenant Access. There is no public route, tunnel or listener, and no flag for one. --no-hostname leaves " +
			"the hostname alone.\n\n" +
			"The first deploy makes the push credential and keeps it in ~/.config/sandcastle/registry/<prefix>-<tenant>.json, " +
			"mode 0600; the Machine gets only its bcrypt hash. --rotate-credential makes a new one. `sc-adm registry login` " +
			"hands it to `docker login`.\n\n" +
			"An install has one registry: a deploy for another tenant, project or Machine is refused while one exists. " +
			"Running the command again converges and changes nothing.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx := cmd.Context()
			in := bufio.NewReader(config.stdin)
			hostname = promptIfBlank(config.stdout, in, hostname, "Registry hostname (e.g. registry.example.com)")
			tenantName = strings.ToLower(strings.TrimSpace(promptIfBlank(config.stdout, in, tenantName, "Shared Tenant")))
			if strings.TrimSpace(hostname) == "" || tenantName == "" {
				return fmt.Errorf("--hostname and --tenant are required")
			}
			config, err := detectAdminPrefix(ctx, config, tenantName)
			if err != nil {
				return err
			}
			var hostnames kitchenHostnameClient
			if !noHostname {
				// Resolved before anything is made, so a missing login stops here.
				if hostnames, err = kitchenHostnames(config, tenantName); err != nil {
					return fmt.Errorf("%w (or pass --no-hostname)", err)
				}
			}
			address := strings.ToLower(strings.TrimSuffix(strings.TrimSpace(hostname), "."))
			credPath := registryCredentialPath(config.adminConfig.IncusProjectPrefix, tenantName)
			cred, created, err := loadRegistryCredential(credPath, address, rotate)
			if err != nil {
				return err
			}
			manager := registryManagerFor(config)
			result, err := manager.DeployRegistry(ctx, incusx.RegistryDeployRequest{
				InstallPrefix:   config.adminConfig.IncusProjectPrefix,
				Tenant:          tenantName,
				ServicesProject: servicesProject,
				Machine:         machine,
				MachineImage:    machineImage,
				Hostname:        hostname,
				PushPassword:    cred.Password,
				Zot:             registryZotSource(ctx, config, zotBinaryPath),
				ZotVersion:      registryZotVersion(zotBinaryPath),
			})
			if err != nil {
				return err
			}
			if created {
				result.Changed = append(result.Changed, "push credential "+credPath)
			}
			if !noHostname {
				if err := claimRegistryOnTailnet(ctx, hostnames, manager, &result); err != nil {
					return fmt.Errorf("the registry is deployed and zot answers, but https://%s does not reach it: %w", result.Hostname, err)
				}
			}
			return writeOutput(config.stdout, opts.output, formatRegistryDeploy(result, credPath, noHostname), registryDeployOutput{result, credPath})
		},
	}
	flags := command.Flags()
	flags.StringVar(&hostname, "hostname", "", "the registry's hostname, served on the tailnet only; prompted if empty")
	flags.StringVar(&tenantName, "tenant", "", "Shared Tenant that holds the registry; prompted if empty")
	flags.StringVar(&servicesProject, "project", incusx.RegistryDefaultServicesProject, "project of the Shared Tenant the registry's Machine lives in (created if missing)")
	flags.StringVar(&machine, "machine", incusx.RegistryDefaultMachine, "name of the registry's Machine")
	flags.StringVar(&machineImage, "machine-image", incusx.RegistryDefaultMachineImage, "image the registry's Machine is created from")
	flags.StringVar(&zotBinaryPath, "zot-binary", "", "local zot binary to install (default: zot "+update.ZotVersion+"'s minimal release binary, checked against its pinned SHA-256)")
	flags.BoolVar(&rotate, "rotate-credential", false, "make a new push credential; the old one stops working")
	flags.BoolVar(&noHostname, "no-hostname", false, "leave the hostname alone: the registry is then reachable by no name")
	return command
}

type registryDeployOutput struct {
	incusx.RegistryDeployResult
	CredentialFile string `json:"credentialFile"`
}

func registryZotVersion(path string) string {
	if strings.TrimSpace(path) != "" {
		return "local"
	}
	return update.ZotVersion
}

func registryZotSource(ctx context.Context, config commandConfig, path string) func(string) ([]byte, error) {
	return func(arch string) ([]byte, error) {
		if path = strings.TrimSpace(path); path != "" {
			return os.ReadFile(path)
		}
		fmt.Fprintf(config.stderr, "Downloading zot %s for linux/%s...\n", update.ZotVersion, arch)
		return (&update.Checker{}).FetchZot(ctx, arch)
	}
}

// claimRegistryOnTailnet claims the hostname for the registry's Machine and
// opens zot's port to its forwarder, as the Kitchen's deploy does.
func claimRegistryOnTailnet(ctx context.Context, client kitchenHostnameClient, manager registryManager, result *incusx.RegistryDeployResult) error {
	routing, err := client.GetProjectRouting(ctx, result.Project)
	if err != nil {
		return err
	}
	if routing.Domain == "" || routing.Routing == authapp.RoutingMachine {
		return fmt.Errorf("the tenant sidecar serves the registry's hostname only when project %s has a Project Domain and routes through the sidecar; run `sc project set-domain %s <domain>` and `sc project routing %s sidecar`, then this command again",
			result.Project, result.Project, result.Project)
	}
	port := incusx.RegistryPort
	claimed, err := client.AddMachineHostname(ctx, authapp.MachineHostnameRequest{Tenant: result.Tenant, Hostname: result.Hostname, Port: &port}, result.Project, result.Machine)
	if err != nil {
		return err
	}
	opened, err := manager.OpenRegistryPort(ctx, result.IncusProject, result.Machine)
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

func formatRegistryDeploy(result incusx.RegistryDeployResult, credPath string, noHostname bool) string {
	lines := []string{
		fmt.Sprintf("Registry: machine %s in project %s of tenant %s (Incus project %s), zot %s", result.Machine, result.Project, result.Tenant, result.IncusProject, result.ZotVersion),
		"Storage: volume " + result.Volume + " (kept by `sc-adm registry destroy` unless --delete-data)",
		"Push credential: " + credPath + " (user " + incusx.RegistryPushUser + "; `sc-adm registry login` for docker)",
	}
	if noHostname {
		lines = append(lines, fmt.Sprintf("Not reachable by name. Run this command again without --no-hostname to serve https://%s on the tailnet", result.Hostname))
	} else {
		lines = append(lines, "Reachable on the tailnet: https://"+result.Hostname+" (served by the tenant sidecar; not on the public internet)",
			"Images: "+result.Address+"/<repository>:<tag> or "+result.Address+"/<repository>@sha256:<digest>")
	}
	if len(result.Changed) == 0 {
		lines = append(lines, "Nothing changed.")
	} else {
		lines = append(lines, "Changed: "+strings.Join(result.Changed, ", "))
	}
	return strings.Join(lines, "\n")
}

// findRegistries lists the registries on this Incus remote, narrowed to one
// install or one tenant when asked.
func findRegistries(config commandConfig, manager registryManager, prefixFlag, tenantName string) ([]incusx.RegistryRef, error) {
	all, err := manager.ListRegistries()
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
	var found []incusx.RegistryRef
	for _, ref := range all {
		if (prefix == "" || ref.Prefix == prefix) && (tenantName == "" || ref.Tenant == tenantName) {
			found = append(found, ref)
		}
	}
	return found, nil
}

// oneRegistry is the registry a command acts on.
func oneRegistry(config commandConfig, manager registryManager, prefix, tenantName string) (incusx.RegistryRef, error) {
	found, err := findRegistries(config, manager, prefix, tenantName)
	if err != nil {
		return incusx.RegistryRef{}, err
	}
	switch len(found) {
	case 0:
		return incusx.RegistryRef{}, fmt.Errorf("no registry is deployed on this install")
	case 1:
		return found[0], nil
	}
	names := make([]string, 0, len(found))
	for _, ref := range found {
		names = append(names, ref.Prefix+": "+ref.IncusProject+"/"+ref.Record.Machine)
	}
	return incusx.RegistryRef{}, fmt.Errorf("this Incus remote has %d registries (%s); pass --prefix to choose one", len(found), strings.Join(names, ", "))
}

type registryStatusOutput struct {
	incusx.RegistryStatus
	CredentialFile string `json:"credentialFile"`
	// Credential says whether the push credential is on this computer.
	Credential bool `json:"credential"`
	// KitchenBase is what `sc-adm image kitchen-base load` recorded in KitchenBaseFile; nil when nothing is.
	KitchenBaseFile string                  `json:"kitchenBaseFile"`
	KitchenBase     *kitchenbase.LoadRecord `json:"kitchenBase,omitempty"`
}

func newAdminRegistryStatusCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var tenantName, prefix string
	command := &cobra.Command{
		Use:   "status",
		Short: "Show the install's registry: its address, Machine, unit, storage volume and repositories",
		Long: "Prints the registry's address, which an image reference starts with, and with --output json the " +
			"fields later tools read: address, hostname, incusProject, machine, volume and credentialFile.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			manager := registryManagerFor(config)
			refs, err := findRegistries(config, manager, prefix, tenantName)
			if err != nil {
				return err
			}
			if len(refs) == 0 {
				return writeOutput(config.stdout, opts.output, "No registry is deployed on this install.", []registryStatusOutput{})
			}
			statuses := make([]registryStatusOutput, 0, len(refs))
			var text []string
			for _, ref := range refs {
				status, err := manager.RegistryStatus(cmd.Context(), ref.Prefix, ref.Tenant)
				if err != nil {
					return err
				}
				out := registryStatusOutput{RegistryStatus: status, CredentialFile: registryCredentialPath(ref.Prefix, ref.Tenant)}
				_, statErr := os.Stat(out.CredentialFile)
				out.Credential = statErr == nil
				out.KitchenBaseFile = kitchenBaseRecordPath(ref.Prefix, ref.Tenant)
				if record, ok, err := readKitchenBaseRecord(out.KitchenBaseFile); err != nil {
					return err
				} else if ok {
					out.KitchenBase = &record
				}
				statuses = append(statuses, out)
				text = append(text, formatRegistryStatus(out))
			}
			return writeOutput(config.stdout, opts.output, strings.Join(text, "\n\n"), statuses)
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "show only this Shared Tenant's registry")
	command.Flags().StringVar(&prefix, "prefix", "", "install to look at when several share this Incus remote")
	return command
}

func formatRegistryStatus(status registryStatusOutput) string {
	lines := []string{
		fmt.Sprintf("Registry: %s/%s (tenant %s), %s, %s", status.IncusProject, status.Machine, status.Tenant, strings.ToLower(status.State), orUnknown(status.Version)),
		"Address: " + orUnknown(status.Address) + " (tailnet only)",
	}
	volume := "volume " + status.Volume
	if !status.VolumePresent {
		volume += " MISSING"
	}
	lines = append(lines, "Storage: "+volume)
	if status.Unit != "" {
		lines = append(lines, "Unit: "+incusx.RegistryUnit+" "+status.Unit)
	}
	switch {
	case status.Health != "":
		lines = append(lines, "Health: "+status.Health)
	case status.HealthError != "":
		lines = append(lines, "Health: FAILED: "+status.HealthError)
	}
	if len(status.Repositories) > 0 {
		lines = append(lines, "Repositories: "+strings.Join(status.Repositories, ", "))
	}
	if status.KitchenBase != nil {
		for _, v := range status.KitchenBase.Versions {
			lines = append(lines, fmt.Sprintf("Kitchen base %s: %s/%s@%s (approval list %d)", v.Version, status.KitchenBase.Registry, status.KitchenBase.Repository, v.IndexDigest, v.ApprovalsSerial))
		}
	}
	if status.Credential {
		lines = append(lines, "Push credential: "+status.CredentialFile)
	} else {
		lines = append(lines, "Push credential: not on this computer ("+status.CredentialFile+"); `sc-adm registry deploy --rotate-credential` makes a new one")
	}
	return strings.Join(lines, "\n")
}

func newAdminRegistryLoginCommand(config commandConfig) *cobra.Command {
	var tenantName, prefix string
	command := &cobra.Command{
		Use:   "login",
		Short: "Log Docker on this computer in to the registry with the push credential",
		Long:  "Runs `docker login <address> --username " + incusx.RegistryPushUser + " --password-stdin` with the push credential, which never appears on a command line or in output.",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ref, err := oneRegistry(config, registryManagerFor(config), prefix, tenantName)
			if err != nil {
				return err
			}
			path := registryCredentialPath(ref.Prefix, ref.Tenant)
			data, err := os.ReadFile(path)
			if err != nil {
				return fmt.Errorf("the push credential is not on this computer (%w); `sc-adm registry deploy --rotate-credential` makes a new one", err)
			}
			var cred RegistryCredential
			if err := json.Unmarshal(data, &cred); err != nil || cred.Password == "" {
				return fmt.Errorf("the push credential %s is not readable", path)
			}
			login := exec.CommandContext(cmd.Context(), "docker", "login", ref.Record.Hostname, "--username", cred.Username, "--password-stdin")
			login.Stdin = strings.NewReader(cred.Password)
			login.Stdout, login.Stderr = config.stdout, config.stderr
			return login.Run()
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "Shared Tenant whose registry to log in to")
	command.Flags().StringVar(&prefix, "prefix", "", "install to act on when several share this Incus remote")
	return command
}

func newAdminRegistryDestroyCommand(config commandConfig) *cobra.Command {
	var tenantName, prefix string
	var yes, deleteData bool
	command := &cobra.Command{
		Use:   "destroy",
		Short: "Remove the registry's Machine; its images stay on the volume unless --delete-data",
		Long: "Deletes the registry's Machine and the tenant's registry record. The volume with the images stays, so a " +
			"later `sc-adm registry deploy` with the same tenant and Machine serves them again. --delete-data deletes " +
			"the volume too, and only a volume marked as this registry's storage. The push credential file stays. A " +
			"destroy that stopped midway is finished by running it again.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			manager := registryManagerFor(config)
			ref, err := oneRegistry(config, manager, prefix, tenantName)
			if err != nil {
				return err
			}
			name := ref.IncusProject + "/" + ref.Record.Machine
			if !yes {
				prompt := fmt.Sprintf("Delete the registry %s? Its images stay on volume %s.", name, ref.Record.Volume)
				if deleteData {
					prompt = fmt.Sprintf("Delete the registry %s and every image on volume %s?", name, ref.Record.Volume)
				}
				ok, err := confirmMissingYes(config, prompt, "refusing to destroy the registry without --yes")
				if err != nil {
					return err
				}
				if !ok {
					return fmt.Errorf("destroy canceled")
				}
			}
			if err := manager.DestroyRegistry(cmd.Context(), ref.Prefix, ref.Tenant, deleteData); err != nil {
				return err
			}
			if deleteData {
				// The images are gone, so is the record of the Kitchen base among them.
				if err := os.Remove(kitchenBaseRecordPath(ref.Prefix, ref.Tenant)); err != nil && !errors.Is(err, fs.ErrNotExist) {
					return err
				}
			}
			if deleteData {
				fmt.Fprintf(config.stdout, "Registry %s destroyed with its volume %s.\n", name, ref.Record.Volume)
			} else {
				fmt.Fprintf(config.stdout, "Registry %s destroyed. Volume %s keeps its images; `sc-adm registry deploy --tenant %s --project %s --machine %s --hostname %s` serves them again.\n",
					name, ref.Record.Volume, ref.Tenant, ref.Record.Project, ref.Record.Machine, ref.Record.Hostname)
			}
			return nil
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "Shared Tenant whose registry to remove")
	command.Flags().StringVar(&prefix, "prefix", "", "install to act on when several share this Incus remote")
	command.Flags().BoolVar(&yes, "yes", false, "confirm the removal")
	command.Flags().BoolVar(&deleteData, "delete-data", false, "delete the volume with every image as well")
	return command
}
