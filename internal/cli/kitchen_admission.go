package cli

import (
	"fmt"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

// newAdminKitchenAdmissionCommand changes who a deployed Kitchen lets in
// through the Auth App, as a Sandcastle Admin, without Incus credentials.
func newAdminKitchenAdmissionCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var viaAuth, yes bool
	var tenant string
	command := &cobra.Command{
		Use:   "admission organization|network --via-auth",
		Short: "Change who a deployed Kitchen lets in, through the Auth App as a Sandcastle Admin",
		Long: "Sets the Kitchen's admission and nothing else: the Auth App rewrites KITCHEN_ADMISSION in the " +
			"Kitchen's environment file with its own Incus access, restarts the Kitchen's units and waits for " +
			"/healthz. It needs `sc login` as a Sandcastle Admin of the install and no Incus certificate. " +
			"A Kitchen that already has the mode is left alone.\n\n" +
			"network lets in everyone who reaches the Kitchen on the tailnet, with any GitHub account, and " +
			"launches a Box for any repository the person can read. It is refused while the Kitchen's Machine " +
			"records a Machine Tunnel, and the refusal names the `sc tunnel unpublish` command. organization " +
			"goes back to the active members of the Kitchen's GitHub organization.\n\n" +
			"--tenant names the Kitchen's Shared Tenant; it may be left out when the install has one Kitchen. " +
			"`sc-adm kitchen deploy --admission` sets the same value with Incus credentials.",
		Args:      cobra.ExactArgs(1),
		ValidArgs: []string{"organization", "network"},
		RunE: func(cmd *cobra.Command, args []string) error {
			if !viaAuth {
				return fmt.Errorf("pass --via-auth to change the admission through the Auth App, or run `sc-adm kitchen deploy --admission %s` with Incus credentials", args[0])
			}
			admission := strings.ToLower(strings.TrimSpace(args[0]))
			if admission != "organization" && admission != "network" {
				return fmt.Errorf("admission must be organization or network, got %q", args[0])
			}
			client := authapp.DeviceClient{BaseURL: strings.TrimSpace(config.adminConfig.AuthHostname), AuthToken: strings.TrimSpace(config.adminConfig.AuthToken)}
			if client.BaseURL == "" || client.AuthToken == "" {
				return fmt.Errorf("run sc login as a Sandcastle admin for this install")
			}
			if !yes {
				target := "the Kitchen"
				if tenant != "" {
					target += " of tenant " + tenant
				}
				prompt := fmt.Sprintf("Set the admission of %s at %s to %s?", target, client.BaseURL, admission)
				if _, err := confirmMissingYesNamed(config, prompt, "pass --yes to change it non-interactively", "admission unchanged"); err != nil {
					return err
				}
			}
			result, err := client.SetKitchenAdmission(cmd.Context(), authapp.KitchenAdmissionRequest{Tenant: tenant, Admission: admission})
			if err != nil {
				return err
			}
			text := fmt.Sprintf("Kitchen %s/%s of tenant %s: admission %s, unchanged", result.Project, result.Machine, result.Tenant, result.Admission)
			if result.Changed {
				text = fmt.Sprintf("Kitchen %s/%s of tenant %s: admission %s (was %s); restarted, /healthz answered", result.Project, result.Machine, result.Tenant, result.Admission, result.Previous)
			}
			return writeOutput(config.stdout, opts.output, text, result)
		},
	}
	command.Flags().BoolVar(&viaAuth, "via-auth", false, "use the current Sandcastle admin login without local Incus credentials")
	command.Flags().BoolVar(&yes, "yes", false, "change it without asking")
	command.Flags().StringVar(&tenant, "tenant", "", "the Kitchen's Shared Tenant; optional when the install has one Kitchen")
	return command
}
