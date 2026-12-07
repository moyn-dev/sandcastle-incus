package cli

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"text/tabwriter"
	"unicode"

	"github.com/spf13/cobra"
)

// kitchenTokenList is GET /api/cli/tokens. The Kitchen keeps only the hash of
// a token, so a token is named by its id and no value is ever in an answer.
type kitchenTokenList struct {
	Tokens []struct {
		ID         int64   `json:"id"`
		Login      string  `json:"login"`
		Name       string  `json:"name"`
		CreatedAt  string  `json:"created_at"`
		LastUsedAt *string `json:"last_used_at"`
		Current    bool    `json:"current"`
	} `json:"tokens"`
}

func (list kitchenTokenList) text() string {
	if len(list.Tokens) == 0 {
		return "No CLI tokens."
	}
	var text strings.Builder
	table := tabwriter.NewWriter(&text, 0, 0, 2, ' ', 0)
	fmt.Fprintln(table, "ID\tLOGIN\tNAME\tCREATED\tLAST USED\t")
	for _, token := range list.Tokens {
		used := "never"
		if token.LastUsedAt != nil {
			used = *token.LastUsedAt
		}
		current := ""
		if token.Current {
			current = "this sc"
		}
		fmt.Fprintf(table, "%d\t%s\t%s\t%s\t%s\t%s\n", token.ID, printable(token.Login), printable(token.Name), token.CreatedAt, used, current)
	}
	_ = table.Flush()
	return strings.TrimRight(text.String(), "\n ")
}

// printable is a name as a terminal may show it. A CLI names its own token, so
// the name of another person's token is text that person chose: a control
// character in it must not move the cursor or break the table of an admin.
func printable(name string) string {
	return strings.Map(func(r rune) rune {
		if unicode.IsControl(r) {
			return '?'
		}
		return r
	}, name)
}

func newKitchenTokenCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "token",
		Short: "List and revoke the CLI tokens sc signs in to the Kitchen with",
		Long: "The CLI tokens the Kitchen holds for you: one per `sc` that signed in. The Kitchen keeps only a " +
			"hash of each token, so a token is named by its id and its value is never shown. " +
			"A Kitchen admin also lists and revokes other people's tokens.",
	}
	command.AddCommand(newKitchenTokenListCommand(config, opts), newKitchenTokenRevokeCommand(config, opts))
	return command
}

func newKitchenTokenListCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var login string
	var all bool
	command := &cobra.Command{
		Use:   "list",
		Short: "List your CLI tokens: when each was made and last used, and which one this sc holds",
		Long: "List your CLI tokens by id, with the name the CLI gave itself, when each was made and last used, " +
			"and which one this sc is signed in with. No token value is shown: the Kitchen has none. " +
			"A Kitchen admin lists another person's tokens with --login, or everyone's with --all.",
		Example: "  sc kitchen token list\n  sc kitchen token list --login alice\n  sc kitchen token list --all --json",
		Args:    cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			if login != "" && all {
				return errors.New("give --login or --all, not both")
			}
			path := "/api/cli/tokens"
			switch {
			case login != "":
				path += "?login=" + url.QueryEscape(login)
			case all:
				path += "?all=true"
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var list kitchenTokenList
			answer, err := kitchen.read(cmd.Context(), path, &list)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, list.text(), answer)
		},
	}
	command.Flags().StringVar(&login, "login", "", "list this person's tokens (Kitchen admins)")
	command.Flags().BoolVar(&all, "all", false, "list everyone's tokens (Kitchen admins)")
	return command
}

func newKitchenTokenRevokeCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var login string
	var yes bool
	command := &cobra.Command{
		Use:   "revoke [<id>...]",
		Short: "Revoke your CLI tokens by id, or, as a Kitchen admin, every token of a person",
		Long: "Revoke CLI tokens. With ids from `sc kitchen token list`, revoke those tokens of your own: the sc " +
			"that holds one must sign in again. The token this sc holds is not revoked this way: " +
			"`sc kitchen sign-out` ends it and forgets it here. With --login, a Kitchen admin revokes every CLI " +
			"token of that person at once and ends their browser sessions. That does not keep the person out: " +
			"an active member of the organization signs in again. To keep someone out, remove them from the " +
			"organization on GitHub. sc asks first. Without a terminal it refuses unless --yes is given.",
		Example: "  sc kitchen token revoke 12\n  sc kitchen token revoke 12 15 --yes\n  sc kitchen token revoke --login alice --yes",
		RunE: func(cmd *cobra.Command, args []string) error {
			switch {
			case login != "" && len(args) > 0:
				return errors.New("give token ids or --login, not both")
			case login == "" && len(args) == 0:
				return errors.New("name the tokens to revoke by id (`sc kitchen token list` shows them), or give --login")
			}
			// An id becomes a path segment, so it is checked to be a number here.
			for _, id := range args {
				if number, err := strconv.ParseInt(id, 10, 64); err != nil || number <= 0 {
					return fmt.Errorf("%q is no token id: `sc kitchen token list` shows the ids", id)
				}
			}
			prompt := "Revoke CLI token " + strings.Join(args, ", ") + "? The sc that holds it must sign in again."
			if login != "" {
				prompt = fmt.Sprintf("Revoke every CLI token of %s and end their browser sessions?", login)
			}
			if !yes {
				if _, err := confirmMissingYesNamed(config, prompt, "refusing to revoke without --yes", "revoke canceled"); err != nil {
					return err
				}
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			if login != "" {
				var raw json.RawMessage
				if _, err := kitchen.call(cmd.Context(), http.MethodPost, "/api/cli/admin/revocations", map[string]string{"login": login}, &raw); err != nil {
					return err
				}
				var revoked struct {
					Login    string `json:"login"`
					Tokens   int    `json:"tokens"`
					Sessions int    `json:"sessions"`
				}
				if err := json.Unmarshal(raw, &revoked); err != nil {
					return fmt.Errorf("the Kitchen's answer is not readable: %w", err)
				}
				text := fmt.Sprintf("Revoked %d CLI token(s) of %s and ended %d browser session(s).\n"+
					"This does not keep %s out: an active member of the organization signs in again. "+
					"To keep them out, remove them from the organization on GitHub.",
					revoked.Tokens, revoked.Login, revoked.Sessions, revoked.Login)
				return writeKitchenAnswer(config, opts, text, raw)
			}
			revoked := []int64{}
			var text []string
			// A refusal part way through must not hide the tokens that are gone already.
			after := func(err error) error {
				if len(text) == 0 {
					return err
				}
				return fmt.Errorf("%s\n%w", strings.Join(text, "\n"), err)
			}
			for _, id := range args {
				// Sent once: a second request after a first one that got through
				// would find no such token.
				if status, err := kitchen.sendingOnce().call(cmd.Context(), http.MethodDelete, "/api/cli/tokens/"+id, nil, nil); err != nil {
					if cmd.Context().Err() == nil && (status == 0 || status >= 500) {
						return after(fmt.Errorf("CLI token %s: %w. sc did not ask again, so it does not know whether the token was revoked: `sc kitchen token list` shows it", id, err))
					}
					return after(fmt.Errorf("CLI token %s: %w", id, err))
				}
				number, _ := strconv.ParseInt(id, 10, 64)
				revoked = append(revoked, number)
				text = append(text, "Revoked CLI token "+id+".")
			}
			return writeKitchenAnswer(config, opts, strings.Join(text, "\n"), map[string]any{"revoked": revoked})
		},
	}
	command.Flags().StringVar(&login, "login", "", "revoke every token of this person and end their browser sessions (Kitchen admins)")
	command.Flags().BoolVarP(&yes, "yes", "y", false, "revoke without asking")
	return command
}
