package cli

import "github.com/spf13/cobra"

// Slice 6 of #302 replaces this stub.

func newKitchenJobCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("job", "The Kitchen's jobs: launches, stops and deletes",
		kitchenStub("list", "List the jobs you see"),
		kitchenStub("show <job>", "Show a job and its log"),
	)
}
