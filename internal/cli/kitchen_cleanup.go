package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"strings"

	"github.com/spf13/cobra"
)

// kitchenCleanup is what `GET /api/cli/cleanup` answers: the props of the
// Cleanup page.
type kitchenCleanup struct {
	Mode          string  `json:"mode"`
	ModeSetBy     *string `json:"mode_set_by"`
	ModeSetAt     *string `json:"mode_set_at"`
	CanAdminister bool    `json:"can_administer"`
	Rules         struct {
		IdleDays    string  `json:"idle_days"`
		StoppedDays string  `json:"stopped_days"`
		ClosedDays  string  `json:"closed_days"`
		EveryHours  string  `json:"every_hours"`
		Error       *string `json:"error"`
	} `json:"rules"`
	Running bool `json:"running"`
	Runs    []struct {
		Mode      string  `json:"mode"`
		By        *string `json:"by"`
		State     string  `json:"state"`
		Summary   *string `json:"summary"`
		StartedAt string  `json:"started_at"`
		Notes     []struct {
			Machine string  `json:"machine"`
			What    string  `json:"what"`
			Why     *string `json:"why"`
		} `json:"notes"`
	} `json:"runs"`
	Boxes []struct {
		Machine     string  `json:"machine"`
		State       string  `json:"state"`
		LastUsed    *string `json:"last_used"`
		Action      string  `json:"action"`
		Due         *string `json:"due"`
		Why         string  `json:"why"`
		NeedsPerson bool    `json:"needs_person"`
		Note        *string `json:"note"`
	} `json:"boxes"`
	SandcastleError *string `json:"sandcastle_error"`
}

// kitchenCleanupModes says what each mode does, in the page's words.
var kitchenCleanupModes = map[string]string{
	"off":    "Cleanup is off: a Box stays until its launcher deletes it.",
	"report": "Cleanup only reports: nothing is stopped or deleted, and `sc kitchen cleanup show` says what would be.",
	"act":    "Cleanup is on: idle Boxes are stopped, and stopped Boxes with all work pushed are deleted.",
}

// readCleanup asks for Cleanup as the page shows it: raw for --json, and read
// into kitchenCleanup for the text.
func readCleanup(ctx context.Context, kitchen kitchenClient) (json.RawMessage, kitchenCleanup, error) {
	var raw json.RawMessage
	var cleanup kitchenCleanup
	if _, err := kitchen.call(ctx, http.MethodGet, "/api/cli/cleanup", nil, &raw); err != nil {
		return nil, cleanup, err
	}
	if err := json.Unmarshal(raw, &cleanup); err != nil {
		return nil, cleanup, fmt.Errorf("the Kitchen's answer about Cleanup is not readable: %w", err)
	}
	return raw, cleanup, nil
}

func newKitchenCleanupCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "cleanup",
		Short: "Cleanup: its mode, rules and runs",
	}
	command.AddCommand(
		newKitchenCleanupShowCommand(config, opts),
		newKitchenCleanupSetModeCommand(config, opts),
		newKitchenCleanupRunCommand(config, opts),
	)
	return command
}

func newKitchenCleanupShowCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "show",
		Short: "Show Cleanup's mode, rules, runs and what happens next to each Box",
		Long:  "Show what the Kitchen's Cleanup page shows: the mode, the rules, the recent runs, and what happens next to each Box you may see. A Box of a repository you cannot read is not named, and without a GitHub grant only your own Boxes are.",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			raw, cleanup, err := readCleanup(cmd.Context(), kitchen)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, cleanupText(cleanup), raw)
		},
	}
}

func cleanupText(c kitchenCleanup) string {
	var b strings.Builder
	fmt.Fprintf(&b, "Mode: %s. %s\n", c.Mode, kitchenCleanupModes[c.Mode])
	if c.ModeSetBy != nil {
		fmt.Fprintf(&b, "Set by %s at %s.\n", *c.ModeSetBy, cleanupWord(c.ModeSetAt))
	} else {
		fmt.Fprintln(&b, "Set by the deploy.")
	}
	if c.Rules.Error != nil {
		fmt.Fprintf(&b, "Rules: %s. Cleanup does nothing until the operator fixes it.\n", *c.Rules.Error)
	} else {
		fmt.Fprintf(&b, "Rules: every %s hours. Unused for %s days: stopped. Stopped for %s days, or %s when its issue or pull request is closed, with all work pushed: deleted.\n",
			c.Rules.EveryHours, c.Rules.IdleDays, c.Rules.StoppedDays, c.Rules.ClosedDays)
	}

	fmt.Fprintln(&b, "\nRuns:")
	if c.Running {
		fmt.Fprintln(&b, "  A run is going on right now.")
	}
	if len(c.Runs) == 0 {
		fmt.Fprintln(&b, "  none yet")
	}
	for _, run := range c.Runs {
		how := "report only"
		if run.Mode == "act" {
			how = "acting"
		}
		fmt.Fprintf(&b, "  %s  %s, by %s: %s", run.StartedAt, how, firstNonEmptyString(cleanupWord(run.By), "the scheduler"), run.State)
		if run.Summary != nil {
			fmt.Fprintf(&b, ": %s", *run.Summary)
		}
		fmt.Fprintln(&b)
		for _, note := range run.Notes {
			fmt.Fprintf(&b, "    %s: %s", note.Machine, note.What)
			if note.Why != nil {
				fmt.Fprintf(&b, " (%s)", *note.Why)
			}
			fmt.Fprintln(&b)
		}
	}

	if c.Mode != "off" {
		fmt.Fprintln(&b, "\nWhat happens next:")
		if c.SandcastleError != nil {
			fmt.Fprintf(&b, "  %s\n", *c.SandcastleError)
		} else if len(c.Boxes) == 0 {
			fmt.Fprintln(&b, "  no Box you may see")
		}
		for _, box := range c.Boxes {
			fmt.Fprintf(&b, "  %s (%s, last used %s): %s. %s", box.Machine, box.State,
				firstNonEmptyString(cleanupWord(box.LastUsed), "not known"), cleanupNext(box.Action, cleanupWord(box.Due), c.Mode), box.Why)
			if box.Note != nil {
				fmt.Fprintf(&b, ". %s", *box.Note)
			}
			if box.NeedsPerson {
				fmt.Fprintf(&b, ". Needs a person: `sc kitchen cleanup run %s` asks it again", box.Machine)
			}
			fmt.Fprintln(&b)
		}
	}
	return strings.TrimRight(b.String(), "\n")
}

func cleanupNext(action, due, mode string) string {
	would := ""
	if mode != "act" {
		would = "would be "
	}
	switch action {
	case "stop":
		return would + "stopped after " + due + ", unless someone works on it"
	case "delete":
		return would + "deleted after " + due
	}
	return "kept"
}

func cleanupWord(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}

func newKitchenCleanupSetModeCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var yes bool
	command := &cobra.Command{
		Use:       "set-mode <off|report|act>",
		Short:     "Set Cleanup's mode, for a Kitchen admin",
		Long:      "Set Cleanup's mode. It holds from now on, whatever the deploy says. Only a Kitchen admin may.\n\n  off     " + kitchenCleanupModes["off"] + "\n  report  " + kitchenCleanupModes["report"] + "\n  act     " + kitchenCleanupModes["act"] + "\n\nact asks first, unless --yes.",
		Args:      cobra.ExactArgs(1),
		ValidArgs: []string{"off", "report", "act"},
		RunE: func(cmd *cobra.Command, args []string) error {
			mode := args[0]
			if _, ok := kitchenCleanupModes[mode]; !ok {
				return fmt.Errorf("the mode is off, report or act, not %q", mode)
			}
			if mode == "act" && !yes {
				if _, err := confirmMissingYesNamed(config,
					"Stop and delete unused Boxes from now on, without asking?",
					"refusing to turn Cleanup on without --yes: it stops and deletes Boxes",
					"Cleanup's mode is unchanged"); err != nil {
					return err
				}
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var answer struct {
				Mode string `json:"mode"`
			}
			if _, err := kitchen.call(cmd.Context(), http.MethodPut, "/api/cli/cleanup/mode", map[string]string{"mode": mode}, &answer); err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, kitchenCleanupModes[answer.Mode], answer)
		},
	}
	command.Flags().BoolVarP(&yes, "yes", "y", false, "set act without asking")
	return command
}

func newKitchenCleanupRunCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var yes bool
	command := &cobra.Command{
		Use:   "run [<box>]",
		Short: "Run Cleanup now, for a Kitchen admin, or have it ask one Box again",
		Long:  "Start a run of Cleanup now, in its current mode, and return. `sc kitchen cleanup show` shows how the run went. Only a Kitchen admin may.\n\nWith a Box, Cleanup forgets that it failed to read that Box and asks it again. The Box must be one `sc kitchen cleanup show` names to you.\n\nIn mode act a run stops and deletes Boxes, so it asks first, unless --yes.",
		Args:  cobra.MaximumNArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			if len(args) == 1 {
				if err := kitchenName("Box", args[0]); err != nil {
					return err
				}
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			if !yes {
				_, cleanup, err := readCleanup(cmd.Context(), kitchen)
				if err != nil {
					return err
				}
				if cleanup.Mode == "act" {
					if _, err := confirmMissingYesNamed(config,
						"Cleanup is on: this run stops and deletes unused Boxes. Run it now?",
						"refusing to run Cleanup in mode act without --yes: the run stops and deletes Boxes",
						"no run was started"); err != nil {
						return err
					}
				}
			}
			path := "/api/cli/cleanup/runs"
			if len(args) == 1 {
				path = "/api/cli/cleanup/boxes/" + url.PathEscape(args[0]) + "/runs"
			}
			var answer struct {
				Started string `json:"started"`
			}
			if _, err := kitchen.call(cmd.Context(), http.MethodPost, path, nil, &answer); err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, cleanupStartedText(answer.Started, args), answer)
		},
	}
	command.Flags().BoolVarP(&yes, "yes", "y", false, "run in mode act without asking")
	return command
}

func cleanupStartedText(started string, args []string) string {
	again := ""
	if len(args) == 1 {
		again = " It asks " + args[0] + " again."
	}
	switch started {
	case "off":
		return "Cleanup is off, so nothing was run."
	case "busy":
		if again != "" {
			again = " It or the next one asks " + args[0] + " again."
		}
		return "A run of Cleanup is going on already." + again
	}
	return "A run of Cleanup was started." + again + " `sc kitchen cleanup show` shows how it went."
}
