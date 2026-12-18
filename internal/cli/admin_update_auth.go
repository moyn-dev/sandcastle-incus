package cli

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"text/tabwriter"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

// Only update and kitchen admission can bypass Incus discovery. Cobra
// validates the actual flags, including any repeated or malformed --via-auth
// value.
func viaAuthArgs(args []string) bool {
	namesViaAuth := func(flags []string) bool {
		for _, flag := range flags {
			if flag == "--" {
				return false
			}
			if flag == "--via-auth" || strings.HasPrefix(flag, "--via-auth=") {
				return true
			}
		}
		return false
	}
	for len(args) > 0 {
		arg := args[0]
		args = args[1:]
		switch {
		case arg == "update":
			return namesViaAuth(args)
		case arg == "kitchen":
			return len(args) > 0 && args[0] == "admission" && namesViaAuth(args[1:])
		case arg == "--output" && len(args) > 0:
			args = args[1:]
		case arg == "--json", strings.HasPrefix(arg, "--json="), strings.HasPrefix(arg, "--output="):
		default:
			return false
		}
	}
	return false
}

type authUpdateOptions struct {
	check, status, yes bool
	version            string
	allTenants         bool
}

func runAuthUpdate(ctx context.Context, config commandConfig, format outputFormat, opts authUpdateOptions) error {
	client := authapp.DeviceClient{BaseURL: strings.TrimSpace(config.adminConfig.AuthHostname), AuthToken: strings.TrimSpace(config.adminConfig.AuthToken)}
	if client.BaseURL == "" || client.AuthToken == "" {
		return fmt.Errorf("run sc login as a Sandcastle admin for this install")
	}
	if opts.status {
		job, err := client.DeploymentUpdateStatus(ctx)
		if err != nil {
			return err
		}
		return printUpdateJob(config, format, job)
	}
	fleet, err := client.CheckDeploymentUpdate(ctx)
	if err != nil {
		return err
	}
	if opts.check {
		var table strings.Builder
		w := tabwriter.NewWriter(&table, 0, 0, 2, ' ', 0)
		fmt.Fprintln(w, "COMPONENT\tPROJECT/INSTANCE\tVERSION\tSTATE")
		for _, c := range fleet.Components {
			fmt.Fprintf(w, "%s\t%s/%s\t%s\t%s\n", c.Kind, c.Project, c.Instance, orUnknown(c.Version), c.State)
		}
		w.Flush()
		fmt.Fprintf(&table, "\nLatest release: %s", orUnknown(fleet.Latest))
		return writeOutput(config.stdout, format, table.String(), fleet)
	}
	pin := opts.version
	if pin == "" {
		pin = fleet.Latest
	}
	if !authapp.ValidUpdateVersion(pin) {
		return fmt.Errorf("expected a release version vX.Y.Z, got %q", pin)
	}
	if !opts.yes {
		scope := "global components and Kitchen"
		if opts.allTenants {
			scope += " plus every tenant sidecar"
		}
		prompt := fmt.Sprintf("Update %s (%s) to %s?", client.BaseURL, scope, pin)
		if _, err := confirmMissingYesNamed(config, prompt, "pass --yes to update non-interactively", "update canceled"); err != nil {
			return err
		}
	}
	job, err := client.StartDeploymentUpdate(ctx, authapp.UpdateRequest{Version: pin, AllTenants: opts.allTenants})
	if err != nil {
		return fmt.Errorf("%w (check sc admin update --via-auth --status before retrying)", err)
	}
	if job.ID == "" {
		return fmt.Errorf("Auth App returned no update job ID")
	}
	return followUpdateJob(ctx, config, format, client, job, 2*time.Second)
}

func printUpdateJob(config commandConfig, format outputFormat, job authapp.UpdateJob) error {
	text := strings.TrimSpace(fmt.Sprintf("%s %s %s %s", job.ID, job.Version, job.State, job.Progress))
	if job.Error != "" {
		text += ": " + job.Error
	}
	if job.Warning != "" {
		text += "\n" + job.Warning
	}
	return writeOutput(config.stdout, format, text, job)
}

func followUpdateJob(ctx context.Context, config commandConfig, format outputFormat, client authapp.DeviceClient, job authapp.UpdateJob, interval time.Duration) error {
	ctx, cancel := context.WithTimeout(ctx, time.Hour+time.Minute)
	defer cancel()
	id := job.ID
	var last string
	for {
		switch job.State {
		case "succeeded", "failed":
			if err := printUpdateJob(config, format, job); err != nil {
				return err
			}
			if job.State == "failed" {
				return fmt.Errorf("update %s failed: %s", id, job.Error)
			}
			return nil
		case "queued", "running":
			if line := strings.TrimSpace(job.State + " " + job.Progress); line != last && format == outputText {
				fmt.Fprintf(config.stderr, "Update %s: %s\n", id, line)
				last = line
			}
		default:
			return fmt.Errorf("update %s returned unknown state %q", id, job.State)
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("update %s may still be running, check sc admin update --via-auth --status: %w", id, ctx.Err())
		case <-time.After(interval):
		}
		next, err := client.DeploymentUpdateStatus(ctx)
		if errors.Is(err, authapp.ErrUpdateUnavailable) {
			continue
		}
		if err != nil {
			return err
		}
		if next.ID != id {
			return fmt.Errorf("expected update %s, server now reports %q", id, next.ID)
		}
		job = next
	}
}
