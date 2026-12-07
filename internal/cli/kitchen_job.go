package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strconv"
	"strings"
	"text/tabwriter"

	"github.com/spf13/cobra"
)

// kitchenJobList is the Kitchen's answer to GET /api/cli/jobs: the rows of
// the job list page.
type kitchenJobList struct {
	Running     []kitchenJobRow `json:"running"`
	Past        []kitchenJobRow `json:"past"`
	GitHubError *string         `json:"github_error"`
}

type kitchenJobRow struct {
	ID         int64   `json:"id"`
	Kind       string  `json:"kind"`
	State      string  `json:"state"`
	Machine    string  `json:"machine"`
	Repository string  `json:"repository"`
	Login      *string `json:"login"`
	StartedAt  *string `json:"started_at"`
	Seconds    *int64  `json:"seconds"`
}

func newKitchenJobCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "job",
		Short: "The Kitchen's jobs: launches, stops and deletes",
	}
	command.AddCommand(newKitchenJobListCommand(config, opts), newKitchenJobShowCommand(config, opts))
	return command
}

func newKitchenJobListCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "list",
		Short: "List the jobs you see, running first, as the Kitchen's job page does",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var list kitchenJobList
			answer, err := kitchen.read(cmd.Context(), "/api/cli/jobs", &list)
			if err != nil {
				return err
			}
			if list.GitHubError != nil && opts.output == outputText {
				fmt.Fprintln(config.stderr, *list.GitHubError)
			}
			return writeKitchenAnswer(config, opts, kitchenJobTable(list), answer)
		},
	}
}

func kitchenJobTable(list kitchenJobList) string {
	if len(list.Running)+len(list.Past) == 0 {
		return "No jobs."
	}
	var builder strings.Builder
	table := tabwriter.NewWriter(&builder, 0, 0, 2, ' ', 0)
	fmt.Fprintln(table, "JOB\tKIND\tSTATE\tBOX\tREPOSITORY\tBY\tSTARTED\tTOOK")
	for _, row := range append(list.Running, list.Past...) {
		took := "-"
		if row.Seconds != nil {
			took = strconv.FormatInt(*row.Seconds, 10) + "s"
		}
		fmt.Fprintf(table, "%d\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n", row.ID, row.Kind, row.State, row.Machine, row.Repository, orDashPointer(row.Login), orDashPointer(row.StartedAt), took)
	}
	_ = table.Flush()
	return strings.TrimRight(builder.String(), "\n")
}

func orDashPointer(s *string) string {
	if s == nil {
		return "-"
	}
	return orDash(*s)
}

func newKitchenJobShowCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var follow bool
	command := &cobra.Command{
		Use:   "show <job>",
		Short: "Show a job and its log; --follow prints the log as it grows until the job ends",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			id, err := strconv.ParseInt(args[0], 10, 64)
			if err != nil || id <= 0 {
				return fmt.Errorf("%q is no job number; `sc kitchen job list` shows them", args[0])
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			if follow {
				var job kitchenJob
				if _, err := kitchen.call(cmd.Context(), http.MethodGet, fmt.Sprintf("/api/cli/jobs/%d", id), nil, &job); err != nil {
					return err
				}
				ended, err := kitchen.follow(cmd.Context(), kitchenJobRef{Job: job.ID, Kind: job.Kind, Machine: job.Machine})
				return writeFollowed(config, opts, kitchenJobHeading(ended.kitchenJob), ended, err)
			}
			answer, job, err := wholeKitchenJob(cmd.Context(), kitchen, id)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, kitchenJobText(job), answer)
		},
	}
	command.Flags().BoolVar(&follow, "follow", false, "Print the log to stderr as it grows, until the job ends; a failed job exits non-zero")
	return command
}

// wholeKitchenJob reads a job with every line of its log. The Kitchen answers
// at most a page of lines at a time, so it asks again after the last line it
// got until a page comes back empty. It returns the job as the Kitchen's last
// answer gave it, with the lines of every page in "lines" as they came, and
// what sc read out of that.
func wholeKitchenJob(ctx context.Context, kitchen kitchenClient, id int64) (json.RawMessage, kitchenJob, error) {
	var lines []json.RawMessage
	var after int64
	for {
		var page struct {
			Lines []json.RawMessage `json:"lines"`
		}
		answer, err := kitchen.read(ctx, fmt.Sprintf("/api/cli/jobs/%d?after=%d", id, after), &page)
		if err != nil {
			return nil, kitchenJob{}, err
		}
		if len(page.Lines) > 0 {
			var last struct {
				ID int64 `json:"id"`
			}
			if err := json.Unmarshal(page.Lines[len(page.Lines)-1], &last); err != nil {
				return nil, kitchenJob{}, fmt.Errorf("a line of job %d is not readable: %w", id, err)
			}
			lines, after = append(lines, page.Lines...), last.ID
			continue
		}
		if len(lines) > 0 {
			var fields map[string]json.RawMessage
			if err := json.Unmarshal(answer, &fields); err != nil {
				return nil, kitchenJob{}, fmt.Errorf("job %d is not readable: %w", id, err)
			}
			if fields["lines"], err = json.Marshal(lines); err != nil {
				return nil, kitchenJob{}, err
			}
			if answer, err = json.Marshal(fields); err != nil {
				return nil, kitchenJob{}, err
			}
		}
		var job kitchenJob
		if err := json.Unmarshal(answer, &job); err != nil {
			return nil, kitchenJob{}, fmt.Errorf("job %d is not readable: %w", id, err)
		}
		return answer, job, nil
	}
}

func kitchenJobHeading(job kitchenJob) string {
	if job.Failure != "" {
		return fmt.Sprintf("Job %d, %s of Box %s: %s (%s).", job.ID, job.Kind, job.Machine, job.State, job.Failure)
	}
	return fmt.Sprintf("Job %d, %s of Box %s: %s.", job.ID, job.Kind, job.Machine, job.State)
}

// kitchenJobText is a job as the job page shows it: how it stands, its log
// by phase, and the ways into the Box when the Kitchen gives them.
func kitchenJobText(job kitchenJob) string {
	lines := []string{kitchenJobHeading(job)}
	names := map[int]string{}
	for _, phase := range job.Phases {
		names[phase.N] = phase.Name
	}
	shown := -1
	for _, line := range job.Lines {
		if line.Phase != shown && line.Phase > 0 {
			lines = append(lines, fmt.Sprintf("== %d. %s", line.Phase, names[line.Phase]))
			shown = line.Phase
		}
		lines = append(lines, line.Text)
	}
	var links struct {
		PairingURL  string `json:"pairing_url"`
		AppLink     string `json:"app_link"`
		MinutesLeft int64  `json:"minutes_left"`
	}
	if len(job.Links) > 0 && json.Unmarshal(job.Links, &links) == nil && links.PairingURL != "" {
		lines = append(lines, fmt.Sprintf("Pairing URL: %s", links.PairingURL))
		if links.AppLink != "" {
			lines = append(lines, fmt.Sprintf("App link: %s", links.AppLink))
		}
		lines = append(lines, fmt.Sprintf("The pairing link is valid for %d more minutes.", links.MinutesLeft))
	}
	return strings.Join(lines, "\n")
}
