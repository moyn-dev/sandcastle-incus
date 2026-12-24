package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"

	"github.com/spf13/cobra"
)

// signOut revokes the Kitchen token sc holds for this remote and forgets it.
func signOutOfKitchen(ctx context.Context, config commandConfig) error {
	path := kitchenTokenPath(config)
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		fmt.Fprintln(config.stdout, "Not signed in to a Kitchen.")
		return nil
	}
	if err != nil {
		return err
	}
	var stored kitchenToken
	if err := json.Unmarshal(data, &stored); err == nil && stored.Kitchen != "" && stored.Token != "" {
		client := kitchenClient{base: stored.Kitchen, stderr: config.stderr}
		status, err := client.do(ctx, http.MethodDelete, "/api/cli/token", stored.Token, nil, nil)
		if err != nil && status != http.StatusUnauthorized {
			return fmt.Errorf("revoke the Kitchen token (kept at %s): %w", path, err)
		}
	}
	if err := os.Remove(path); err != nil {
		return err
	}
	fmt.Fprintf(config.stdout, "Signed out of the Kitchen at %s.\n", firstNonEmptyString(stored.Kitchen, "an unknown address"))
	return nil
}

// newKitchenCommand is the user's `sc kitchen`: what belongs to the whole
// Kitchen and not to one Box (#302). As in newBoxCommand, each subcommand is
// built in its own file.
func newKitchenCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "kitchen",
		Short: "The Kitchen: your sign-in and CLI tokens, its jobs, Repository secrets, Cleanup, tool versions and Dockerfile images",
	}
	command.AddCommand(&cobra.Command{
		Use:   "sign-out",
		Short: "Revoke the Kitchen token sc holds for the current remote, and forget it",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			return signOutOfKitchen(cmd.Context(), config)
		},
	})
	command.AddCommand(
		newKitchenStatusCommand(config, opts),
		newKitchenMCPCommand(config, opts),
		newKitchenSignInCommand(config, opts),
		newKitchenTokenCommand(config, opts),
		newKitchenJobCommand(config, opts),
		newKitchenSecretCommand(config, opts),
		newKitchenCleanupCommand(config, opts),
		newKitchenToolsCommand(config, opts),
		newKitchenImageCommand(config, opts),
		newKitchenGitHubAppCommand(config, opts),
	)
	return command
}
