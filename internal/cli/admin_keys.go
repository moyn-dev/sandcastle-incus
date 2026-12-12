package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type keysSyncPayload struct {
	Check   bool                    `json:"check"`
	Tenants []tenant.KeyPublication `json:"tenants"`
}

// sc-adm tenant keys-sync: publish the Tenant Authorized Keys to the sc-keys
// volume of every app project (ADR-0034), or report what is published.
func newAdminTenantKeysSyncCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var checkOnly bool
	command := &cobra.Command{
		Use:   "keys-sync [tenant...]",
		Short: "Publish the Tenant Authorized Keys to every app project (one file per project, no Machine is touched)",
		Long: `Derive the Tenant Authorized Keys of each named tenant (every tenant of the
install when none is named) from the infra project: the tenant's own keys,
every Tenant Member's keys and the key of the tenant's Kitchen. Then make every
app project of the tenant hold that set as the key file <login user> on its
sc-keys volume, which every Machine mounts read-only at /.sc/keys. A project
made by an older release gets the volume and the profile device first, and a
device that differs from the rendered one is replaced. The file is replaced by
a rename, so a Machine never reads a part of it. Every other entry of the
volume is deleted: the tenant's certificate can write the volume, and a file
named after another unix user would be that user's key file. A second run
writes nothing, and a run after a failure repairs what is left.

Each app project is reported as one of: current, stale (an intact file that is
not the derived one), torn (the file does not match its own digest),
extra-entries (the derived file next to entries the publisher did not write,
which are named), missing-file, missing-device, missing-volume, unknown (Incus
did not answer), facts-unreadable. With --check nothing is changed or deleted.
The command exits non-zero when any project is not current afterwards.

facts-unreadable: a Tenant Member's Personal Tenant or the Kitchen record could
not be read. The tenant's projects are then left exactly as they are, because
a file written from part of the facts would drop a key that is still granted.
A member whose Personal Tenant does not exist is not such a failure; that
member has no keys.

A Machine reads the file once its sshd is set up for it: new Machines are, and
"sc-adm tenant keys-migrate" sets up the ones created before. Keys in
~/.ssh/authorized_keys keep working either way.`,
		Args: cobra.ArbitraryArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			config, tenants, err := adminKeyTenants(cmd.Context(), config, args)
			if err != nil {
				return err
			}
			publications, err := config.tenantCreator.PublishAuthorizedKeys(cmd.Context(), config.adminConfig.IncusProjectPrefix, tenants, checkOnly)
			if len(publications) > 0 || err == nil {
				if writeErr := writeOutput(config.stdout, opts.output, formatKeyPublications(publications), keysSyncPayload{Check: checkOnly, Tenants: publications}); writeErr != nil {
					return writeErr
				}
			}
			failed := []error{err}
			for _, publication := range publications {
				failed = append(failed, publication.Err())
			}
			return errors.Join(failed...)
		},
	}
	command.Flags().BoolVar(&checkOnly, "check", false, "report what each app project publishes without changing anything")
	return command
}

// adminKeyTenants normalizes the tenant arguments of a key command. One
// tenant also selects its install; none means every tenant of the current
// install.
func adminKeyTenants(ctx context.Context, config commandConfig, args []string) (commandConfig, []string, error) {
	var tenants []string
	for _, arg := range args {
		if name := strings.ToLower(strings.TrimSpace(arg)); name != "" {
			tenants = append(tenants, name)
		}
	}
	if len(tenants) == 1 {
		detected, err := detectAdminPrefix(ctx, config, tenants[0])
		if err != nil {
			return config, nil, err
		}
		config = detected
	}
	return config, tenants, nil
}

type keysMigratePayload struct {
	Check    bool                      `json:"check"`
	Tenants  []tenant.KeyPublication   `json:"tenants"`
	Machines []tenant.MachineKeyStatus `json:"machines"`
}

// sc-adm tenant keys-migrate: make sshd on the Machines created before the
// sc-keys volume read the Tenant Authorized Keys from it (ADR-0034), and
// remove the tenant's revoked keys from every running Machine (ADR-0039).
func newAdminTenantKeysMigrateCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var checkOnly bool
	command := &cobra.Command{
		Use:   "keys-migrate [tenant...]",
		Short: "Make sshd on every running Machine read the Tenant Authorized Keys from /.sc/keys, and remove revoked keys",
		Long: `Publish the Tenant Authorized Keys of each named tenant (every tenant of the
install when none is named), exactly as "keys-sync" does, then set up sshd on
every running Machine of every app project to read the published file, and
remove the tenant's revoked keys from the Machine.
Machines created by this release are set up at first boot; this command is for
the ones created before, and it is the catch-up for every Machine a revoke did
not reach: one that was stopped, restored from a snapshot or made from an
image that carried the key.

On a Machine it installs two files through the Incus API and reloads sshd:
/etc/ssh/sshd_config.d/50-sandcastle-keys.conf makes sshd read
.ssh/authorized_keys, .ssh/authorized_keys2 and then /.sc/keys/<login user>,
for the login user only; a drop-in of the ssh service makes sshd wait for the
/.sc/keys mount at start, for 30 seconds at most. It writes no key into a
Machine. A second run changes nothing, and a run that was interrupted is
completed by the next one.

Each Machine is reported in one state, read from the Machine itself:
  effective                a key in the published file logs in
  mount-missing            nothing is mounted at /.sc/keys; nothing is installed
  not-installed            the sshd setup is missing
  installed-not-effective  sshd does not use it (the detail says why)
  file-missing             the volume holds no key file for the login user
  file-refused             sshd refuses the file's owner or modes
  stopped, bare            not checked; these do not fail the run
  unknown                  the check could not run

Beside the state, each running Machine reports its revoked keys. A key is
revoked when a removal recorded it (a member revoke, an allowlist removal, a
Kitchen destroy, "tenant remove-ssh-key") and nothing grants it today. Lines
with such a key are removed from the login user's ~/.ssh/authorized_keys and
~/.ssh/authorized_keys2, whatever options they carry; every other line stays
as it is. A key that is granted is never removed, and when the tenant's keys
cannot be read no Machine loses a line. Each removed key is named by
fingerprint and comment.

Lines that hold a key which is neither granted nor recorded as removed are
counted as unmanaged and named by fingerprint: keys someone added by hand, and
keys revoked before removals were recorded. They are never removed; delete
them in the Machine if they should not log in, or record the key with
"tenant remove-ssh-key", which removes it from every Machine. While the tenant
has no removed key, a Machine that cannot run the count says "unmanaged lines
not counted" and does not fail the run.

With --check nothing is published, installed or removed, and revoked keys are
counted as still present. The command exits non-zero when a project is not
current, a Machine is in any state but effective, stopped or bare, or a
Machine still holds a revoked key. One failing Machine does not stop the
others. A stopped Machine is handled by the next run after it is started; its
sshd setup alone also by "sc fix <machine> --only authorized-keys".`,
		Args: cobra.ArbitraryArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			config, tenants, err := adminKeyTenants(cmd.Context(), config, args)
			if err != nil {
				return err
			}
			publications, machines, err := config.tenantCreator.MigrateMachineKeys(cmd.Context(), config.adminConfig.IncusProjectPrefix, tenants, checkOnly)
			if len(publications) > 0 || err == nil {
				text := formatKeyPublications(publications) + "\n" + formatMachineKeyStatuses(machines)
				if writeErr := writeOutput(config.stdout, opts.output, text, keysMigratePayload{Check: checkOnly, Tenants: publications, Machines: machines}); writeErr != nil {
					return writeErr
				}
			}
			failed := []error{err}
			for _, publication := range publications {
				failed = append(failed, publication.Err())
			}
			return errors.Join(failed...)
		},
	}
	command.Flags().BoolVar(&checkOnly, "check", false, "report each project and Machine without publishing, installing or removing anything")
	return command
}

func formatMachineKeyStatuses(statuses []tenant.MachineKeyStatus) string {
	if len(statuses) == 0 {
		return "no Machines"
	}
	lines := make([]string, 0, len(statuses))
	for _, status := range statuses {
		lines = append(lines, status.Text())
	}
	return strings.Join(lines, "\n")
}

// revokedKeyStripper is the last step of every revoke
// (incusx.TenantCreator in production).
type revokedKeyStripper interface {
	StripRevokedKeys(ctx context.Context, installPrefix string, tenantName string) ([]tenant.MachineKeyStatus, error)
}

// stripRevokedKeys removes a tenant's revoked keys from its running Machines
// and prints each Machine. By now the key is out of the tenant's facts and
// out of the published key file, so a failure here leaves Machines to clean,
// not a revoke to repeat.
func stripRevokedKeys(ctx context.Context, config commandConfig, opts *rootOptions, stripper revokedKeyStripper, installPrefix string, tenantName string) error {
	statuses, err := stripper.StripRevokedKeys(ctx, installPrefix, tenantName)
	if statuses != nil {
		fmt.Fprintf(progressWriter(config, opts), "Revoked keys on the Machines of tenant %s:\n%s\n", tenantName, formatMachineKeyStatuses(statuses))
	}
	if err != nil {
		return fmt.Errorf("%w\nthe key is revoked and no longer published; clean the remaining Machines with: sc-adm tenant keys-migrate %s", err, tenantName)
	}
	return nil
}

// progressWriter is where a command writes the text that goes beside its
// result. With JSON output that is stderr, so stdout stays one JSON value.
func progressWriter(config commandConfig, opts *rootOptions) io.Writer {
	if opts != nil && opts.output == outputJSON && config.stderr != nil {
		return config.stderr
	}
	return config.stdout
}

func formatKeyPublications(publications []tenant.KeyPublication) string {
	if len(publications) == 0 {
		return "no tenants"
	}
	var lines []string
	for _, publication := range publications {
		noun := "keys"
		if publication.Keys == 1 {
			noun = "key"
		}
		lines = append(lines, fmt.Sprintf("%s: %d %s for login user %s, %s", publication.Tenant, publication.Keys, noun, publication.LoginUser, publication.Desired))
		if len(publication.Projects) == 0 {
			lines = append(lines, "  no app projects")
		}
		for _, project := range publication.Projects {
			lines = append(lines, "  "+project.IncusProject+": "+formatProjectKeyStatus(project, publication.Desired))
		}
	}
	return strings.Join(lines, "\n")
}

func formatProjectKeyStatus(status tenant.ProjectKeyStatus, desired tenant.KeySetID) string {
	line := string(status.State)
	if status.State != tenant.ProjectKeysCurrent {
		line = strings.ToUpper(line)
	}
	switch status.Write {
	case tenant.KeyFileWrittenAtomic:
		line += " (written)"
	case tenant.KeyFileWrittenInPlace:
		line += " (written in place: this host offers no atomic replace, a login during the write can be refused)"
	}
	if status.Published != "" && status.Published != desired {
		line += " published " + string(status.Published)
	}
	if status.Detail != "" {
		line += ": " + status.Detail
	}
	return line
}
