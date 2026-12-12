package cli

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os/exec"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// machineFixup is a named, idempotent repair applied to a running machine over
// SSH (as the login user, via sudo). apply mutates; check is read-only. Both
// return a root /bin/sh script fed to the machine on stdin.
type machineFixup struct {
	name    string
	summary string
	apply   func() string
	check   func() string
	// scripts replaces apply and check for a fixup whose scripts depend on
	// the Machine's login user.
	scripts func(loginUser string) (apply string, check string, err error)
	// advise turns the output of a run into a closing line, "" for none.
	advise func(output string, tenantName string, machine string) string
	// central runs through the Machine's restricted Incus API rather than SSH.
	// It is used for bootstrap repairs that must work when SSH is the failure.
	central func(context.Context, commandConfig, tenant.Summary, string, bool) error
	// requiresPayload: this fixup's scripts consume the shared /.sc platform
	// payload, so `sc fix` converges it (via the Incus API, once per project)
	// before the per-machine script runs.
	requiresPayload bool
}

func (f machineFixup) script(loginUser string, checkOnly bool) (string, error) {
	apply, check := "", ""
	if f.scripts != nil {
		var err error
		if apply, check, err = f.scripts(loginUser); err != nil {
			return "", err
		}
	} else {
		apply, check = f.apply(), f.check()
	}
	if checkOnly {
		return check, nil
	}
	return apply, nil
}

func anyFixupRequiresPayload(fixups []machineFixup) bool {
	for _, f := range fixups {
		if f.requiresPayload {
			return true
		}
	}
	return false
}

// machineFixups is the registry `sc fix` iterates. Add an entry when a change
// ships in cloud-init that older machines also need backfilled.
//
// requiresPayload marks fixups whose scripts consume the /.sc platform payload
// (ADR-0022): before running them, `sc fix` converges the project's shared
// sc-platform volume via the tenant's own Incus API — once per project, so the
// per-machine script only has to install the stable shims.
var machineFixups = []machineFixup{
	{
		name:    "ssh-key",
		summary: "reconcile the current CLI SSH key through Incus (works when SSH is locked out)",
		central: reconcileMachineSSHKeyFix,
	},
	{
		name:    "sudo",
		summary: "restore the login user's passwordless sudo through Incus (every SSH fixup needs it)",
		central: reconcileMachineSudoFix,
	},
	{
		name:            "agent-forwarding",
		summary:         "forwarded SSH agent survives herdr/tmux panes (stable /.sc shims + shared payload)",
		apply:           tenant.SSHAgentForwardBackfillScript,
		check:           tenant.SSHAgentForwardCheckScript,
		requiresPayload: true,
	},
	{
		name:            "caddy-publications",
		summary:         "refresh Machine Caddy readiness for Tailnet and public-hostname certificates",
		apply:           tenant.CaddyPublicationsBackfillScript,
		check:           tenant.CaddyPublicationsCheckScript,
		requiresPayload: true,
	},
	{
		name:    "cloudflared",
		summary: "restore an already-installed Machine Cloudflare Tunnel connector",
		apply:   tenant.CloudflaredBackfillScript,
		check:   tenant.CloudflaredCheckScript,
	},
	{
		name:    "ping",
		summary: "let every user ping without sudo (net.ipv4.ping_group_range)",
		apply:   tenant.PingBackfillScript,
		check:   tenant.PingCheckScript,
	},
	{
		name:    "scratch",
		summary: "install the sc-scratch unit and setup that move /tmp and /var/tmp onto the machine's /scratch volume (from the next restart), and the login-shell XDG cache file",
		apply:   tenant.ScratchBackfillScript,
		check:   tenant.ScratchCheckScript,
		// The baked files need no payload, but interactive shells get
		// XDG_CACHE_HOME from the payload's shell/rc.sh.
		requiresPayload: true,
	},
	{
		name:    tenant.MachineKeysFixupName,
		summary: "sshd also reads the Tenant Authorized Keys from /.sc/keys (installs the sshd drop-in and the mount wait; writes no key and removes none)",
		scripts: machineKeyFixScripts,
		advise:  machineKeyFixAdvice,
	},
}

func machineKeyFixScripts(loginUser string) (string, string, error) {
	setup, err := tenant.NewSSHDKeysSetup(loginUser)
	if err != nil {
		return "", "", err
	}
	return setup.ApplyScript(), setup.CheckScript(), nil
}

func machineKeyFixAdvice(output string, tenantName string, machine string) string {
	check, err := tenant.ParseMachineKeyCheck(output)
	if err != nil {
		return ""
	}
	if repair := check.State.Repair(tenantName, machine); repair != "" {
		return "  repair: " + repair
	}
	return ""
}

func newFixCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var checkOnly bool
	var only []string
	command := &cobra.Command{
		Use:   "fix [[remote:]project:]machine",
		Short: "Apply idempotent fixups to a Sandcastle machine",
		Long: `Apply idempotent maintenance fixups to a running machine over SSH.

Machines built before a fixup shipped in cloud-init never receive it — cloud-init
runs only at first boot — so "sc fix" backfills the change in place. It runs as
the machine's login user via sudo. With --check it only reports status and
changes nothing; --only limits it to the named fixup(s).

Fixups:
  ssh-key              reconcile the current CLI SSH key through Incus
  sudo                 restore the login user's NOPASSWD sudo rule through Incus
  agent-forwarding     forwarded SSH agent survives herdr/tmux panes
  caddy-publications   refresh Caddy readiness for Tailnet/public certificates
  cloudflared          restore an already-installed Cloudflare connector
  ping                 let every user ping without sudo
  scratch              install the unit that puts /tmp, /var/tmp on /scratch
  authorized-keys      sshd also reads the Tenant Authorized Keys from /.sc/keys

authorized-keys reports one state per machine: mount-missing, not-installed,
installed-not-effective, file-missing, file-refused or effective. It installs
an sshd drop-in for the login user and a wait for the /.sc/keys mount, and
never touches ~/.ssh/authorized_keys. It installs nothing while /.sc/keys is
not mounted; the operator publishes the keys with "sc-adm tenant keys-sync".`,
		Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			selected, err := selectFixups(only)
			if err != nil {
				return err
			}
			return withResolvedV2Machine(cmd, config, args[0], func(ctx context.Context, config commandConfig, summary tenant.Summary, reference string) error {
				return runFixV2(ctx, config, summary, reference, selected, checkOnly)
			})
		},
	}
	command.Flags().BoolVar(&checkOnly, "check", false, "report fixup status without changing anything")
	command.Flags().StringSliceVar(&only, "only", nil, "apply only the named fixup(s) (default: all; known: "+knownFixupNames()+")")
	return command
}

// selectFixups resolves the --only list against the registry, or returns all
// fixups when the list is empty.
func selectFixups(only []string) ([]machineFixup, error) {
	if len(only) == 0 {
		return machineFixups, nil
	}
	byName := make(map[string]machineFixup, len(machineFixups))
	for _, f := range machineFixups {
		byName[f.name] = f
	}
	out := make([]machineFixup, 0, len(only))
	for _, name := range only {
		f, ok := byName[strings.TrimSpace(name)]
		if !ok {
			return nil, fmt.Errorf("unknown fixup %q (known: %s)", name, knownFixupNames())
		}
		out = append(out, f)
	}
	return out, nil
}

func knownFixupNames() string {
	names := make([]string, 0, len(machineFixups))
	for _, f := range machineFixups {
		names = append(names, f.name)
	}
	return strings.Join(names, ", ")
}

// runFixV2 dials the machine and runs each selected fixup's script as root via
// `sudo sh -s`, feeding the script on stdin so there is nothing to shell-quote.
func runFixV2(ctx context.Context, config commandConfig, summary tenant.Summary, reference string, fixups []machineFixup, checkOnly bool) error {
	var central, sshFixups []machineFixup
	for _, fixup := range fixups {
		if fixup.central != nil {
			central = append(central, fixup)
		} else {
			sshFixups = append(sshFixups, fixup)
		}
	}
	var failed []string
	for _, fixup := range central {
		fmt.Fprintf(config.stdout, "\n[%s] %s\n", fixup.name, fixup.summary)
		if err := fixup.central(ctx, config, summary, reference, checkOnly); err != nil {
			failed = append(failed, fixup.name)
			fmt.Fprintln(config.stderr, err)
		}
	}
	if len(sshFixups) == 0 {
		if len(failed) > 0 {
			return fmt.Errorf("fixup(s) failed: %s", strings.Join(failed, ", "))
		}
		return nil
	}
	dialed, err := dialV2Machine(ctx, config, summary, reference, launchV2Options{})
	if err != nil {
		return err
	}
	// Every fixup here is about the interactive half of a machine — the /.sc
	// shell shims, the forwarded agent, sshd. A bare machine has none of it by
	// design, so there is nothing to fix rather than something broken.
	if dialed.bare {
		return fmt.Errorf("machine %s was created with --bare: it has no login user, no sshd and no shell setup, so there is nothing for `sc fix` to install", dialed.machine)
	}
	verb := "Fixing"
	if checkOnly {
		verb = "Checking"
	}
	fmt.Fprintf(config.stdout, "%s %s (%s@%s)\n", verb, dialed.machine, dialed.loginUser, dialed.privateIP)

	// Central half first (ADR-0022): the payload lives on the project's shared
	// /.sc volume, so it is converged once over the Incus API — the per-machine
	// scripts below only install the stable shims that source it.
	if anyFixupRequiresPayload(sshFixups) {
		status, err := config.tenantCreator.EnsureProjectPlatformPayload(ctx, summary.V2IncusProjectName(dialed.project), checkOnly)
		if err != nil {
			// --check stays report-only: surface the problem, keep checking.
			fmt.Fprintf(config.stderr, "/.sc payload: %v\n", err)
			if !checkOnly {
				failed = append(failed, "sc-payload")
			}
		} else {
			fmt.Fprintf(config.stdout, "/.sc payload: %s\n", formatSCPayloadStatus(status))
		}
	}
	for _, f := range sshFixups {
		fmt.Fprintf(config.stdout, "\n[%s] %s\n", f.name, f.summary)
		script, err := f.script(dialed.loginUser, checkOnly)
		if err != nil {
			failed = append(failed, f.name)
			fmt.Fprintln(config.stderr, err)
			continue
		}
		// The login user has sudo NOPASSWD; `sh -s` reads the script from stdin,
		// so there is nothing to shell-quote. Command mode allocates no PTY, so
		// stdin pipes cleanly.
		sshArgs := append(append([]string{}, dialed.sshArgs...), "sudo", "sh", "-s")
		logSSHCommand(config, sshArgs)
		sshCmd := exec.CommandContext(ctx, "ssh", sshArgs...)
		sshCmd.Stdin = strings.NewReader(script)
		var output bytes.Buffer
		sshCmd.Stdout = io.MultiWriter(config.stdout, &output)
		sshCmd.Stderr = config.stderr
		if err := sshCmd.Run(); err != nil {
			failed = append(failed, f.name)
		}
		if f.advise != nil {
			if advice := f.advise(output.String(), summary.Tenant, reference); advice != "" {
				fmt.Fprintln(config.stdout, advice)
			}
		}
	}
	if len(failed) > 0 {
		return fmt.Errorf("fixup(s) failed: %s", strings.Join(failed, ", "))
	}
	return nil
}

func reconcileMachineSSHKeyFix(ctx context.Context, config commandConfig, summary tenant.Summary, reference string, checkOnly bool) error {
	key, err := prepareLoginSSHKey(loginSSHKeyRequest{})
	if err != nil {
		return err
	}
	project, machine, err := resolveV2MachineReference(summary, reference, config.adminConfig.Project)
	if err != nil {
		return err
	}
	if checkOnly {
		fmt.Fprintf(config.stdout, "  current CLI key: %s\n", key.Fingerprint)
		status, err := syncMachineSSHConfig(ctx, config, summary, project, machine, key, true)
		if err != nil {
			return err
		}
		fmt.Fprintf(config.stdout, "  ~/.ssh/config: %s\nssh-key: READY (run without --check to reconcile %s)\n", status, project)
		return nil
	}
	incusDir := resolveIncusDir(config.adminConfig.Remote)
	if incusDir == "" {
		return fmt.Errorf("no Sandcastle-managed Incus config found for remote %q", config.adminConfig.Remote)
	}
	reconciler := incusx.MachineSSHKeyReconciler{
		Remote:     config.adminConfig.Remote,
		ConfigPath: incusDir + "/config.yml",
		Store:      config.machineStore,
	}
	enrolled, err := reconciler.ReconcileMachineUserSSHKey(ctx, summary, project, machine, defaultLocalUnixUsername(), key.PublicKey)
	if err != nil {
		return err
	}
	fmt.Fprintf(config.stdout, "  enrolled %s for project %s (additive: no existing key was removed)\n", key.Fingerprint, project)
	if len(enrolled) > 0 {
		fmt.Fprintf(config.stdout, "  authorized_keys on %s:\n", machine)
		for _, line := range enrolled {
			marker := ""
			if strings.Contains(line, key.Fingerprint) {
				marker = "   <- current CLI key"
			}
			fmt.Fprintf(config.stdout, "    %s%s\n", line, marker)
		}
	}
	status, err := syncMachineSSHConfig(ctx, config, summary, project, machine, key, false)
	if err != nil {
		return err
	}
	fmt.Fprintf(config.stdout, "  ~/.ssh/config: %s\nssh-key: installed\n", status)
	return nil
}

// reconcileMachineSudoFix restores the login user's passwordless sudo over the
// Incus API. It runs as a central fixup — before any SSH fixup — because those
// all run `sudo sh -s` and cannot repair the very thing they depend on.
func reconcileMachineSudoFix(ctx context.Context, config commandConfig, summary tenant.Summary, reference string, checkOnly bool) error {
	project, machine, err := resolveV2MachineReference(summary, reference, config.adminConfig.Project)
	if err != nil {
		return err
	}
	incusDir := resolveIncusDir(config.adminConfig.Remote)
	if incusDir == "" {
		return fmt.Errorf("no Sandcastle-managed Incus config found for remote %q", config.adminConfig.Remote)
	}
	reconciler := incusx.MachineSSHKeyReconciler{
		Remote:     config.adminConfig.Remote,
		ConfigPath: incusDir + "/config.yml",
		Store:      config.machineStore,
	}
	status, err := reconciler.ReconcileMachineSudo(ctx, summary, project, machine, defaultLocalUnixUsername(), checkOnly)
	if err != nil {
		return err
	}
	detail := ""
	if status.Detail != "" {
		detail = " (" + status.Detail + ")"
	}
	switch status.State {
	case "current":
		fmt.Fprintf(config.stdout, "sudo: OK%s\n", detail)
	case "updated":
		fmt.Fprintf(config.stdout, "sudo: installed%s\n", detail)
	default:
		fmt.Fprintf(config.stdout, "sudo: NEEDS FIX%s\n", detail)
	}
	return nil
}

// sshBlockPublicNames are the public names the managed SSH block may list.
// Once a Project routes through the tenant sidecar its public names resolve
// to the sidecar, not the Machine (ADR-0038 decision 3), so they are left
// out; a machine-routed Project, or one whose routing cannot be read, keeps
// them.
func sshBlockPublicNames(ctx context.Context, config commandConfig, project string, public []string) []string {
	if len(public) == 0 || !projectAuthAppAvailable(config, "") {
		return public
	}
	routing, err := projectAuthClient(config).GetProjectRouting(ctx, project)
	if err != nil || routing.Domain == "" {
		return public
	}
	if routing.Routing == authapp.RoutingSidecar || routing.Routing == authapp.RoutingSidecarOnly {
		return nil
	}
	return public
}

// syncMachineSSHConfig keeps the local ssh client able to reach the machine
// and returns its status line. Once ~/.ssh/config includes the SSH Config
// File (ssh_config_file.go), the machine's entry goes there; until then the
// managed Host block in ~/.ssh/config is kept as before (fix_ssh_config.go).
// The machine's names, private IP and login user come from the tenant's
// machine store, the same source `sc connect` dials from.
func syncMachineSSHConfig(ctx context.Context, config commandConfig, summary tenant.Summary, project, machine string, key loginSSHKeyResult, checkOnly bool) (string, error) {
	found, err := findStoredMachine(ctx, config, summary, project, machine)
	if err != nil {
		return "", err
	}
	if found == nil {
		return "skipped (machine not found)", nil
	}
	if found.Bare {
		return "skipped (bare machine has no sshd)", nil
	}
	loginUser := storedMachineLoginUser(summary, *found)
	names := v2MachineNames(summary, project, machine, sshBlockPublicNames(ctx, config, project, found.PublicHostnames))
	if store := defaultSSHConfigStore(); len(names) > 0 && store.Included() {
		return syncSSHConfigFileEntry(store, newSSHConfigEntry(config.adminConfig.Remote, summary.Tenant, project, machine, found.PrivateIP, loginUser, key.PublicKeyPath, names[0]), checkOnly)
	}
	tag := sshConfigBlockTag(config.adminConfig.Remote, project, machine)
	block := renderSSHConfigBlock(tag, names, found.PrivateIP, loginUser, tildePath(strings.TrimSuffix(key.PublicKeyPath, ".pub")))
	status, err := syncLocalSSHConfig(defaultSSHConfigPath(), tag, block, checkOnly)
	if err != nil {
		return "", err
	}
	patterns := append(append([]string{}, names...), found.PrivateIP)
	return fmt.Sprintf("%s (Host %s -> %s@ with the CLI key)", status, strings.Join(patterns, " "), loginUser), nil
}

// syncSSHConfigFileEntry is the ssh-key fixup's write into the SSH Config
// File: "current" when the stored entry already matches, else "updated", or
// "NEEDS FIX" under checkOnly.
func syncSSHConfigFileEntry(store sshConfigStore, entry sshConfigEntry, checkOnly bool) (string, error) {
	entries, err := loadSSHConfigEntries(store.FilePath)
	if err != nil {
		return "", err
	}
	_, preview, err := upsertSSHConfigEntry(entries, entry)
	if err != nil {
		return "", err
	}
	status := "updated"
	for _, existing := range entries {
		if existing == preview {
			status = "current"
		}
	}
	if status != "current" && checkOnly {
		status = "NEEDS FIX"
	}
	if status == "updated" {
		if _, err := store.Store(entry); err != nil {
			return "", err
		}
	}
	return fmt.Sprintf("%s (Host %s in %s)", status, preview.Alias, tildePath(store.FilePath)), nil
}
