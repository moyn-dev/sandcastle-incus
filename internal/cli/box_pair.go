package cli

import "github.com/spf13/cobra"

// Slice 3 of #302 replaces this stub.

func newBoxPairCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("pair <box>", "Ask a running Box for a new pairing link")
}
