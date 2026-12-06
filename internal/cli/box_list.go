package cli

import "github.com/spf13/cobra"

// Slice 1 of #302 replaces these stubs.

func newBoxListCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("list", "List Boxes: your own, other people's, or deleted ones")
}

func newBoxShowCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("show <box>", "Show one Box, with the pairing links you asked for")
}

func newBoxLogCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("log <box>", "Print a Box's launch log")
}
