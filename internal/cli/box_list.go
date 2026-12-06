package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"text/tabwriter"

	"github.com/spf13/cobra"
)

// kitchenBoxRow is a Box as GET /api/cli/boxes lists it and GET
// /api/cli/boxes/{box} shows it: the row the Box list page renders.
type kitchenBoxRow struct {
	Machine string `json:"machine"`
	Path    string `json:"path"`
	Target  struct {
		Label string `json:"label"`
	} `json:"target"`
	Title      string `json:"title"`
	IssueState string `json:"issue_state"`
	Launcher   string `json:"launcher"`
	Mine       bool   `json:"mine"`
	Reach      bool   `json:"reach"`
	State      string `json:"state"`
	LaunchedAt string `json:"launched_at"`
	LastLaunch string `json:"last_launch"`
	PairedAt   string `json:"paired_at"`
	Work       string `json:"work"`
	Job        *struct {
		ID    int64  `json:"id"`
		Kind  string `json:"kind"`
		State string `json:"state"`
	} `json:"job"`
	HerdrLink string `json:"herdr_link"`
	// LaunchJob and Pairing are in GET /api/cli/boxes/{box} only.
	LaunchJob *int64 `json:"launch_job"`
	Pairing   *struct {
		PairingURL  string `json:"pairing_url"`
		AppLink     string `json:"app_link"`
		MinutesLeft int    `json:"minutes_left"`
	} `json:"pairing"`
}

// kitchenArchiveSummary is a deleted Box's archive as the deleted view lists it.
type kitchenArchiveSummary struct {
	ID      int64  `json:"id"`
	Machine string `json:"machine"`
	Target  struct {
		Label string `json:"label"`
	} `json:"target"`
	Title     string `json:"title"`
	Login     string `json:"login"`
	Bytes     int64  `json:"bytes"`
	DeletedAt string `json:"deleted_at"`
	KeepDays  int    `json:"keep_days"`
	Download  bool   `json:"download"`
}

type kitchenBoxList struct {
	View            string                  `json:"view"`
	Boxes           []kitchenBoxRow         `json:"boxes"`
	Archives        []kitchenArchiveSummary `json:"archives"`
	SandcastleError string                  `json:"sandcastle_error"`
	GitHubError     string                  `json:"github_error"`
}

// boxWork is what the last work check of a Box found, in the words of the
// Kitchen's Box buttons.
func boxWork(work string) string {
	switch work {
	case "clean":
		return "work all pushed"
	case "not_pushed":
		return "work not pushed"
	default:
		return "no work check since the last launch"
	}
}

func newBoxListCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var others, deleted bool
	command := &cobra.Command{
		Use:   "list",
		Short: "List Boxes: your own, other people's, or deleted ones",
		Long: "List the Boxes the Kitchen's Box list shows. Without a flag, your own Boxes.\n" +
			"--others lists other people's Boxes in repositories you can read on GitHub.\n" +
			"--deleted lists the archives of deleted Boxes you may read.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			view := "mine"
			switch {
			case others:
				view = "others"
			case deleted:
				view = "deleted"
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var raw json.RawMessage
			if _, err := kitchen.call(cmd.Context(), http.MethodGet, "/api/cli/boxes?view="+view, nil, &raw); err != nil {
				return err
			}
			var list kitchenBoxList
			if err := json.Unmarshal(raw, &list); err != nil {
				return fmt.Errorf("the Kitchen's Box list is not readable: %w", err)
			}
			for _, warning := range []string{list.SandcastleError, list.GitHubError} {
				if warning != "" {
					fmt.Fprintln(config.stderr, warning)
				}
			}
			return writeKitchenAnswer(config, opts, boxListText(list), raw)
		},
	}
	command.Flags().BoolVar(&others, "others", false, "list other people's Boxes in repositories you can read")
	command.Flags().BoolVar(&deleted, "deleted", false, "list the archives of deleted Boxes")
	command.MarkFlagsMutuallyExclusive("others", "deleted")
	return command
}

func boxListText(list kitchenBoxList) string {
	var builder strings.Builder
	table := tabwriter.NewWriter(&builder, 0, 0, 2, ' ', 0)
	switch {
	case list.View == "deleted" && len(list.Archives) == 0:
		return "No deleted Boxes whose archives you may read."
	case list.View == "deleted":
		fmt.Fprintln(table, "ARCHIVE\tBOX\tTARGET\tLAUNCHER\tDELETED\tTITLE")
		for _, archive := range list.Archives {
			fmt.Fprintf(table, "%d\t%s\t%s\t%s\t%s\t%s\n", archive.ID, archive.Machine, archive.Target.Label, orDash(archive.Login), orDash(archive.DeletedAt), orDash(archive.Title))
		}
	case len(list.Boxes) == 0 && list.View == "others":
		return "No Boxes of other people in repositories you can read."
	case len(list.Boxes) == 0:
		return "You have no Boxes. `sc box launch <target>` launches one."
	default:
		fmt.Fprintln(table, "BOX\tSTATE\tTARGET\tLAUNCHER\tWORK\tJOB\tTITLE")
		for _, row := range list.Boxes {
			fmt.Fprintf(table, "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", row.Machine, row.State, row.Target.Label, orDash(row.Launcher), boxWorkShort(row.Work), boxJobText(row), orDash(row.Title))
		}
	}
	_ = table.Flush()
	return strings.TrimRight(builder.String(), "\n")
}

func boxWorkShort(work string) string {
	switch work {
	case "clean":
		return "pushed"
	case "not_pushed":
		return "not pushed"
	default:
		return "-"
	}
}

func boxJobText(row kitchenBoxRow) string {
	if row.Job == nil {
		return "-"
	}
	return fmt.Sprintf("%s %s", row.Job.Kind, row.Job.State)
}

// readKitchenBox reads GET /api/cli/boxes/{box}: the Kitchen's answer as it
// came, and the row read out of it.
func readKitchenBox(ctx context.Context, kitchen kitchenClient, machine string) (json.RawMessage, kitchenBoxRow, error) {
	var raw json.RawMessage
	if _, err := kitchen.call(ctx, http.MethodGet, "/api/cli/boxes/"+url.PathEscape(machine), nil, &raw); err != nil {
		return nil, kitchenBoxRow{}, err
	}
	var row kitchenBoxRow
	if err := json.Unmarshal(raw, &row); err != nil {
		return nil, kitchenBoxRow{}, fmt.Errorf("the Kitchen's answer about Box %s is not readable: %w", machine, err)
	}
	return raw, row, nil
}

func newBoxShowCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "show <box>",
		Short: "Show one Box, with the pairing links you asked for",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			raw, row, err := readKitchenBox(cmd.Context(), kitchen, args[0])
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, boxShowText(kitchen.base, row), raw)
		},
	}
}

func boxShowText(base string, row kitchenBoxRow) string {
	var builder strings.Builder
	table := tabwriter.NewWriter(&builder, 0, 0, 2, ' ', 0)
	line := func(label, value string) { fmt.Fprintf(table, "%s\t%s\n", label, value) }
	line("Box", row.Machine)
	line("Target", row.Target.Label+titleSuffix(row.Title))
	if row.IssueState != "" {
		line("Issue", row.IssueState)
	}
	launcher := orDash(row.Launcher)
	if row.Mine {
		launcher += " (you)"
	}
	line("Launcher", launcher)
	line("State", row.State)
	line("Path", row.Path)
	launched := row.LaunchedAt
	if row.LastLaunch != "" {
		launched += fmt.Sprintf(" (last launch %s)", row.LastLaunch)
	}
	line("Launched", launched)
	line("Work", boxWork(row.Work))
	line("Job", boxJobText(row))
	if row.LaunchJob != nil {
		line("Launch log", fmt.Sprintf("sc box log %s", row.Machine))
	}
	if row.Reach {
		line("Terminal", fmt.Sprintf("%s/boxes/%s/terminal", base, url.PathEscape(row.Machine)))
	}
	if row.Pairing != nil {
		line("Pairing", fmt.Sprintf("%s (%d minutes left)", row.Pairing.PairingURL, row.Pairing.MinutesLeft))
		line("App link", row.Pairing.AppLink)
	} else if row.Reach {
		line("Pairing", fmt.Sprintf("none asked for; `sc box pair %s` asks", row.Machine))
	}
	if row.HerdrLink != "" {
		line("herdr", row.HerdrLink)
	}
	_ = table.Flush()
	return strings.TrimRight(builder.String(), "\n")
}

func titleSuffix(title string) string {
	if title == "" {
		return ""
	}
	return fmt.Sprintf(" (%s)", title)
}

func newBoxLogCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var follow bool
	command := &cobra.Command{
		Use:   "log <box>",
		Short: "Print a Box's launch log",
		Long: "Print the log of a Box's newest launch, by phase.\n" +
			"With --follow, print it to stderr as it grows until the launch ends, then the job.",
		Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			_, row, err := readKitchenBox(cmd.Context(), kitchen, args[0])
			if err != nil {
				return err
			}
			if row.LaunchJob == nil {
				return fmt.Errorf("Box %s has no launch job", row.Machine)
			}
			if follow {
				job, err := kitchen.follow(cmd.Context(), kitchenJobRef{Job: *row.LaunchJob, Kind: "launch", Machine: row.Machine})
				if err != nil {
					return err
				}
				return writeKitchenAnswer(config, opts, fmt.Sprintf("The launch of Box %s is %s (job %d).", row.Machine, job.State, job.ID), job)
			}
			job, err := readKitchenJobLog(cmd.Context(), kitchen, *row.LaunchJob)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, jobLogText(row.Machine, job), job)
		},
	}
	command.Flags().BoolVar(&follow, "follow", false, "print the log as it grows until the launch ends")
	return command
}

// readKitchenJobLog reads a job with every line it has so far. The Kitchen
// sends a limited number of lines an answer, so it asks again after the last
// line it got until an answer brings none.
func readKitchenJobLog(ctx context.Context, kitchen kitchenClient, id int64) (kitchenJob, error) {
	var whole kitchenJob
	var after int64
	for {
		var page kitchenJob
		if _, err := kitchen.call(ctx, http.MethodGet, fmt.Sprintf("/api/cli/jobs/%d?after=%d", id, after), nil, &page); err != nil {
			return kitchenJob{}, err
		}
		lines := append(whole.Lines, page.Lines...)
		whole = page
		whole.Lines = lines
		if len(page.Lines) == 0 {
			return whole, nil
		}
		after = page.Lines[len(page.Lines)-1].ID
	}
}

func jobLogText(machine string, job kitchenJob) string {
	names := map[int]string{}
	for _, phase := range job.Phases {
		names[phase.N] = phase.Name
	}
	var builder strings.Builder
	shown := -1
	for _, line := range job.Lines {
		if line.Phase != shown && line.Phase > 0 {
			fmt.Fprintf(&builder, "== %d. %s\n", line.Phase, names[line.Phase])
			shown = line.Phase
		}
		fmt.Fprintln(&builder, line.Text)
	}
	switch job.State {
	case "failed":
		fmt.Fprintf(&builder, "The launch of Box %s failed: %s.", machine, firstNonEmptyString(job.Failure, "no reason given"))
	case "done":
		fmt.Fprintf(&builder, "The launch of Box %s is done.", machine)
	default:
		fmt.Fprintf(&builder, "The launch of Box %s is %s; `sc box log %s --follow` follows it.", machine, job.State, machine)
	}
	return builder.String()
}
