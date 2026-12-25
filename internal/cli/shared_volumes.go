package cli

import (
	"context"
	"fmt"
	"strings"
	"text/tabwriter"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// `sc shared-volumes` reports which custom volumes a Machine mounts. It only
// reads, and states no policy: the caller decides which mounts it accepts. It
// asks Incus, not the Machine, whose root may not be trusted.
func newSharedVolumesCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:               "shared-volumes [[remote:]project:]machine",
		Short:             "List the storage volumes a Machine mounts",
		Args:              cobra.ExactArgs(1),
		ValidArgsFunction: pathCompletion(config, levelMachine),
		RunE: func(cmd *cobra.Command, args []string) error {
			return withResolvedV2Machine(cmd, config, args[0], func(ctx context.Context, config commandConfig, summary tenant.Summary, reference string) error {
				reference, err := resolveSingleMachineReference(ctx, config, summary, reference)
				if err != nil {
					return err
				}
				project, machine, err := resolveV2MachineTarget(ctx, config, summary, reference)
				if err != nil {
					return err
				}
				result, err := config.tenantCreator.MachineSharedVolumesV2(ctx, summary.V2IncusProjectName(project), machine)
				if err != nil {
					return err
				}
				return writeOutput(config.stdout, opts.output, formatSharedVolumes(result), result)
			})
		},
	}
}

func formatSharedVolumes(result incusx.MachineSharedVolumes) string {
	var builder strings.Builder
	if result.NoSharedVolumes {
		fmt.Fprintf(&builder, "Machine %s was created with --no-shared-volumes.\n", result.Machine)
	}
	if len(result.Mounts) == 0 {
		fmt.Fprintf(&builder, "Machine %s mounts no storage volume.", result.Machine)
		return builder.String()
	}
	w := tabwriter.NewWriter(&builder, 2, 8, 2, ' ', 0)
	fmt.Fprintln(w, "DEVICE\tSOURCE\tPOOL\tPATH\tMODE")
	for _, mount := range result.Mounts {
		mode := "read-write"
		if mount.ReadOnly {
			mode = "read-only"
		}
		fmt.Fprintf(w, "%s\t%s\t%s\t%s\t%s\n", mount.Device, mount.Source, mount.Pool, mount.Path, mode)
	}
	w.Flush()
	return strings.TrimRight(builder.String(), "\n")
}
