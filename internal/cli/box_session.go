package cli

import "github.com/spf13/cobra"

// Slice 4 of #302 replaces this stub.

func newBoxSessionCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("session", "A Box's live agent sessions",
		kitchenStub("list <box>", "List a Box's live agent sessions"),
		kitchenStub("show <box> <session>", "Read one live session"),
	)
}
