package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"strconv"
	"strings"
	"time"

	"github.com/spf13/cobra"
)

// kitchenArchive is ArchiveSummary: a deleted Box's archive as the Kitchen's
// pages show it. Download says whether the file is the person's to fetch.
type kitchenArchive struct {
	ID       int64  `json:"id"`
	File     string `json:"file"`
	Machine  string `json:"machine"`
	Title    string `json:"title"`
	Login    string `json:"login"`
	Bytes    int64  `json:"bytes"`
	Deleted  string `json:"deleted_at"`
	KeepDays int64  `json:"keep_days"`
	Download bool   `json:"download"`
	Target   struct {
		Label string `json:"label"`
	} `json:"target"`
}

type kitchenArchiveShown struct {
	Archive  kitchenArchive `json:"archive"`
	Sessions []struct {
		Agent    string `json:"agent"`
		ID       string `json:"id"`
		Bytes    int64  `json:"bytes"`
		Modified int64  `json:"modified"`
		Subagent bool   `json:"subagent"`
	} `json:"sessions"`
	Brain *struct {
		State string `json:"state"`
		URL   string `json:"url"`
		Error string `json:"error"`
	} `json:"brain"`
}

type kitchenArchiveSession struct {
	Archive kitchenArchive `json:"archive"`
	Agent   string         `json:"agent"`
	Session struct {
		ID string `json:"id"`
	} `json:"session"`
	Clipped bool `json:"clipped"`
	Entries []struct {
		Kind  string `json:"kind"`
		At    string `json:"at"`
		Text  string `json:"text"`
		Name  string `json:"name"`
		Error bool   `json:"error"`
	} `json:"entries"`
}

type kitchenArchiveDownload struct {
	Archive int64  `json:"archive"`
	File    string `json:"file"`
	Bytes   int64  `json:"bytes"`
}

func newBoxArchiveCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "archive",
		Short: "The archive of a deleted Box: its agent sessions, and the file itself",
		Long: "The archive of a deleted Box, as the Kitchen's archive page shows it.\n" +
			"`sc box list --deleted` lists the archives you may read, with their numbers.",
	}
	command.AddCommand(
		newBoxArchiveShowCommand(config, opts),
		newBoxArchiveSessionCommand(config, opts),
		newBoxArchiveDownloadCommand(config, opts),
	)
	return command
}

func newBoxArchiveShowCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "show <archive>",
		Short: "Show a deleted Box's archive and the agent sessions in it",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			id, err := archiveID(args[0])
			if err != nil {
				return err
			}
			var shown kitchenArchiveShown
			answer, err := readArchive(cmd.Context(), config, id, "/api/cli/archives/"+id, &shown)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, archiveText(shown), answer)
		},
	}
}

func newBoxArchiveSessionCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var agent string
	command := &cobra.Command{
		Use:   "session <archive> <session>",
		Short: "Read one agent session of a deleted Box, redacted",
		Long: "Read one agent session of a deleted Box, redacted. --agent names the\n" +
			"session's agent as `sc box archive show` lists it: claude (the default), codex or agy.",
		Args: kitchenNames("archive", "session"),
		RunE: func(cmd *cobra.Command, args []string) error {
			id, err := archiveID(args[0])
			if err != nil {
				return err
			}
			if err := sessionAgent(agent); err != nil {
				return err
			}
			var session kitchenArchiveSession
			path := "/api/cli/archives/" + id + "/sessions/" + url.PathEscape(args[1]) + sessionQuery(agent, -1)
			answer, err := readArchive(cmd.Context(), config, id, path, &session)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, archiveSessionText(session), answer)
		},
	}
	command.Flags().StringVar(&agent, "agent", "", "The session's agent: claude (default), codex or agy")
	return command
}

func newBoxArchiveDownloadCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var file string
	var force bool
	command := &cobra.Command{
		Use:   "download <archive> [-o <file>]",
		Short: "Download a deleted Box's archive, a .tar.zst of its files",
		Long: "Download a deleted Box's archive: the Box's own files, not redacted, so only its\n" +
			"launcher and those who write to its repository may. Without -o the file takes the\n" +
			"Kitchen's name for it, in the current directory. sc replaces no file that is there\n" +
			"already, unless --force says to replace the one -o names. -o - writes the archive\n" +
			"to stdout and what sc says to stderr; it does not go with --json.",
		Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			id, err := archiveID(args[0])
			if err != nil {
				return err
			}
			if file == "-" && opts.output == outputJSON {
				return errors.New("-o - writes the archive to stdout, so it does not go with --json")
			}
			if file != "" && file != "-" && !force {
				if _, err := os.Lstat(file); err == nil {
					return fmt.Errorf("%s exists already; name another file with -o, or replace it with --force", file)
				}
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			written, err := kitchen.download(cmd.Context(), "/api/cli/archives/"+id+"/download", file, config.stdout)
			if err != nil {
				return archiveRefusal(err, id)
			}
			if written == "-" {
				fmt.Fprintf(config.stderr, "Wrote archive %s to stdout.\n", id)
				return nil
			}
			info, err := os.Stat(written)
			if err != nil {
				return err
			}
			number, _ := strconv.ParseInt(id, 10, 64)
			answer := kitchenArchiveDownload{Archive: number, File: written, Bytes: info.Size()}
			text := fmt.Sprintf("Wrote archive %s to %s (%s).", id, written, humanBytes(info.Size()))
			return writeKitchenAnswer(config, opts, text, answer)
		},
	}
	command.Flags().StringVarP(&file, "file", "o", "", "write the archive to this file, or to stdout with -")
	command.Flags().BoolVar(&force, "force", false, "replace the file -o names if it exists")
	return command
}

// readArchive asks the Kitchen for path and reads its answer into shape for
// the text. It returns the answer as the Kitchen sent it, for --json.
func readArchive(ctx context.Context, config commandConfig, id, path string, shape any) (json.RawMessage, error) {
	kitchen, err := kitchenFor(ctx, config)
	if err != nil {
		return nil, err
	}
	answer, err := kitchen.read(ctx, path, shape)
	return answer, archiveRefusal(err, id)
}

// archiveID checks that an archive is named by its number, as `sc box list
// --deleted` prints it, before a request goes out.
func archiveID(arg string) (string, error) {
	id, err := strconv.ParseUint(arg, 10, 64)
	if err != nil || id == 0 {
		return "", fmt.Errorf("an archive is named by its number, as `sc box list --deleted` prints it, not %q", arg)
	}
	return strconv.FormatUint(id, 10), nil
}

// archiveRefusal says what a 404 is here: no such archive, or not one the
// person may read, or for a download, not one the person may fetch.
func archiveRefusal(err error, id string) error {
	var refusal *kitchenError
	if errors.As(err, &refusal) && refusal.status == http.StatusNotFound {
		return fmt.Errorf("archive %s: there is no such archive or session, or it is not yours to read or download (%w)", id, err)
	}
	return err
}

func archiveText(shown kitchenArchiveShown) string {
	a := shown.Archive
	var b strings.Builder
	fmt.Fprintf(&b, "Archive %d: Box %s, %s, launched by %s\n", a.ID, a.Machine, a.Target.Label, firstNonEmptyString(a.Login, "a person who is gone"))
	if a.Title != "" {
		fmt.Fprintf(&b, "  %s\n", a.Title)
	}
	if a.KeepDays > 0 {
		fmt.Fprintf(&b, "Deleted %s. Archives are kept %d days.\n", firstNonEmptyString(a.Deleted, "-"), a.KeepDays)
	} else {
		fmt.Fprintf(&b, "Deleted %s. Archives are kept for good.\n", firstNonEmptyString(a.Deleted, "-"))
	}
	if a.Download {
		fmt.Fprintf(&b, "Download: %s, %s, with `sc box archive download %d`.\n", a.File, humanBytes(a.Bytes), a.ID)
	} else {
		b.WriteString("Download: only for the launcher and those who write to the repository.\n")
	}
	if brain := shown.Brain; brain != nil {
		fmt.Fprintf(&b, "Brain: %s\n", strings.Join(archiveWords(brain.State, brain.URL, brain.Error), ", "))
	}
	if len(shown.Sessions) == 0 {
		b.WriteString("No agent sessions.")
		return b.String()
	}
	b.WriteString("Sessions:")
	for _, session := range shown.Sessions {
		indent := "  "
		if session.Subagent {
			indent = "    "
		}
		modified := time.Unix(session.Modified, 0).UTC().Format("2006-01-02 15:04")
		agent := ""
		if session.Agent != "" {
			agent = session.Agent + "  "
		}
		fmt.Fprintf(&b, "\n%s%s  %s%s  %s", indent, session.ID, agent, modified, humanBytes(session.Bytes))
	}
	return b.String()
}

func archiveSessionText(session kitchenArchiveSession) string {
	var b strings.Builder
	agent := ""
	if session.Agent != "" {
		agent = " (" + session.Agent + ")"
	}
	fmt.Fprintf(&b, "Session %s%s of Box %s, archive %d", session.Session.ID, agent, session.Archive.Machine, session.Archive.ID)
	if session.Clipped {
		b.WriteString("\nThe session is long. This is its end.")
	}
	for _, entry := range session.Entries {
		label := strings.Join(archiveWords(entry.Kind, entry.Name), " ")
		if entry.Error {
			label += " (error)"
		}
		at := entry.At
		if parsed, err := time.Parse(time.RFC3339, entry.At); err == nil {
			at = parsed.UTC().Format("15:04:05")
		}
		fmt.Fprintf(&b, "\n\n%s\n", strings.Join(archiveWords(at, label), " "))
		b.WriteString("  " + strings.ReplaceAll(strings.TrimRight(entry.Text, "\n"), "\n", "\n  "))
	}
	return b.String()
}

func archiveWords(values ...string) []string {
	kept := values[:0:0]
	for _, value := range values {
		if value != "" {
			kept = append(kept, value)
		}
	}
	return kept
}
