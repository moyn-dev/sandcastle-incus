package cli

import (
	"bufio"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/signal"
	"slices"
	"strings"
	"syscall"
	"text/tabwriter"
	"unicode/utf8"

	"github.com/spf13/cobra"
	"golang.org/x/term"
)

// kitchenSecretList is GET /api/cli/repositories/{owner}/{repo}/secrets:
// what the repository's secrets page shows. It never holds a value.
type kitchenSecretList struct {
	Repository string `json:"repository"`
	File       struct {
		State  string `json:"state"`
		Reason string `json:"reason,omitempty"`
		// LeftOut names the tables and keys of a read file that the Kitchen does not know and a
		// Launch leaves out. The Kitchen escapes each name to printable ASCII.
		LeftOut []string `json:"left_out,omitempty"`
	} `json:"file"`
	Asked  []kitchenAskedSecret `json:"asked"`
	Others []kitchenOtherSecret `json:"others"`
}

type kitchenAskedSecret struct {
	Name        string              `json:"name"`
	Description string              `json:"description"`
	Required    bool                `json:"required"`
	Value       *kitchenSecretValue `json:"value"`
	// OnePassword is what 1Password holds for the name; nil when the Kitchen
	// reads no 1Password.
	OnePassword *kitchenOnePasswordSource `json:"one_password"`
}

// kitchenOnePasswordSource says whether the repository's item in 1Password
// has a value for a name (kitchen ADR-0002 decision 4). It never holds one.
type kitchenOnePasswordSource struct {
	// State is "holds", "lacks" or "unanswered".
	State string `json:"state"`
	// Why says why 1Password gives no value; empty when it holds one.
	Why string `json:"why"`
}

type kitchenOtherSecret struct {
	Name  string             `json:"name"`
	Value kitchenSecretValue `json:"value"`
}

// kitchenSecretValue says that a secret has a value: who set it, and when.
type kitchenSecretValue struct {
	SetBy string `json:"set_by"`
	SetAt string `json:"set_at"`
}

// kitchenSecretMaxBytes is the most bytes the Kitchen takes as a value:
// MAX_VALUE_BYTES in kitchen/src/actions/repository_secrets.rs.
const kitchenSecretMaxBytes = 64 * 1024

// kitchenGitHubHosts are the hosts of a clone's origin whose owner/repo sc
// takes for the Kitchen's repository of that name: github.com, and its SSH
// address on port 443. Neither GET /api/cli/me nor the sign-in tells sc which
// GitHub the Kitchen asks, so a Kitchen on a GitHub Enterprise Server has no
// default, and its secret commands need --repo.
var kitchenGitHubHosts = []string{"github.com", "ssh.github.com"}

func (v *kitchenSecretValue) String() string {
	if v == nil {
		return "no value"
	}
	return fmt.Sprintf("set by %s at %s", v.SetBy, v.SetAt)
}

// source says where a Box gets the value of an asked name: a value set in the
// Kitchen wins over 1Password's (kitchen ADR-0002 decision 4). Without
// 1Password it is who set the value when, as before.
func (a kitchenAskedSecret) source() string {
	if a.OnePassword == nil {
		return a.Value.String()
	}
	holds := a.OnePassword.State == "holds"
	switch {
	case a.Value != nil && holds:
		return fmt.Sprintf("set in the Kitchen by %s at %s, hides 1Password's", a.Value.SetBy, a.Value.SetAt)
	case a.Value != nil:
		return fmt.Sprintf("set in the Kitchen by %s at %s", a.Value.SetBy, a.Value.SetAt)
	case holds:
		return "from 1Password"
	case a.OnePassword.Why != "":
		return "no value. " + a.OnePassword.Why
	}
	return "no value"
}

func newKitchenSecretCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "secret",
		Short: "Repository secrets",
		Long: "A Repository secret is a value an admin of a repository enters in the Kitchen. Every Box launched for " +
			"the repository gets it. Only an admin of the repository on GitHub lists, sets or removes them, as on the " +
			"repository's secrets page. No command prints a value.",
	}
	command.AddCommand(
		newKitchenSecretListCommand(config, opts),
		newKitchenSecretSetCommand(config, opts),
		newKitchenSecretUnsetCommand(config, opts),
	)
	return command
}

func newKitchenSecretListCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var repository string
	command := &cobra.Command{
		Use:   "list",
		Short: "List a repository's secrets by name",
		Long: "List the secrets the repository's kitchen-setup.toml asks for, the others that have a value, and who " +
			"set each value when. When the Kitchen reads 1Password, each asked name says where a Box gets its value: " +
			"set in the Kitchen, from 1Password, set in the Kitchen and hiding 1Password's, or no value and why. " +
			"Never a value. --repo defaults to the clone's origin when that is on github.com.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			repository, err := secretRepository(cmd, repository)
			if err != nil {
				return err
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var listed kitchenSecretList
			answer, err := kitchen.read(cmd.Context(), secretsPath(repository), &listed)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, secretListText(listed), answer)
		},
	}
	command.Flags().StringVar(&repository, "repo", "", "repository as owner/repo (default: the clone's origin)")
	return command
}

func secretListText(listed kitchenSecretList) string {
	var text strings.Builder
	switch listed.File.State {
	case "none":
		fmt.Fprintf(&text, "%s has no kitchen-setup.toml, so it asks for no secrets.\n", listed.Repository)
	case "invalid":
		fmt.Fprintf(&text, "The kitchen-setup.toml of %s is not valid, so no Box launches: %s\n", listed.Repository, listed.File.Reason)
	default:
		if len(listed.File.LeftOut) > 0 {
			fmt.Fprintf(&text, "The kitchen-setup.toml of %s has what this Kitchen does not know, and a Launch leaves it out: %s\n",
				listed.Repository, strings.Join(listed.File.LeftOut, ", "))
		}
		fmt.Fprintf(&text, "Secrets of %s:\n", listed.Repository)
	}
	if len(listed.Asked) == 0 && len(listed.Others) == 0 {
		if listed.File.State == "read" {
			text.WriteString("Its kitchen-setup.toml asks for none, and none has a value.\n")
		}
		return strings.TrimSuffix(text.String(), "\n")
	}
	table := tabwriter.NewWriter(&text, 0, 0, 2, ' ', 0)
	fmt.Fprintln(table, "NAME\tASKED\tVALUE\tDESCRIPTION")
	for _, asked := range listed.Asked {
		need := "optional"
		if asked.Required {
			need = "required"
		}
		fmt.Fprintf(table, "%s\t%s\t%s\t%s\n", asked.Name, need, asked.source(), asked.Description)
	}
	for _, other := range listed.Others {
		fmt.Fprintf(table, "%s\t%s\t%s\t%s\n", other.Name, "not asked", &other.Value, "")
	}
	_ = table.Flush()
	return strings.TrimRight(text.String(), "\n ")
}

func newKitchenSecretSetCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var repository, fromFile string
	command := &cobra.Command{
		Use:   "set <NAME>",
		Short: "Set a secret from stdin or a file",
		Long: "Set or replace the value of secret NAME. The value comes from --from-file, or from stdin. On a " +
			"terminal sc asks for it and does not show what you type. A value never goes on the command line, " +
			"where shell history keeps it. One newline at the end of the value is dropped. The value is text: " +
			"valid UTF-8 of at most 64 KiB, or sc refuses it and sends nothing. --repo defaults to the clone's " +
			"origin when that is on github.com.",
		Example: "  sc kitchen secret set API_KEY\n" +
			"  op read op://vault/api/key | sc kitchen secret set API_KEY --repo moyn-dev/kitchen\n" +
			"  sc kitchen secret set DEPLOY_KEY --from-file ~/.ssh/deploy_key",
		Args: kitchenNames("secret"),
		RunE: func(cmd *cobra.Command, args []string) error {
			name := args[0]
			repository, err := secretRepository(cmd, repository)
			if err != nil {
				return err
			}
			value, err := secretValue(config, name, fromFile)
			if err != nil {
				return err
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var set struct {
				Name string `json:"name"`
				Set  bool   `json:"set"`
			}
			body := map[string]string{"value": value}
			if _, err := kitchen.call(cmd.Context(), http.MethodPut, secretsPath(repository)+"/"+url.PathEscape(name), body, &set); err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, fmt.Sprintf("%s is set for %s.", set.Name, repository), set)
		},
	}
	command.Flags().StringVar(&repository, "repo", "", "repository as owner/repo (default: the clone's origin)")
	command.Flags().StringVar(&fromFile, "from-file", "", "read the value from this file instead of stdin")
	return command
}

func newKitchenSecretUnsetCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var repository string
	var yes bool
	command := &cobra.Command{
		Use:   "unset <NAME>",
		Short: "Remove a secret's value",
		Long: "Remove the value of secret NAME. A Box launched afterwards goes without it, and a Launch fails while " +
			"the repository requires it. sc asks first; without a terminal it needs --yes. --repo defaults to the " +
			"clone's origin when that is on github.com.",
		Args: kitchenNames("secret"),
		RunE: func(cmd *cobra.Command, args []string) error {
			name := args[0]
			repository, err := secretRepository(cmd, repository)
			if err != nil {
				return err
			}
			if !yes {
				prompt := fmt.Sprintf("Remove the value of %s from %s? Boxes launched afterwards go without it.", name, repository)
				if _, err := confirmMissingYesNamed(config, prompt, "refusing to remove a secret's value without --yes", "canceled; the value stays"); err != nil {
					return err
				}
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var unset struct {
				Name     string `json:"name"`
				HadValue bool   `json:"had_value"`
			}
			// Sent once: the answer says whether the secret had a value, and a
			// second request after a first one that got through would say no.
			if status, err := kitchen.sendingOnce().call(cmd.Context(), http.MethodDelete, secretsPath(repository)+"/"+url.PathEscape(name), nil, &unset); err != nil {
				if cmd.Context().Err() == nil && (status == 0 || status >= 500) {
					return fmt.Errorf("%w. sc did not ask again, so it does not know whether the value of %s was removed: `sc kitchen secret list --repo %s` shows it", err, name, repository)
				}
				return err
			}
			text := fmt.Sprintf("%s has no value now.", unset.Name)
			if !unset.HadValue {
				text = fmt.Sprintf("%s had no value.", unset.Name)
			}
			return writeKitchenAnswer(config, opts, text, unset)
		},
	}
	command.Flags().StringVar(&repository, "repo", "", "repository as owner/repo (default: the clone's origin)")
	command.Flags().BoolVarP(&yes, "yes", "y", false, "remove without asking")
	return command
}

func secretsPath(repository string) string {
	owner, repo, _ := strings.Cut(repository, "/")
	return "/api/cli/repositories/" + url.PathEscape(owner) + "/" + url.PathEscape(repo) + "/secrets"
}

// secretRepository is --repo, or owner/repo of the clone's origin.
func secretRepository(cmd *cobra.Command, flag string) (string, error) {
	if flag != "" {
		if match := repositoryPathPattern.FindStringSubmatch(flag); match != nil && !strings.HasSuffix(flag, "/") {
			return match[1] + "/" + match[2], nil
		}
		return "", fmt.Errorf("--repo %q is no repository; write it as owner/repo", flag)
	}
	origin, err := gitOriginURL(cmd.Context())
	if err != nil || origin == "" {
		return "", errors.New("this directory is not a git clone with a remote named origin; name the repository with --repo owner/repo")
	}
	repository, ok := githubRepositoryOf(origin)
	if !ok {
		return "", fmt.Errorf("the clone's origin %q names no owner/repo; name the repository with --repo owner/repo", origin)
	}
	// A secret set for the wrong repository reaches every Box of it, so the
	// default is taken only where the origin is known to be that repository.
	if host := gitRemoteHost(origin); !slices.Contains(kitchenGitHubHosts, host) {
		return "", fmt.Errorf("the clone's origin is on %s, not on github.com, so sc does not take %s for the Kitchen's repository; name the repository with --repo owner/repo", host, repository)
	}
	return repository, nil
}

// gitRemoteHost is the host of a git remote URL in the forms githubRepositoryOf
// reads, in lower case, without the user and the port.
func gitRemoteHost(remote string) string {
	host := strings.TrimSpace(remote)
	if _, rest, ok := strings.Cut(host, "://"); ok {
		host, _, _ = strings.Cut(rest, "/")
	} else {
		host, _, _ = strings.Cut(host, ":")
	}
	if at := strings.LastIndex(host, "@"); at >= 0 {
		host = host[at+1:]
	}
	host, _, _ = strings.Cut(host, ":")
	return strings.ToLower(host)
}

// secretValue reads the value of a secret from a file, from a terminal
// without echo, or from whatever stdin is. It drops one newline at the end,
// which echo and most editors add. It reads no more than the Kitchen takes,
// and refuses what the Kitchen cannot store as it is: more than
// kitchenSecretMaxBytes, and bytes that are not UTF-8, which the request's
// JSON would replace without a word.
func secretValue(config commandConfig, name, fromFile string) (string, error) {
	var value string
	switch {
	case fromFile != "":
		file, err := os.Open(fromFile)
		if err != nil {
			return "", fmt.Errorf("read the value of %s: %w", name, err)
		}
		defer file.Close()
		if value, err = readSecret(file); err != nil {
			return "", fmt.Errorf("read the value of %s: %w", name, err)
		}
	case isTerminalInput(config):
		fmt.Fprintf(config.stderr, "Value of %s (not shown): ", name)
		typed, err := readHidden(config.stdin)
		fmt.Fprintln(config.stderr)
		if err != nil {
			return "", fmt.Errorf("read the value of %s: %w", name, err)
		}
		value = typed
	default:
		var err error
		if value, err = readSecret(config.stdin); err != nil {
			return "", fmt.Errorf("read the value of %s from stdin: %w", name, err)
		}
	}
	if end, ok := strings.CutSuffix(value, "\r\n"); ok {
		value = end
	} else {
		value = strings.TrimSuffix(value, "\n")
	}
	switch {
	case value == "":
		return "", fmt.Errorf("the value of %s is empty; to remove a value, run sc kitchen secret unset %s", name, name)
	case len(value) > kitchenSecretMaxBytes:
		return "", fmt.Errorf("the value of %s is larger than %d KiB, the most the Kitchen takes; nothing was sent", name, kitchenSecretMaxBytes/1024)
	case !utf8.ValidString(value):
		return "", fmt.Errorf("the value of %s is not valid UTF-8, and the Kitchen stores a value as text; nothing was sent", name)
	}
	return value, nil
}

// readSecret reads a value up to the Kitchen's limit, the newline that is
// dropped from its end, and one byte more, which says that it is too large.
func readSecret(from io.Reader) (string, error) {
	data, err := io.ReadAll(io.LimitReader(from, int64(kitchenSecretMaxBytes+len("\r\n")+1)))
	return string(data), err
}

// readHidden reads one line from a terminal without showing it. A reader
// that is no terminal, as in a test, is read up to the end of the line.
//
// Nothing else in sc handles a signal: Ctrl-C ends the process where it
// stands, here with the terminal's echo off. So for as long as it reads,
// SIGINT and SIGTERM end the read instead, and the terminal is put back as
// it was first.
func readHidden(stdin io.Reader) (string, error) {
	file, ok := stdin.(*os.File)
	if !ok || !term.IsTerminal(int(file.Fd())) {
		line, err := bufio.NewReader(stdin).ReadString('\n')
		if err != nil && err != io.EOF {
			return "", err
		}
		return line, nil
	}
	fd := int(file.Fd())
	shown, err := term.GetState(fd)
	if err != nil {
		return "", err
	}
	signals := make(chan os.Signal, 1)
	signal.Notify(signals, os.Interrupt, syscall.SIGTERM)
	defer signal.Stop(signals)
	type line struct {
		typed []byte
		err   error
	}
	read := make(chan line, 1)
	go func() {
		typed, err := term.ReadPassword(fd)
		read <- line{typed, err}
	}()
	select {
	case got := <-read:
		return string(got.typed), got.err
	case <-signals:
		// The read itself goes on until the process ends, which the error does.
		_ = term.Restore(fd, shown)
		return "", errors.New("interrupted")
	}
}
