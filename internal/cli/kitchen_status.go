package cli

import "github.com/spf13/cobra"

// Slice 9 of #302 replaces these stubs.

func newKitchenStatusCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("status", "Show who you are signed in to the Kitchen as")
}

func newKitchenSignInCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("sign-in", "Sign in to the Kitchen through the browser")
}

func newKitchenGitHubAppCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("github-app", "Show the Kitchen's GitHub App status")
}
