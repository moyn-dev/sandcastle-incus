package cli

import "github.com/spf13/cobra"

// Slice 2 of #302 replaces these stubs.

func newBoxLaunchCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("launch <target>", "Launch the Box for a Launch Target and follow the launch")
}

func newBoxStopCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("stop <box>", "Stop your Box through the Kitchen, with its work check")
}

func newBoxDeleteCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	command := kitchenStub("delete <box>", "Delete your Box through the Kitchen, which archives its sessions first")
	// Every destructive command takes --yes (TestDestructiveCommandsRegisterYes).
	command.Flags().Bool("yes", false, "delete without asking")
	return command
}
