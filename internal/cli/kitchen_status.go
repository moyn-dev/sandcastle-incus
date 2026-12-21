package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"strings"

	"github.com/spf13/cobra"
)

// kitchenMe is GET /api/cli/me: who the Kitchen token is of.
type kitchenMe struct {
	Login        string  `json:"login"`
	KitchenAdmin bool    `json:"kitchen_admin"`
	GitHub       string  `json:"github"`
	Version      string  `json:"version"`
	Org          *string `json:"org"`
	// Admission is "network" when the network is the admission; an
	// organization Kitchen, and one from before #407, sends none.
	Admission string `json:"admission"`
}

func (me kitchenMe) text(kitchen string) string {
	github := "ready"
	if me.GitHub != "ready" {
		github = "needed; the next command that asks GitHub renews it in the browser, or run `sc kitchen sign-in`"
	}
	admin := "no"
	if me.KitchenAdmin {
		admin = "yes"
	}
	admits := "Organization:     none"
	if me.Org != nil && *me.Org != "" {
		admits = "Organization:     " + *me.Org
	}
	if me.Admission == "network" {
		admits = "Admission:        network"
	}
	return fmt.Sprintf("Kitchen:          %s\nSigned in as:     %s\nGitHub access:    %s\nKitchen admin:    %s\n%s\nKitchen version:  %s",
		kitchen, me.Login, github, admin, admits, me.Version)
}

func newKitchenStatusCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "status",
		Short: "Show who you are signed in to the Kitchen as, and whether your GitHub access is at hand",
		Long: "Show who sc is signed in to the Kitchen as, whether the Kitchen holds GitHub access for sc, " +
			"whether you are a Kitchen admin, and the Kitchen's version and organization, or `Admission: network` " +
			"when everyone who reaches the Kitchen may sign in. " +
			"Signs in through the browser first when sc holds no Kitchen token.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var me kitchenMe
			answer, err := kitchen.read(cmd.Context(), "/api/cli/me", &me)
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, me.text(kitchen.base), answer)
		},
	}
}

func newKitchenSignInCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "sign-in",
		Short: "Sign in to the Kitchen through the browser, or renew your GitHub access",
		Long: "Sign in to the Kitchen through the browser. With a Kitchen token whose GitHub access is gone, " +
			"the browser renews that access for the same token. With a token whose access is at hand, " +
			"nothing happens. To sign in as someone else, run `sc kitchen sign-out` first.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			me, err := kitchen.signInOnce(cmd.Context())
			if err != nil {
				return err
			}
			return writeKitchenAnswer(config, opts, me.text(kitchen.base), me)
		},
	}
}

// signInOnce leaves sc signed in with GitHub access at hand. It signs in when
// sc holds no token or one the Kitchen no longer knows, renews the grant of a
// token that has none, and leaves a token that has one as it is.
func (c kitchenClient) signInOnce(ctx context.Context) (kitchenMe, error) {
	var me kitchenMe
	token := readKitchenToken(c.store, c.base)
	if token != "" {
		status, err := c.patiently(ctx, kitchenLaunchPatience, http.MethodGet, "/api/cli/me", token, nil, &me)
		switch {
		case status == http.StatusUnauthorized:
			_ = os.Remove(c.store)
			token = ""
		case err != nil:
			return kitchenMe{}, err
		case me.GitHub == "ready":
			fmt.Fprintf(c.stderr, "Already signed in to the Kitchen as %s.\n", me.Login)
			return me, nil
		}
	}
	token, err := c.signIn(ctx, token)
	if err != nil {
		return kitchenMe{}, err
	}
	me = kitchenMe{}
	if _, err := c.patiently(ctx, kitchenLaunchPatience, http.MethodGet, "/api/cli/me", token, nil, &me); err != nil {
		return kitchenMe{}, err
	}
	return me, nil
}

// kitchenGitHubApp is GET /api/cli/admin/github-app: the props of the admin
// page and the setup link.
type kitchenGitHubApp struct {
	SignIn string  `json:"sign_in"`
	Org    *string `json:"org"`
	App    *struct {
		Name       string  `json:"name"`
		Slug       string  `json:"slug"`
		AppID      int64   `json:"app_id"`
		Owner      *string `json:"owner"`
		HTMLURL    *string `json:"html_url"`
		ClientID   string  `json:"client_id"`
		InstallURL string  `json:"install_url"`
	} `json:"app"`
	Installations []struct {
		Account string `json:"account"`
		// AccountType is "organization" or "user"; empty for a row the
		// Kitchen recorded before it kept the type, and from a Kitchen before #407.
		AccountType          string   `json:"account_type"`
		RepositorySelection  string   `json:"repository_selection"`
		Repositories         []string `json:"repositories"`
		RepositoriesNotNamed int      `json:"repositories_not_named"`
		Suspended            bool     `json:"suspended"`
		MissingPermissions   []string `json:"missing_permissions"`
	} `json:"installations"`
	Missing     []string `json:"missing"`
	GitHubError *string  `json:"github_error"`
	WebhookURL  string   `json:"webhook_url"`
	SetupURL    string   `json:"setup_url"`
	// Reviews says what a Box's token means for required reviews. A Kitchen from
	// before it sends none.
	Reviews string `json:"reviews"`
	// BoxToken is the token a Box gets: "app" or "launcher". A Kitchen from
	// before it sends none.
	BoxToken string `json:"box_token"`
	// Admission is "network" when the network is the admission; an
	// organization Kitchen, and one from before #407, sends none.
	Admission string `json:"admission"`
	// MakePublic says how an admin makes the App public, so any account can
	// install it. Only a network Kitchen sends it.
	MakePublic *struct {
		Sentence string `json:"sentence"`
		URL      string `json:"url"`
	} `json:"make_public"`
}

var kitchenAccountTypes = map[string]string{
	"organization": "organization",
	"user":         "personal account",
}

var kitchenAdmissions = map[string]string{
	"network": "network; everyone who reaches the Kitchen signs in with any GitHub account, and GitHub decides each repository",
}

var kitchenBoxTokens = map[string]string{
	"app":      "the GitHub App's token",
	"launcher": "the launcher's own GitHub user token",
}

var kitchenSignInClients = map[string]string{
	"simulated":  "simulated GitHub (tests only)",
	"configured": "the client ID and secret given at deploy",
	"stored":     "the App's own client",
	"missing":    "none, so nobody can sign in",
}

func (s kitchenGitHubApp) text() string {
	var b strings.Builder
	line := func(format string, args ...any) { fmt.Fprintf(&b, format+"\n", args...) }
	if s.App == nil {
		line("GitHub App:     none; this Kitchen has no GitHub App of its own")
	} else {
		line("GitHub App:     %s (%s, app ID %d)", s.App.Name, s.App.Slug, s.App.AppID)
		if s.App.Owner != nil {
			line("Owner:          %s", *s.App.Owner)
		}
		if s.App.HTMLURL != nil {
			line("Page:           %s", *s.App.HTMLURL)
		}
		line("Client ID:      %s", s.App.ClientID)
		line("Install it:     %s", s.App.InstallURL)
		if s.MakePublic != nil {
			line("Make public:    %s", s.MakePublic.URL)
		}
	}
	line("Sign-in:        %s", firstNonEmptyString(kitchenSignInClients[s.SignIn], s.SignIn))
	if s.Org != nil {
		line("Organization:   %s", *s.Org)
	}
	if s.Admission != "" {
		line("Admission:      %s", firstNonEmptyString(kitchenAdmissions[s.Admission], s.Admission))
	}
	if s.BoxToken != "" {
		line("Box token:      %s", firstNonEmptyString(kitchenBoxTokens[s.BoxToken], s.BoxToken))
	}
	line("Webhook:        %s", s.WebhookURL)
	if s.GitHubError != nil {
		line("GitHub:         %s", *s.GitHubError)
	}
	if s.App != nil {
		line("")
		line("Installations:")
		if len(s.Installations) == 0 {
			line("  none")
		}
		for _, installation := range s.Installations {
			where := "all repositories"
			if installation.RepositorySelection != "all" {
				where = fmt.Sprintf("%d selected repositories", len(installation.Repositories)+installation.RepositoriesNotNamed)
				if len(installation.Repositories) > 0 {
					where += ": " + strings.Join(installation.Repositories, ", ")
				}
				if installation.RepositoriesNotNamed > 0 {
					where += fmt.Sprintf(" (%d you cannot read are not named)", installation.RepositoriesNotNamed)
				}
			}
			account := installation.Account
			if kind := kitchenAccountTypes[installation.AccountType]; kind != "" {
				account += " (" + kind + ")"
			}
			line("  %s: %s", account, where)
			if installation.Suspended {
				line("    suspended")
			}
			if len(installation.MissingPermissions) > 0 {
				line("    not granted: %s", strings.Join(installation.MissingPermissions, ", "))
			}
		}
	}
	line("")
	line("Missing:")
	if len(s.Missing) == 0 {
		line("  nothing")
	}
	for _, sentence := range s.Missing {
		line("  - %s", sentence)
	}
	line("")
	if s.MakePublic != nil {
		line("Make public:")
		line("  %s", s.MakePublic.Sentence)
		line("")
	}
	if s.Reviews != "" {
		line("Reviews:")
		line("  %s", s.Reviews)
		line("")
	}
	if s.App == nil {
		b.WriteString("Set up the GitHub App in the browser: " + s.SetupURL)
	} else {
		b.WriteString("Put a new App in its place in the browser: " + s.SetupURL)
	}
	return b.String()
}

func newKitchenGitHubAppCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "github-app",
		Short: "Show the Kitchen's GitHub App: where it is installed and what is missing (Kitchen admins)",
		Long: "Show the Kitchen's GitHub App as its admin page does: the App, where it is installed, " +
			"and what an admin has to do before it serves every Box. For Kitchen admins. " +
			"Setting up a new App is GitHub's manifest flow, which needs a browser; the command prints its link.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var answer json.RawMessage
			if _, err := kitchen.call(cmd.Context(), http.MethodGet, "/api/cli/admin/github-app", nil, &answer); err != nil {
				var refusal *kitchenError
				if errors.As(err, &refusal) && refusal.status == http.StatusForbidden {
					return errors.New("the GitHub App status is for Kitchen admins, and you are not one")
				}
				return err
			}
			var status kitchenGitHubApp
			if err := json.Unmarshal(answer, &status); err != nil {
				return fmt.Errorf("read the Kitchen's GitHub App status: %w", err)
			}
			return writeKitchenAnswer(config, opts, status.text(), answer)
		},
	}
}
