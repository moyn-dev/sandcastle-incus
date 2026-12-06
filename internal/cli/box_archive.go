package cli

import "github.com/spf13/cobra"

// Slice 5 of #302 replaces this stub.

func newBoxArchiveCommand(_ commandConfig, _ *rootOptions) *cobra.Command {
	return kitchenStub("archive", "The archive of a deleted Box",
		kitchenStub("show <archive>", "Show an archive and its sessions"),
		kitchenStub("session <archive> <session>", "Read one archived session"),
		kitchenStub("download <archive>", "Download an archive"),
	)
}
