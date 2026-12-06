package cli

import (
	"fmt"

	"github.com/spf13/cobra"
)

// newBoxCommand is `sc box`: what the Kitchen's pages offer for a Box (#302).
// Each subcommand is built in the file of the slice that owns it, so a slice
// replaces its own constructors and never edits this wiring.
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
	hideWhileUnbuilt(command)
	return command
}

// kitchenStub is a command of #302 whose slice is not merged yet. It is
// hidden from help and completion, and says so when it is run. With
// subcommands it is a group of such commands.
func kitchenStub(use, short string, subcommands ...*cobra.Command) *cobra.Command {
	command := &cobra.Command{Use: use, Short: short, Hidden: true}
	if len(subcommands) > 0 {
		command.AddCommand(subcommands...)
		return command
	}
	command.Args = cobra.ArbitraryArgs
	command.DisableFlagParsing = true
	command.RunE = func(cmd *cobra.Command, _ []string) error {
		return fmt.Errorf("`%s` is not built yet (issue #302)", cmd.CommandPath())
	}
	return command
}

// hideWhileUnbuilt hides a group for as long as every command in it is
// hidden, so help lists `sc box` from the first slice that lands.
func hideWhileUnbuilt(group *cobra.Command) {
	group.Hidden = builtCommands(group) == 0
}

func builtCommands(group *cobra.Command) int {
	built := 0
	for _, command := range group.Commands() {
		if !command.Hidden {
			built++
		}
	}
	return built
}

// writeKitchenAnswer prints what the Kitchen answered: as JSON with --json or
// --output json, else the text the command made of it.
func writeKitchenAnswer(config commandConfig, opts *rootOptions, text string, answer any) error {
	return writeOutput(config.stdout, opts.output, text, answer)
}
