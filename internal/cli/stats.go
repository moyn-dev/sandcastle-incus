package cli

import (
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/spf13/cobra"
)

func newStatsCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var project string
	command := &cobra.Command{
		Use:   "stats",
		Short: "Show the CPU and memory usage of every machine in a project",
		Long: "Show the CPU time and memory of every machine in a project, read from\n" +
			"Incus in one call. A machine that is not running shows its state only.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			summary, err := requireV2Tenant(cmd.Context(), config)
			if err != nil {
				return err
			}
			incusProject, err := resolveV2ProjectFlag(summary, config, project)
			if err != nil {
				return err
			}
			usage, err := config.tenantCreator.InstanceUsageV2(incusProject)
			if err != nil {
				return err
			}
			return writeOutput(config.stdout, opts.output, formatInstanceUsage(usage), usage)
		},
	}
	command.Flags().StringVar(&project, "project", "", "project to read machine usage from (default "+naming.DefaultProjectName+")")
	return command
}

func formatInstanceUsage(usage []incusx.InstanceUsage) string {
	if len(usage) == 0 {
		return "No machines."
	}
	var b strings.Builder
	fmt.Fprintf(&b, "%-30s %-10s %-12s %-20s %-10s %-10s %-10s %-10s %s\n", "NAME", "STATE", "CPU TIME", "MEMORY", "DISK READ", "DISK WRITE", "NET RX", "NET TX", "PROCS")
	for _, u := range usage {
		cpu, memory := "-", "-"
		if u.CPUUsageNs != nil {
			cpu = time.Duration(*u.CPUUsageNs).Round(time.Second).String()
		}
		if u.MemoryUsageBytes != nil && u.MemoryLimitBytes != nil {
			memory = humanBytes(*u.MemoryUsageBytes) + " / " + humanBytes(*u.MemoryLimitBytes)
		}
		fmt.Fprintf(&b, "%-30s %-10s %-12s %-20s %-10s %-10s %-10s %-10s %s\n", u.Name, u.State, cpu, memory,
			bytesOrDash(u.DiskReadBytes), bytesOrDash(u.DiskWriteBytes), bytesOrDash(u.NetworkRxBytes), bytesOrDash(u.NetworkTxBytes), countOrDash(u.Processes))
	}
	return strings.TrimRight(b.String(), "\n")
}

func bytesOrDash(n *int64) string {
	if n == nil {
		return "-"
	}
	return humanBytes(*n)
}

func countOrDash(n *int64) string {
	if n == nil {
		return "-"
	}
	return strconv.FormatInt(*n, 10)
}
