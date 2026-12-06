package cli

import "github.com/spf13/cobra"

// newBoxCommand is `sc box`: what the Kitchen's pages offer for a Box (#302).
// Each subcommand is built in its own file: box_list.go, box_lifecycle.go,
// box_pair.go, box_session.go and box_archive.go.
func newBoxCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "box",
		Short: "The Boxes the Kitchen launched: list, launch, stop, delete, pair, sessions and archives",
	}
	command.AddCommand(
		newBoxListCommand(config, opts),
		newBoxShowCommand(config, opts),
		newBoxLogCommand(config, opts),
		newBoxLaunchCommand(config, opts),
		newBoxStopCommand(config, opts),
		newBoxDeleteCommand(config, opts),
		newBoxPairCommand(config, opts),
		newBoxSessionCommand(config, opts),
		newBoxArchiveCommand(config, opts),
	)
	return command
}

// writeKitchenAnswer prints what the Kitchen answered: as JSON with --json or
// --output json, else the text the command made of it.
func writeKitchenAnswer(config commandConfig, opts *rootOptions, text string, answer any) error {
	return writeOutput(config.stdout, opts.output, text, answer)
}
