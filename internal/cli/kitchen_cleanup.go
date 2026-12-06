package cli

import "github.com/spf13/cobra"

// Slice 8 of #302 replaces this stub.

func newKitchenCleanupCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("cleanup", "Cleanup: its mode, rules and runs",
		kitchenStub("show", "Show Cleanup's mode, rules, runs and outlook"),
		kitchenStub("set-mode <off|report|act>", "Set Cleanup's mode"),
		kitchenStub("run [<box>]", "Run Cleanup now"),
	)
}
