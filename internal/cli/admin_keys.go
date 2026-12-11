package cli

import (
	"errors"
	"fmt"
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

No Machine reads /.sc/keys yet: logins still use ~/.ssh/authorized_keys.`,
		Args: cobra.ArbitraryArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			var tenants []string
			for _, arg := range args {
				if name := strings.ToLower(strings.TrimSpace(arg)); name != "" {
					tenants = append(tenants, name)
				}
			}
			if len(tenants) == 1 {
				detected, err := detectAdminPrefix(cmd.Context(), config, tenants[0])
				if err != nil {
					return err
				}
				config = detected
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
