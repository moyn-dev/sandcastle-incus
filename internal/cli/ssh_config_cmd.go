package cli

import (
	"context"
	"fmt"
	"strings"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/spf13/cobra"
)

// newSSHConfigEntry builds a Machine's entry. remote is the Incus remote the
// Machine lives behind; the entry records its install name instead.
func newSSHConfigEntry(remote, tenantName, project, machine, privateIP, loginUser, publicKeyPath, hostKeyAlias string) sshConfigEntry {
	return sshConfigEntry{
		sshConfigIdentity: sshConfigIdentity{
			Install: loadInstallIndex().installNameOf(remote),
			Tenant:  tenantName,
			Project: project,
			Machine: machine,
		},
		HostName:     privateIP,
		User:         loginUser,
		IdentityFile: tildePath(strings.TrimSuffix(publicKeyPath, ".pub")),
		HostKeyAlias: hostKeyAlias,
	}
}

func sshConfigOn() bool {
	cfg, err := scconfig.LoadSandcastleConfig(scconfig.DefaultConfigPath())
	return err == nil && cfg.SSHConfigEnabled()
}

// storeConnectedSSHConfigEntry is `sc connect`'s half of the SSH Config File:
// unless ssh-config is off, the Machine just dialed gets its entry. It returns
// the stored alias, or "" when no entry was stored, so the caller's one
// Connecting line can name `ssh <alias>`. A failure here never blocks the session.
func storeConnectedSSHConfigEntry(config commandConfig, dialed dialedV2Machine) string {
	if dialed.bare || !sshConfigOn() {
		return ""
	}
	if dialed.hostKeyAlias == "" {
		verboseCLI(config, "ssh-config: %s has no pinned host key; no entry written", dialed.machine)
		return ""
	}
	entry := newSSHConfigEntry(config.adminConfig.Remote, config.adminConfig.Tenant, dialed.project, dialed.machine, dialed.privateIP, dialed.loginUser, dialed.identityFile, dialed.hostKeyAlias)
	stored, err := defaultSSHConfigStore().Store(entry)
	if err != nil {
		fmt.Fprintf(config.stderr, "warning: ssh-config: %v\n", err)
		return ""
	}
	return stored.Alias
}

// dropDeletedSSHConfigEntries removes the entries of Machines `sc delete`
// just removed. It works whether or not ssh-config is on, and a missing file
// stays missing.
func dropDeletedSSHConfigEntries(config commandConfig, remote, tenantName string, results []machineActionResult) {
	install := loadInstallIndex().installNameOf(remote)
	var ids []sshConfigIdentity
	for _, result := range results {
		if result.Error == "" {
			ids = append(ids, sshConfigIdentity{Install: install, Tenant: tenantName, Project: result.Project, Machine: result.Machine})
		}
	}
	if len(ids) == 0 {
		return
	}
	if err := defaultSSHConfigStore().Remove(ids...); err != nil && config.stderr != nil {
		fmt.Fprintf(config.stderr, "warning: ssh-config: %v\n", err)
	}
}

// liveSSHConfigMachines lists a tenant's Machines as the reconcile needs
// them, keyed by "<project>:<machine>".
func liveSSHConfigMachines(ctx context.Context, config commandConfig, summary tenant.Summary) (map[string]sshConfigLiveMachine, error) {
	machines, err := config.machineStore.ListMachines(ctx, summary)
	if err != nil {
		return nil, err
	}
	live := make(map[string]sshConfigLiveMachine, len(machines))
	for _, m := range machines {
		live[storedMachineProject(m)+":"+m.Name] = sshConfigLiveMachine{PrivateIP: strings.TrimSpace(m.PrivateIP)}
	}
	return live, nil
}

func storedMachineProject(m meta.Machine) string {
	if project := strings.TrimSpace(m.Project); project != "" {
		return project
	}
	return naming.DefaultProjectName
}

// findStoredMachine reads one Machine from the tenant's machine store, the
// same source `sc connect` dials from. It returns nil when it is not there.
func findStoredMachine(ctx context.Context, config commandConfig, summary tenant.Summary, project, machine string) (*meta.Machine, error) {
	if config.machineStore == nil {
		return nil, fmt.Errorf("machine store is not configured")
	}
	machines, err := config.machineStore.ListMachines(ctx, summary)
	if err != nil {
		return nil, err
	}
	for i := range machines {
		if storedMachineProject(machines[i]) == project && machines[i].Name == machine {
			return &machines[i], nil
		}
	}
	return nil, nil
}

func storedMachineLoginUser(summary tenant.Summary, m meta.Machine) string {
	for _, user := range []string{m.LinuxUser, summary.UnixUser} {
		if user = strings.TrimSpace(user); user != "" {
			return user
		}
	}
	return defaultLocalUnixUsername()
}

// storedSSHConfigEntry builds a Machine's entry from the machine store,
// without dialing or starting it.
func storedSSHConfigEntry(ctx context.Context, config commandConfig, summary tenant.Summary, project, machine string) (sshConfigEntry, error) {
	found, err := findStoredMachine(ctx, config, summary, project, machine)
	if err != nil {
		return sshConfigEntry{}, err
	}
	if found == nil {
		return sshConfigEntry{}, fmt.Errorf("machine %s not found", machinePath(config.adminConfig.Remote, summary.Tenant, project, machine))
	}
	if found.Bare {
		return sshConfigEntry{}, fmt.Errorf("machine %s is bare: it has no sshd, so ssh cannot reach it (use sc connect)", machine)
	}
	if strings.TrimSpace(found.PrivateIP) == "" {
		return sshConfigEntry{}, fmt.Errorf("machine %s has no private IP; start it first (sc start %s)", machine, machine)
	}
	names := v2MachineNames(summary, project, machine, found.PublicHostnames)
	if len(names) == 0 {
		return sshConfigEntry{}, fmt.Errorf("tenant %s has no DNS suffix, so machine %s has no private hostname to pin its host key under", summary.Tenant, machine)
	}
	key, err := prepareLoginSSHKey(loginSSHKeyRequest{})
	if err != nil {
		return sshConfigEntry{}, err
	}
	return newSSHConfigEntry(config.adminConfig.Remote, summary.Tenant, project, machine, found.PrivateIP, storedMachineLoginUser(summary, *found), key.PublicKeyPath, names[0]), nil
}

func newSSHConfigCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var write bool
	command := &cobra.Command{
		Use:   "ssh-config [[remote:]project:]machine",
		Short: "Print a Machine's ssh config entry, so plain ssh, scp and rsync reach it",
		Long: `Print the Host entry that lets plain ssh, scp, rsync, git and editor remotes
reach a Machine the way sc connect does: its private IP, login user, the CLI
key, and the host-key pin sc connect already recorded.

The alias is <machine>.<project>. When another install or tenant already holds
that alias, the Machine gets <machine>.<project>.<tenant>, then
<machine>.<project>.<tenant>.<install>. An alias once given is never renamed.

Without --write nothing changes. With --write the entry is stored in
~/.config/sandcastle/ssh_config and ~/.ssh/config gets one line at its top:
Include ~/.config/sandcastle/ssh_config. sc connect stores the entry of every
Machine it reaches by default; to stop that, run: sc config set ssh-config off`,
		Args:              cobra.ExactArgs(1),
		ValidArgsFunction: pathCompletion(config, levelMachine),
		RunE: func(cmd *cobra.Command, args []string) error {
			config, reference, restore, err := rebindForReference(config, args[0])
			if err != nil {
				return err
			}
			defer restore()
			summary, err := requireV2Tenant(cmd.Context(), config)
			if err != nil {
				return err
			}
			project, machine, err := resolveV2MachineTarget(cmd.Context(), config, summary, reference)
			if err != nil {
				return err
			}
			entry, err := storedSSHConfigEntry(cmd.Context(), config, summary, project, machine)
			if err != nil {
				return err
			}
			store := defaultSSHConfigStore()
			if write {
				entry, err = store.Store(entry)
			} else {
				entry, err = store.Preview(entry)
			}
			if err != nil {
				return err
			}
			if write {
				fmt.Fprintf(config.stderr, "stored in %s; ssh: ssh %s\n", tildePath(store.FilePath), entry.Alias)
			}
			return writeOutput(config.stdout, opts.output, strings.TrimSuffix(renderSSHConfigEntry(entry), "\n"), sshConfigEntryPayload(entry))
		},
	}
	command.Flags().BoolVar(&write, "write", false, "store the entry in ~/.config/sandcastle/ssh_config and include that file from ~/.ssh/config")
	return command
}

type sshConfigEntryJSON struct {
	Alias        string `json:"alias"`
	Install      string `json:"install"`
	Tenant       string `json:"tenant"`
	Project      string `json:"project"`
	Machine      string `json:"machine"`
	HostName     string `json:"hostname"`
	User         string `json:"user"`
	IdentityFile string `json:"identity_file"`
	HostKeyAlias string `json:"host_key_alias"`
}

func sshConfigEntryPayload(entry sshConfigEntry) sshConfigEntryJSON {
	return sshConfigEntryJSON{entry.Alias, entry.Install, entry.Tenant, entry.Project, entry.Machine, entry.HostName, entry.User, entry.IdentityFile, entry.HostKeyAlias}
}
