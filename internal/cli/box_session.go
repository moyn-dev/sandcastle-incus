package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/url"
	"strings"
	"text/tabwriter"
	"time"

	"github.com/spf13/cobra"
)

// boxSessionPollInterval is how often `sc box session show --follow` reads
// the session again: as often as the session page does.
var boxSessionPollInterval = 3 * time.Second

// boxSessions is the Kitchen's answer to GET /api/cli/boxes/{box}/sessions.
type boxSessions struct {
	Machine  string             `json:"machine"`
	State    string             `json:"state"`
	Sessions []boxSessionListed `json:"sessions"`
	Limit    int                `json:"limit"`
	Error    *string            `json:"error"`
}

type boxSessionListed struct {
	// Agent is claude, codex or agy; a Kitchen from before agents were
	// listed sends none, and lists Claude Code's sessions only.
	Agent    string  `json:"agent"`
	ID       string  `json:"id"`
	Path     string  `json:"path"`
	Bytes    int64   `json:"bytes"`
	Modified int64   `json:"modified"`
	Parent   *string `json:"parent"`
	Subagent bool    `json:"subagent"`
}

// boxSessionRead is the Kitchen's answer to
// GET /api/cli/boxes/{box}/sessions/{session}: one read of a live session.
type boxSessionRead struct {
	Machine string           `json:"machine"`
	State   string           `json:"state"`
	Agent   string           `json:"agent"`
	Session string           `json:"session"`
	Chunk   *boxSessionChunk `json:"chunk"`
	Error   *string          `json:"error"`
	// answer is the read as the Kitchen sent it, which --json prints.
	answer json.RawMessage
}

// boxSessionChunk is the entries of the whole records between From and To.
// The next read goes on from To.
type boxSessionChunk struct {
	From       int64             `json:"from"`
	To         int64             `json:"to"`
	Size       int64             `json:"size"`
	Entries    []boxSessionEntry `json:"entries"`
	PassedOver int               `json:"passed_over"`
}

type boxSessionEntry struct {
	Kind  string `json:"kind"`
	At    string `json:"at"`
	Text  string `json:"text"`
	Name  string `json:"name"`
	Ref   string `json:"ref"`
	Error bool   `json:"error"`
}

// boxNotRunning says why the Kitchen read no session, in the session page's
// words.
var boxNotRunning = map[string]string{
	"stopped": "The Box is stopped. Its sessions are read from a running Box.",
	"absent":  "The Box is not on Sandcastle.",
	"unknown": "Sandcastle did not answer, so the Kitchen cannot tell whether the Box runs.",
}

func newBoxSessionCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "session",
		Short: "A Box's live agent sessions",
	}
	command.AddCommand(newBoxSessionListCommand(config, opts), newBoxSessionShowCommand(config, opts))
	return command
}

func newBoxSessionListCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "list <box>",
		Short: "List a Box's live agent sessions, newest first",
		Long: `List the Claude Code, Codex and agy sessions on a running Box, newest
first, Claude Code's each followed by its subagents. AGENT names each session's
agent; pass it to show with --agent. It shows what the Box's sessions page shows, to the
same people: the Box's launcher, and anyone who can read its repository.

It fails when the Box is not running or did not answer. With --json it prints
the Kitchen's answer first.`,
		Example: "  sc box session list alice-widgets-3\n  sc box session list alice-widgets-3 --json",
		Args:    kitchenNames("Box"),
		RunE: func(cmd *cobra.Command, args []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var listed boxSessions
			answer, err := kitchen.waiting(kitchenSessionsTimeout).read(cmd.Context(), "/api/cli/boxes/"+url.PathEscape(args[0])+"/sessions", &listed)
			if err != nil {
				return err
			}
			unread := boxSessionsUnread(listed.State, listed.Error)
			if unread != nil && opts.output != outputJSON {
				return unread
			}
			if err := writeKitchenAnswer(config, opts, boxSessionsText(listed), answer); err != nil {
				return err
			}
			return unread
		},
	}
}

func newBoxSessionShowCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var follow bool
	var from int64
	var agent string
	command := &cobra.Command{
		Use:   "show <box> <session>",
		Short: "Read one live session, and follow it with --follow",
		Long: `Read an agent session on a running Box: its prompts, replies, tool
calls and results, redacted as the session page shows them. --agent names the
session's agent as the list shows it: claude (the default), codex or agy.
Without --from it shows the transcript's end, at most its last 512 KiB.
--from 0 reads it from the start. An agy session's offset is a step of its
conversation, not a byte.

--follow reads the session again every three seconds, as the page does, and
prints what the agent wrote since, until the Box stops or you press Ctrl-C.
With --json and --follow, sc prints one line of JSON for each read that
brought something new.

It fails when the Box is not running, did not answer, or has no such session.`,
		Example: "  sc box session show alice-widgets-3 5f0c1d2e-aaaa-bbbb-cccc-0123456789ab\n  sc box session show alice-widgets-3 5f0c1d2e-aaaa-bbbb-cccc-0123456789ab --follow\n  sc box session show alice-widgets-3 5f0c1d2e-aaaa-bbbb-cccc-0123456789ab --from 0 --json\n  sc box session show alice-widgets-3 6b83cb4a-0605-4735-9a6c-0a813c4ea44f --agent agy",
		Args:    kitchenNames("Box", "session"),
		RunE: func(cmd *cobra.Command, args []string) error {
			offset := int64(-1)
			if cmd.Flags().Changed("from") {
				if from < 0 {
					return errors.New("--from is an offset into the transcript: 0 or more")
				}
				offset = from
			}
			if err := sessionAgent(agent); err != nil {
				return err
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			reader := boxSessionReader{
				kitchen: kitchen.waiting(kitchenSessionsTimeout),
				path:    "/api/cli/boxes/" + url.PathEscape(args[0]) + "/sessions/" + url.PathEscape(args[1]),
				agent:   agent,
				stdout:  config.stdout,
				stderr:  config.stderr,
				json:    opts.output == outputJSON,
			}
			read, err := reader.read(cmd.Context(), offset)
			if err != nil {
				return err
			}
			unread := boxSessionsUnread(read.State, read.Error)
			switch {
			case unread != nil && reader.json:
				if err := writeKitchenAnswer(config, opts, "", read.answer); err != nil {
					return err
				}
				return unread
			case unread != nil:
				return unread
			case follow:
				return reader.follow(cmd.Context(), read)
			}
			if err := writeKitchenAnswer(config, opts, boxSessionText(read), read.answer); err != nil {
				return err
			}
			reader.notes(read.Chunk)
			return nil
		},
	}
	command.Flags().BoolVar(&follow, "follow", false, "Keep reading what the agent writes until the Box stops or Ctrl-C")
	command.Flags().Int64Var(&from, "from", 0, "Read from this offset of the transcript, a byte or an agy step (default: its end)")
	command.Flags().StringVar(&agent, "agent", "", "The session's agent: claude (default), codex or agy")
	return command
}

// sessionAgents are the agents whose sessions the Kitchen reads from a
// Box's files.
var sessionAgents = []string{"claude", "codex", "agy"}

// sessionAgent refuses an --agent the Kitchen does not read. Empty is
// Claude Code's, which every Kitchen reads.
func sessionAgent(agent string) error {
	if agent == "" {
		return nil
	}
	for _, known := range sessionAgents {
		if agent == known {
			return nil
		}
	}
	return fmt.Errorf("--agent is one of %s, not %q", strings.Join(sessionAgents, ", "), agent)
}

// sessionQuery is the query of a session read: the agent, unless it is
// Claude Code's, so a Kitchen from before agents were listed answers as it
// did, and the offset when there is one.
func sessionQuery(agent string, offset int64) string {
	query := url.Values{}
	if agent != "" && agent != "claude" {
		query.Set("agent", agent)
	}
	if offset >= 0 {
		query.Set("from", fmt.Sprint(offset))
	}
	if len(query) == 0 {
		return ""
	}
	return "?" + query.Encode()
}

// listedAgent is a listed session's agent, Claude Code's when the Kitchen
// named none.
func listedAgent(agent string) string {
	if agent == "" {
		return "claude"
	}
	return agent
}

// boxSessionsUnread is why the Kitchen read nothing from the Box, or nil
// when it did.
func boxSessionsUnread(state string, failure *string) error {
	if state != "running" {
		reason, known := boxNotRunning[state]
		if !known {
			reason = fmt.Sprintf("The Box is %s.", state)
		}
		return errors.New(reason)
	}
	if failure != nil {
		return errors.New(*failure)
	}
	return nil
}

func boxSessionsText(listed boxSessions) string {
	if len(listed.Sessions) == 0 {
		return fmt.Sprintf("Box %s has no sessions.", listed.Machine)
	}
	var out strings.Builder
	table := tabwriter.NewWriter(&out, 0, 2, 2, ' ', 0)
	fmt.Fprintln(table, "SESSION\tAGENT\tMODIFIED\tSIZE\tPATH")
	for _, session := range listed.Sessions {
		id := session.ID
		if session.Subagent {
			id = "  " + id
		}
		modified := time.Unix(session.Modified, 0).Local().Format("2006-01-02 15:04")
		fmt.Fprintf(table, "%s\t%s\t%s\t%s\t%s\n", id, listedAgent(session.Agent), modified, boxSessionBytes(session.Bytes), session.Path)
	}
	_ = table.Flush()
	if listed.Limit > 0 && len(listed.Sessions) >= listed.Limit {
		fmt.Fprintf(&out, "The newest %d are shown.\n", listed.Limit)
	}
	return strings.TrimRight(out.String(), "\n")
}

func boxSessionText(read boxSessionRead) string {
	if read.Chunk == nil || len(read.Chunk.Entries) == 0 {
		return fmt.Sprintf("Session %s on Box %s shows nothing yet.", read.Session, read.Machine)
	}
	return strings.TrimRight(boxSessionTranscript(read.Chunk.Entries), "\n")
}

// boxSessionTranscript is a transcript's entries as a person reads them in a
// terminal: a line with the time and the kind, then the text.
func boxSessionTranscript(entries []boxSessionEntry) string {
	var out strings.Builder
	for _, entry := range entries {
		at := entry.At
		if len(at) >= 19 {
			at = at[11:19]
		}
		switch entry.Kind {
		case "title", "cost":
			fmt.Fprintf(&out, "%s %s: %s\n\n", at, entry.Kind, entry.Text)
		case "pull_request":
			fmt.Fprintf(&out, "%s pull request %s\n\n", at, entry.Text)
		case "tool":
			fmt.Fprintf(&out, "%s %s: %s\n\n", at, entry.Name, entry.Text)
		default:
			kind := entry.Kind
			if entry.Error {
				kind += " (error)"
			}
			fmt.Fprintf(&out, "%s %s\n%s\n\n", at, kind, entry.Text)
		}
	}
	return out.String()
}

func boxSessionBytes(n int64) string {
	switch {
	case n >= 1<<20:
		return fmt.Sprintf("%.1f MiB", float64(n)/(1<<20))
	case n >= 1<<10:
		return fmt.Sprintf("%.1f KiB", float64(n)/(1<<10))
	default:
		return fmt.Sprintf("%d B", n)
	}
}

type boxSessionReader struct {
	kitchen kitchenClient
	path    string
	// agent is the session's agent, empty for Claude Code's.
	agent  string
	stdout io.Writer
	stderr io.Writer
	json   bool
}

// read asks for the session from offset on, or for its end when offset is -1.
func (r boxSessionReader) read(ctx context.Context, offset int64) (boxSessionRead, error) {
	path := r.path + sessionQuery(r.agent, offset)
	var read boxSessionRead
	answer, err := r.kitchen.read(ctx, path, &read)
	read.answer = answer
	return read, err
}

// follow prints the first read and then each read after it that goes on from
// where the last one ended, as the session page does, until the Box is no
// longer running or the context ends.
func (r boxSessionReader) follow(ctx context.Context, first boxSessionRead) error {
	if err := r.show(first); err != nil {
		return err
	}
	r.notes(first.Chunk)
	offset := int64(-1)
	if first.Chunk != nil {
		offset = first.Chunk.To
	}
	for {
		if sleepContext(ctx, boxSessionPollInterval) != nil {
			return nil
		}
		read, err := r.read(ctx, offset)
		if err != nil {
			if ctx.Err() != nil {
				return nil
			}
			return err
		}
		if read.State != "running" && read.State != "unknown" {
			if r.json {
				if err := r.show(read); err != nil {
					return err
				}
			}
			fmt.Fprintf(r.stderr, "%s sc stops following.\n", boxSessionsUnread(read.State, nil))
			return nil
		}
		if unread := boxSessionsUnread(read.State, read.Error); unread != nil {
			fmt.Fprintf(r.stderr, "%s sc keeps trying.\n", unread)
			continue
		}
		chunk := read.Chunk
		if chunk == nil {
			continue
		}
		if offset >= 0 && chunk.From < offset {
			fmt.Fprintln(r.stderr, "The session's file got shorter. sc follows it from there.")
		} else if offset >= 0 && chunk.From != offset {
			continue
		}
		offset = chunk.To
		r.passedOver(chunk.PassedOver)
		if len(chunk.Entries) > 0 {
			if err := r.show(read); err != nil {
				return err
			}
		}
	}
}

// show prints one read of a follow: its entries, or under --json the read
// as one line of JSON.
func (r boxSessionReader) show(read boxSessionRead) error {
	if r.json {
		return json.NewEncoder(r.stdout).Encode(read.answer)
	}
	if read.Chunk == nil {
		return nil
	}
	_, err := io.WriteString(r.stdout, boxSessionTranscript(read.Chunk.Entries))
	return err
}

// notes says on stderr what the first read left out.
func (r boxSessionReader) notes(chunk *boxSessionChunk) {
	if chunk == nil {
		return
	}
	if chunk.From > 0 {
		fmt.Fprintln(r.stderr, "The start of this session is not shown. Read it from the start with --from 0.")
	}
	r.passedOver(chunk.PassedOver)
}

func (r boxSessionReader) passedOver(records int) {
	if records > 0 {
		fmt.Fprintf(r.stderr, "%d records too long to show were passed over.\n", records)
	}
}
