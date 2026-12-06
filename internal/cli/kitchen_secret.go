package cli

import (
	"bufio"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"strings"
	"text/tabwriter"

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
	} `json:"file"`
	Asked  []kitchenAskedSecret `json:"asked"`
	Others []kitchenOtherSecret `json:"others"`
}

type kitchenAskedSecret struct {
	Name        string              `json:"name"`
	Description string              `json:"description"`
	Required    bool                `json:"required"`
	Value       *kitchenSecretValue `json:"value"`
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

func (v *kitchenSecretValue) String() string {
	if v == nil {
		return "no value"
	}
	return fmt.Sprintf("set by %s at %s", v.SetBy, v.SetAt)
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
			"set each value when. Never a value. --repo defaults to the clone's origin.",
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
			if _, err := kitchen.call(cmd.Context(), http.MethodGet, secretsPath(repository), nil, &listed); err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, secretListText(listed), listed)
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
		fmt.Fprintf(table, "%s\t%s\t%s\t%s\n", asked.Name, need, asked.Value, asked.Description)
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
			"where shell history keeps it. One newline at the end of the value is dropped. --repo defaults to the " +
			"clone's origin.",
		Example: "  sc kitchen secret set API_KEY\n" +
			"  op read op://vault/api/key | sc kitchen secret set API_KEY --repo moyn-dev/kitchen\n" +
			"  sc kitchen secret set DEPLOY_KEY --from-file ~/.ssh/deploy_key",
		Args: cobra.ExactArgs(1),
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
			"clone's origin.",
		Args: cobra.ExactArgs(1),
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
			if _, err := kitchen.call(cmd.Context(), http.MethodDelete, secretsPath(repository)+"/"+url.PathEscape(name), nil, &unset); err != nil {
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
	return repository, nil
}

// secretValue reads the value of a secret from a file, from a terminal
// without echo, or from whatever stdin is. It drops one newline at the end,
// which echo and most editors add.
func secretValue(config commandConfig, name, fromFile string) (string, error) {
	var value string
	switch {
	case fromFile != "":
		data, err := os.ReadFile(fromFile)
		if err != nil {
			return "", fmt.Errorf("read the value of %s: %w", name, err)
		}
		value = string(data)
	case isTerminalInput(config):
		fmt.Fprintf(config.stderr, "Value of %s (not shown): ", name)
		typed, err := readHidden(config.stdin)
		fmt.Fprintln(config.stderr)
		if err != nil {
			return "", fmt.Errorf("read the value of %s: %w", name, err)
		}
		value = typed
	default:
		data, err := io.ReadAll(config.stdin)
		if err != nil {
			return "", fmt.Errorf("read the value of %s from stdin: %w", name, err)
		}
		value = string(data)
	}
	value = strings.TrimSuffix(strings.TrimSuffix(value, "\n"), "\r")
	if value == "" {
		return "", fmt.Errorf("the value of %s is empty; to remove a value, run sc kitchen secret unset %s", name, name)
	}
	return value, nil
}

// readHidden reads one line from a terminal without showing it. A reader
// that is no terminal, as in a test, is read up to the end of the line.
func readHidden(stdin io.Reader) (string, error) {
	if file, ok := stdin.(*os.File); ok && term.IsTerminal(int(file.Fd())) {
		typed, err := term.ReadPassword(int(file.Fd()))
		return string(typed), err
	}
	line, err := bufio.NewReader(stdin).ReadString('\n')
	if err != nil && err != io.EOF {
		return "", err
	}
	return line, nil
}
