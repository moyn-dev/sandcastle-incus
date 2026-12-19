package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os/exec"
	"strings"
	"time"

	"github.com/spf13/cobra"
)

const (
	jotPath   = "/api/cli/jot"
	jotServer = "https://jot.moyn.dev"
)

type jotState struct {
	Login      string `json:"login"`
	Configured *bool  `json:"configured"`
}

// Only the Kitchen's public fields may reach --json.
func readJotState(answer json.RawMessage) (jotState, error) {
	var state jotState
	decoder := json.NewDecoder(bytes.NewReader(answer))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&state) != nil || state.Login == "" || state.Configured == nil {
		return jotState{}, errors.New("the Kitchen returned an invalid jot status")
	}
	return state, nil
}

func newUpdateJotLoginCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var status, remove bool
	var expiresIn string
	command := &cobra.Command{
		Use:   "update-jot-login",
		Short: "Save your local jot identity for new Kitchen Boxes",
		Long: "Use your local jot login at " + jotServer + " to create an automation token for your Kitchen account. " +
			"New Boxes are private to you. Code on them and members of the Kitchen's tenant can read the token. " +
			"Relaunch private Boxes to pick up changes. Shared Boxes never receive it. " +
			"Updating or removing the saved token leaves old tokens valid until they expire or you revoke them in jot.",
		Example: "  sc update-jot-login\n  sc update-jot-login --expires-in 168h\n  sc update-jot-login --status\n  sc update-jot-login --remove",
		Args:    cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			if duration, err := time.ParseDuration(expiresIn); err != nil || duration <= 0 {
				return errors.New("--expires-in must be a positive duration such as 168h")
			}
			ctx := cmd.Context()
			kitchen, err := kitchenFor(ctx, config)
			if err != nil {
				return err
			}

			// Finish sign-in before creating a token. Keep that same account for the write,
			// even if a different user signs in while jot runs.
			var answer json.RawMessage
			session, err := kitchen.authorized(ctx, kitchenReadRenewal, func(token string) (int, error) {
				return kitchen.patiently(ctx, kitchenLaunchPatience, http.MethodGet, jotPath, token, nil, &answer)
			})
			if err != nil {
				return err
			}
			state, err := readJotState(answer)
			if err != nil {
				return err
			}
			text := fmt.Sprintf("Kitchen: %s\nSigned in as: %s\n", kitchen.base, printable(state.Login))
			if status {
				saved := "not configured"
				if *state.Configured {
					saved = "configured"
				}
				return writeKitchenAnswer(config, opts, text+"Jot login: "+saved, answer)
			}

			method := http.MethodDelete
			var body any
			if !remove {
				created, err := createJotToken(ctx, expiresIn)
				if err != nil {
					return err
				}
				method = http.MethodPut
				body = map[string]string{"value": created.Token}
				if created.IdentityID != "" {
					text += "Jot identity: " + printable(created.IdentityID) + "\n"
				}
				if !created.ExpiresAt.IsZero() {
					text += "Expires at: " + created.ExpiresAt.Format(time.RFC3339) + "\n"
				}
			}

			answer = nil
			_, err = kitchen.patiently(ctx, kitchenLaunchPatience, method, jotPath, session, body, &answer)
			if err == nil {
				var updated jotState
				updated, err = readJotState(answer)
				if err == nil && (updated.Login != state.Login || *updated.Configured == remove) {
					err = errors.New("the Kitchen did not confirm the requested jot change")
				}
			}
			if err != nil {
				if !remove {
					return fmt.Errorf("jot created a token, but the Kitchen update was not confirmed. Check your tokens in jot and revoke any unused token: %w", err)
				}
				return err
			}
			if remove {
				text += "Jot login removed from the Kitchen. Revoke the old token in jot to invalidate existing copies."
			} else {
				text += "Jot login updated in the Kitchen. Old tokens remain valid until expiry or revocation."
			}
			return writeKitchenAnswer(config, opts, text+"\nRelaunch existing private Boxes to apply the change.", answer)
		},
	}
	command.Flags().BoolVar(&status, "status", false, "show whether the Kitchen has a saved token, without calling jot")
	command.Flags().BoolVar(&remove, "remove", false, "remove your saved token from the Kitchen without revoking it in jot")
	command.Flags().StringVar(&expiresIn, "expires-in", "2160h", "lifetime of the new token, for example 168h for seven days")
	command.MarkFlagsMutuallyExclusive("status", "remove", "expires-in")
	return command
}

type jotAutomationToken struct {
	ID         string    `json:"id"`
	Token      string    `json:"token"`
	IdentityID string    `json:"identity_id"`
	ExpiresAt  time.Time `json:"expires_at"`
}

func createJotToken(ctx context.Context, expiresIn string) (jotAutomationToken, error) {
	return createNamedJotToken(ctx, "kitchen", expiresIn)
}

func createNamedJotToken(ctx context.Context, label, expiresIn string) (jotAutomationToken, error) {
	var created jotAutomationToken
	binary, err := exec.LookPath("jot")
	if err != nil {
		return created, errors.New("install jot and sign in with `jot login --server " + jotServer + "`")
	}
	jot := func(args ...string) *exec.Cmd {
		cmd := exec.CommandContext(ctx, binary, append(args, "--server", jotServer)...)
		cmd.Env = append(cmd.Environ(), "JOT_NO_AUTO_UPDATE=1")
		return cmd
	}
	if err := jot("whoami").Run(); err != nil {
		return created, errors.New("could not verify your jot identity. Run `jot login --server " + jotServer + "` and try again")
	}
	output, err := jot("identity", "automation-token", "create", "--label", label, "--expires-in", expiresIn, "--json").Output()
	if err != nil {
		return created, errors.New("jot could not create an automation token. Check your jot login and token permissions")
	}
	if json.Unmarshal(output, &created) != nil || strings.TrimSpace(created.Token) == "" {
		return jotAutomationToken{}, errors.New("jot did not return a readable automation token. Check your tokens in jot before trying again")
	}
	return created, nil
}
