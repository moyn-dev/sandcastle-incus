package cli

import "github.com/spf13/cobra"

// Slice 7 of #302 replaces this stub.

func newKitchenSecretCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("secret", "Repository secrets",
		kitchenStub("list", "List a repository's secrets by name"),
		kitchenStub("set <NAME>", "Set a secret from stdin or a file"),
		kitchenStub("unset <NAME>", "Remove a secret's value"),
	)
}
