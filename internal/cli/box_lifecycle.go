package cli

import (
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"

	"github.com/spf13/cobra"
)

func newBoxLaunchCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var detach, another, yes bool
	var thread kitchenFirstThread
	var linkTo string
	command := &cobra.Command{
		Use:   "launch <target | link>",
		Short: "Launch the Box for a Launch Target, or for an X post or article, and follow the launch",
		Long: "Launch the Box for a Launch Target, as the Kitchen's Launch button does, and follow the launch " +
			"until the Box is ready. The target is a GitHub URL, owner/repo, owner/repo#n, or an issue number " +
			"of the clone you are in. Without --new it is your first Box for the target: one that is ready already " +
			"is not launched again, and one that is launching is followed; the answer says so. " +
			"--new launches another Box beside the ones you have, named <first Box>-i2, -i3 and so on; " +
			"an issue's or a pull request's works on a branch of its own, box/<its name>, a pull request's started from its head. " +
			"A retry of --new within one run never makes a second Box, and a Kitchen too old for --new is an error. " +
			"Unlike `sc connect <target>`, it needs no Tenant Access and opens no shell. " +
			"With --message the Box's first thread is yours, in place of the one that asks the agent to read " +
			"the issue or pull request; a repository's Box starts it too. The Kitchen refuses a message for a " +
			"Box that is ready or launching already. --link-to says which of your Workstations links the Box " +
			"(auto: your rules decide; none: no Workstation); the Box keeps the choice at a relaunch. " +
			"The link of an X post or a web article launches a Box for the link (a Link Box, with no GitHub token): " +
			"sc shows the Kitchen's preview (its title and summary are a model's reading of a stranger's text) and " +
			"opens the proposed prompt in $VISUAL or $EDITOR; the saved text is the Box's first message. " +
			"--yes launches with the Kitchen's prompt and --message with yours, without the editor.",
		Example: "  sc box launch moyn-dev/widgets#3\n  sc box launch 3 --detach --json\n  sc box launch moyn-dev/widgets#3 --new\n" +
			"  sc box launch moyn-dev/widgets#3 --message 'Fix the flaky test' --title 'Flaky test'\n  sc box launch moyn-dev/widgets#3 --link-to laptop\n" +
			"  sc box launch https://x.com/ada/status/1870000000000000020\n  sc box launch https://example.com/post --yes",
		Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			ctx := cmd.Context()
			target := args[0]
			if isIssueNumber(target) {
				var err error
				if target, err = cloneTarget(ctx, target); err != nil {
					return err
				}
			}
			kitchen, err := kitchenFor(ctx, config)
			if err != nil {
				return err
			}
			if isWebLink(target) {
				preview, ok, err := previewLink(ctx, kitchen, target)
				if err != nil {
					return err
				}
				if ok {
					if another || thread.Title != "" || thread.Model != "" || cmd.Flags().Changed("link-to") {
						return errors.New("--new, --title, --model and --link-to do not apply to a link: you have one Box per link")
					}
					fmt.Fprint(config.stderr, linkPreviewText(preview))
					if thread.Message, err = linkPrompt(config, preview, thread.Message, yes); err != nil {
						return err
					}
					target = preview.URL
				}
			}
			var box kitchenBox
			if thread.Message == "" && (thread.Title != "" || thread.Model != "") {
				return errors.New("--title and --model go with --message")
			}
			body := kitchenLaunchBody(target, thread)
			if cmd.Flags().Changed("link-to") {
				if linkTo = strings.TrimSpace(linkTo); linkTo == "" {
					return errors.New("--link-to takes auto, none or the name of one of your Workstations")
				}
				body["link_to"] = linkTo
			}
			if another {
				// One key for this run: the retries of launchWith send it again, and the
				// Kitchen answers them with the Box the first one made.
				if body["request_id"], err = newKitchenRequestID(); err != nil {
					return err
				}
				body["new"] = true
			}
			if !detach {
				// launch follows the launch job to its end, so the Box is ready.
				var failed kitchenFollowed
				if box, failed, err = kitchen.launchWith(ctx, body); err != nil {
					return writeFollowed(config, opts, "", failed, err)
				}
				box.State = "ready"
			} else {
				if _, err = kitchen.call(ctx, http.MethodPost, "/api/cli/launches", body, &box); err == nil {
					err = kitchenAnsweredNew(body, box)
				}
			}
			if err != nil {
				return err
			}
			if box.State == "launching" {
				said := box.Note
				if said == "" {
					said = fmt.Sprintf("Launching Box %s: job %d.", box.Machine, box.Job)
				}
				return writeKitchenAnswer(config, opts, fmt.Sprintf("%s Follow it with `sc kitchen job show %d --follow`.", said, box.Job), box)
			}
			ready := fmt.Sprintf("Box %s is ready. Connect with `sc connect %s`.", box.Machine, box.Path)
			if box.Note != "" {
				ready = box.Note + "\n" + ready
			}
			return writeKitchenAnswer(config, opts, ready, box)
		},
	}
	command.Flags().BoolVar(&detach, "detach", false, "print the launch job and return without following it")
	command.Flags().BoolVarP(&yes, "yes", "y", false, "for a link: launch with the Kitchen's prompt, without the editor")
	command.Flags().BoolVar(&another, "new", false, "launch another Box for the target, beside the ones you have")
	command.Flags().StringVar(&thread.Message, "message", "", "start the Box's first thread with this message, in place of the default one")
	command.Flags().StringVar(&thread.Title, "title", "", "the title of that thread (default #<n>, PR #<n>, or the repository's name)")
	command.Flags().StringVar(&linkTo, "link-to", "", "which Workstation links the Box: auto (your rules), none, or the name of one of your Workstations; without it sc sends none and the Kitchen decides (Automatic for a new Box)")
	command.Flags().StringVar(&thread.Model, "model", "", "the model of that thread: claude-opus-5-5 (default), gpt-…, or provider/model")
	return command
}

func newBoxStopCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var detach bool
	command := &cobra.Command{
		Use:   "stop <box>",
		Short: "Stop your Box through the Kitchen, with its work check",
		Long: "Stop one of your Boxes, as the Kitchen's Stop button does. The Kitchen first checks whether every " +
			"clone on the Box has its commits pushed and notes what it found, which `sc box delete` shows. " +
			"sc follows the stop job until it ends. If the Box has an unfinished job already, sc follows that " +
			"job instead. `sc stop <machine>` is different: it stops the Machine through Incus, with no work check.",
		Example: "  sc box stop alice-widgets-3\n  sc box stop alice-widgets-3 --detach --json",
		Args:    kitchenNames("Box"),
		RunE: func(cmd *cobra.Command, args []string) error {
			return startBoxJob(cmd, config, opts, http.MethodPost, "/api/cli/boxes/"+url.PathEscape(args[0])+"/stop", detach)
		},
	}
	command.Flags().BoolVar(&detach, "detach", false, "print the stop job and return without following it")
	return command
}

// boxWorkWords is what the last stop through the Kitchen found of a Box's
// work, in the words of the Box list's buttons.
var boxWorkWords = map[string]string{
	"clean":      "work all pushed",
	"not_pushed": "work not pushed",
}

func newBoxDeleteCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var detach, yes bool
	command := &cobra.Command{
		Use:   "delete <box>",
		Short: "Delete your Box through the Kitchen, which archives its sessions first",
		Long: "Delete one of your Boxes, as the Kitchen's Delete button does. The Kitchen archives the Box's agent " +
			"sessions first and deletes the Machine only once the archive is verified. Commits that are not pushed " +
			"are lost. sc asks first and shows what the last `sc box stop` found of the work. Without a terminal " +
			"it refuses unless --yes is given. `sc delete <machine>` is different: it deletes the Machine through " +
			"Incus, with no archive.",
		Example: "  sc box delete alice-widgets-3\n  sc box delete alice-widgets-3 --yes --json",
		Args:    kitchenNames("Box"),
		RunE: func(cmd *cobra.Command, args []string) error {
			machine := args[0]
			path := "/api/cli/boxes/" + url.PathEscape(machine)
			if !yes {
				refusal := "refusing to delete Box " + machine + " without --yes"
				// Refused before the first request, so no sign-in happens for nothing.
				if !isTerminalInput(config) {
					return errors.New(refusal)
				}
				kitchen, err := kitchenFor(cmd.Context(), config)
				if err != nil {
					return err
				}
				var box struct {
					Work *string `json:"work"`
				}
				if _, err := kitchen.call(cmd.Context(), http.MethodGet, path, nil, &box); err != nil {
					return err
				}
				work := "no work check since the last launch (`sc box stop` runs one)"
				if box.Work != nil {
					work = firstNonEmptyString(boxWorkWords[*box.Work], *box.Work)
				}
				prompt := fmt.Sprintf("Delete %s? Its agent sessions are archived first. Commits that are not pushed are lost. (%s)", machine, work)
				if _, err := confirmMissingYes(config, prompt, refusal); err != nil {
					return err
				}
			}
			return startBoxJob(cmd, config, opts, http.MethodDelete, path, detach)
		},
	}
	command.Flags().BoolVarP(&yes, "yes", "y", false, "delete without asking")
	command.Flags().BoolVar(&detach, "detach", false, "print the delete job and return without following it")
	return command
}

// startBoxJob starts a stop or delete job and follows it to its end, or
// prints it with detach. A Box with an unfinished job already is answered
// with that job, which sc follows instead.
func startBoxJob(cmd *cobra.Command, config commandConfig, opts *rootOptions, method, path string, detach bool) error {
	ctx := cmd.Context()
	kitchen, err := kitchenFor(ctx, config)
	if err != nil {
		return err
	}
	var started kitchenJobRef
	_, err = kitchen.call(ctx, method, path, nil, &started)
	var refusal *kitchenError
	if errors.As(err, &refusal) && refusal.busy != nil {
		fmt.Fprintf(config.stderr, "%s sc follows that %s job instead.\n", refusal.message, refusal.busy.Kind)
		started, err = *refusal.busy, nil
	}
	if err != nil {
		return err
	}
	if detach {
		return writeKitchenAnswer(config, opts, fmt.Sprintf("Box %s: %s job %d. Follow it with `sc kitchen job show %d --follow`.", started.Machine, started.Kind, started.Job, started.Job), started)
	}
	done := "The job of Box %s is done."
	if words, known := kitchenJobWords[started.Kind]; known {
		done = words.done
	}
	job, err := kitchen.follow(ctx, started)
	return writeFollowed(config, opts, fmt.Sprintf(done, started.Machine), job, err)
}
