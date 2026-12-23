package cli

import (
	"fmt"
	"strings"

	"github.com/spf13/cobra"
)

// newBoxCommand is `sc box`: what the Kitchen's pages offer for a Box (#302).
// Each subcommand is built in its own file: box_list.go, box_lifecycle.go,
// box_pair.go, box_session.go, box_archive.go and box_changes.go.
func newBoxCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "box",
		Short: "The Boxes the Kitchen launched: list, launch, stop, delete, pair, sessions, archives and what a relaunch changes",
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
		newBoxChangesCommand(config, opts),
		newBoxHistoryCommand(config, opts),
	)
	return command
}

// kitchenNames is the Args of a command whose arguments each go into a
// request's path as one segment: a Box, a session, a secret. It refuses,
// before any request, an argument that would name another route there: an
// empty one, ".", "..", and one with a "/". what says what each argument names.
func kitchenNames(what ...string) cobra.PositionalArgs {
	return func(cmd *cobra.Command, args []string) error {
		if err := cobra.ExactArgs(len(what))(cmd, args); err != nil {
			return err
		}
		for at, arg := range args {
			if err := kitchenName(what[at], arg); err != nil {
				return err
			}
		}
		return nil
	}
}

func kitchenName(what, arg string) error {
	if arg == "" || arg == "." || arg == ".." || strings.Contains(arg, "/") {
		return fmt.Errorf("%q does not name a %s", arg, what)
	}
	return nil
}

// writeFollowed prints how a followed job ended: with --json the Kitchen's
// last answer about it, else text. A job that failed is printed with --json
// too, before its error ends the command.
func writeFollowed(config commandConfig, opts *rootOptions, text string, followed kitchenFollowed, err error) error {
	if err != nil {
		if followed.answer != nil && opts.output == outputJSON {
			if err := writeKitchenAnswer(config, opts, "", followed.answer); err != nil {
				return err
			}
		}
		return err
	}
	return writeKitchenAnswer(config, opts, text, followed.answer)
}

// writeKitchenAnswer prints what the Kitchen answered: as JSON with --json or
// --output json, else the text the command made of it.
func writeKitchenAnswer(config commandConfig, opts *rootOptions, text string, answer any) error {
	return writeOutput(config.stdout, opts.output, text, answer)
}
