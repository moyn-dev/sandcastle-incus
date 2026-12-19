package cli

import (
	"bytes"
	"context"
	_ "embed"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/spf13/cobra"
)

//go:embed kitchen_mcp_setup.py
var mcpSetup string

//go:embed kitchen_mcp_bridge.py
var mcpBridge string

func newKitchenMCPCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	parent := &cobra.Command{Use: "mcp", Short: "Manage Kitchen MCP for Codex on a private machine"}
	for _, sub := range []struct{ action, help string }{
		{"connect", "Give Codex on a trusted machine your Kitchen access"},
		{"status", "Check whoami and list_boxes from the machine"},
		{"disconnect", "Revoke the dedicated jot token and remove the Codex connection"},
	} {
		action := sub.action
		var yes bool
		var lifetime string
		cmd := &cobra.Command{
			Use:               action + " [[remote:]project:]machine",
			Args:              cobra.ExactArgs(1),
			ValidArgsFunction: pathCompletion(config, levelMachine),
			Short:             sub.help,
			RunE: func(cmd *cobra.Command, args []string) error {
				if action == "connect" {
					if d, err := time.ParseDuration(lifetime); err != nil || d <= 0 {
						return errors.New("--expires-in must be a positive duration such as 168h")
					}
				}
				return withResolvedV2Machine(cmd, config, args[0], func(ctx context.Context, c commandConfig, s tenant.Summary, ref string) error {
					machine, err := dialV2Machine(ctx, c, s, ref, launchV2Options{Quiet: true, ConfirmCreate: func(_, _ string) error { return errors.New("choose an existing machine for Kitchen MCP") }})
					if err != nil {
						return err
					}
					if machine.bare {
						return errors.New("Kitchen MCP requires SSH, Python 3 and Codex")
					}
					path := filepath.Join(filepath.Dir(kitchenTokenPath(c)), "kitchen-mcp", s.Tenant, machine.project, machine.machine+".json")
					return manageKitchenMCP(ctx, c, machine, path, action, lifetime, yes, opts)
				})
			},
		}
		if action == "connect" {
			cmd.Flags().BoolVar(&yes, "yes", false, "grant access without prompting")
			cmd.Flags().StringVar(&lifetime, "expires-in", "168h", "lifetime of the dedicated jot automation token")
		}
		parent.AddCommand(cmd)
	}
	return parent
}

// Keep the revocation ID locally. A machine must never choose which of the
// operator's jot tokens to revoke.
type mcpGrant struct {
	ID      string `json:"id"`
	Revoked bool   `json:"revoked,omitempty"`
	Login   string `json:"login"`
	URL     string `json:"url"`
}

func manageKitchenMCP(ctx context.Context, c commandConfig, m dialedV2Machine, path, action, lifetime string, yes bool, opts *rootOptions) error {
	target := currentMachinePath(c, m.project, m.machine)
	var grant mcpGrant
	saved, err := os.ReadFile(path)
	switch {
	case err == nil:
		if json.Unmarshal(saved, &grant) != nil || grant.ID == "" {
			return fmt.Errorf("invalid Kitchen MCP record at %s", path)
		}
		if action == "disconnect" {
			if !grant.Revoked {
				if err := revokeMCP(ctx, grant.ID); err != nil {
					return err
				}
				grant.Revoked = true
				record, _ := json.Marshal(grant)
				if err := writeFileAtomic(path, record); err != nil {
					return err
				}
			}
			err := machineMCP(ctx, m, "disconnect", grant, "")
			if err != nil {
				return fmt.Errorf("token revoked, machine cleanup failed: %w", err)
			}
			if err := os.Remove(path); err != nil {
				return err
			}
			return writeKitchenAnswer(c, opts, fmt.Sprintf("Disconnected Kitchen MCP on %s.", target), map[string]any{"machine": target, "connected": false})
		}
		if grant.Revoked {
			return errors.New("token revoked; retry sc kitchen mcp disconnect to finish cleanup")
		}
		if err := machineMCP(ctx, m, "status", grant, ""); err != nil {
			return err
		}
	case !errors.Is(err, os.ErrNotExist):
		return err
	case action != "connect":
		return fmt.Errorf("no local Kitchen MCP grant for %s; use the computer that connected it", target)
	default:
		kitchen, err := kitchenFor(ctx, c)
		if err != nil {
			return err
		}
		u, err := url.Parse(kitchen.base)
		if err != nil || u.Scheme != "https" || u.Hostname() == "" || u.User != nil || u.RawQuery != "" || u.Fragment != "" {
			return errors.New("Kitchen MCP requires an HTTPS Kitchen URL")
		}
		var me kitchenMe
		if _, err = kitchen.read(ctx, "/api/cli/me", &me); err != nil {
			return err
		}
		if me.Login == "" {
			return errors.New("Kitchen did not identify your login")
		}
		grant = mcpGrant{Login: me.Login, URL: kitchen.base + "/mcp"}
		prompt := fmt.Sprintf("Give code on %s a jot token for %s at %s for %s? It can read threads, delete Boxes and access jot.", target, printable(me.Login), kitchen.base, lifetime)
		if !yes {
			if _, err := confirmMissingYesNamed(c, prompt, prompt+" Pass --yes to grant access.", "connection canceled"); err != nil {
				return err
			}
		}
		if err := machineMCP(ctx, m, "preflight", grant, ""); err != nil {
			return err
		}
		token, err := createNamedJotToken(ctx, "kitchen-mcp-"+m.machine, lifetime)
		if err != nil {
			return err
		}
		if token.ID == "" {
			return errors.New("jot returned no token ID; revoke the new kitchen-mcp token in jot")
		}
		grant.ID = token.ID
		if err := installMCP(ctx, m, path, grant, token.Token); err != nil {
			cleanup, cancel := context.WithTimeout(context.WithoutCancel(ctx), 20*time.Second)
			defer cancel()
			return errors.Join(err, revokeMCP(cleanup, grant.ID))
		}
	}
	text := fmt.Sprintf("Kitchen MCP connected on %s as %s (%s). Start a new Codex session to use it.", target, printable(grant.Login), grant.URL)
	return writeKitchenAnswer(c, opts, text, map[string]any{"machine": target, "connected": true, "login": grant.Login, "url": grant.URL})
}

func installMCP(ctx context.Context, m dialedV2Machine, path string, g mcpGrant, token string) error {
	// Verify the identity before sending the credential to another machine.
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, g.URL, strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"whoami","arguments":{}}}`))
	if err != nil {
		return err
	}
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("Content-Type", "application/json")
	client := http.Client{Timeout: 30 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	res, err := client.Do(req)
	if err != nil {
		return errors.New("could not reach Kitchen MCP over HTTPS")
	}
	defer res.Body.Close()
	var reply struct {
		Result struct {
			StructuredContent kitchenMe
			IsError           bool
		}
	}
	if res.StatusCode != 200 || json.NewDecoder(res.Body).Decode(&reply) != nil || reply.Result.IsError || reply.Result.StructuredContent.Login != g.Login {
		return errors.New("Kitchen MCP could not confirm your login; check your jot account link with sc update-jot-login")
	}
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		return err
	}
	file, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	if err := errors.Join(json.NewEncoder(file).Encode(g), file.Close()); err != nil {
		return errors.Join(err, os.Remove(path))
	}
	if err := machineMCP(ctx, m, "connect", g, token); err != nil {
		return errors.Join(err, os.Remove(path))
	}
	return nil
}

func revokeMCP(ctx context.Context, id string) error {
	cmd := exec.CommandContext(ctx, "jot", "identity", "automation-token", "revoke", id, "--server", jotServer, "--json")
	cmd.Env = append(cmd.Environ(), "JOT_NO_AUTO_UPDATE=1")
	if cmd.Run() != nil {
		return fmt.Errorf("could not revoke jot token %s; check your jot login and revoke it in jot", printable(id))
	}
	return nil
}

func machineMCP(ctx context.Context, m dialedV2Machine, action string, g mcpGrant, token string) error {
	input := map[string]any{"action": action, "id": g.ID}
	if action == "connect" {
		input["connection"] = map[string]string{"url": g.URL, "login": g.Login, "id": g.ID, "token": token}
		input["bridge"] = mcpBridge
	}
	data, _ := json.Marshal(input)
	line := remoteCommandLine([]string{"python3", "-I", "-c", mcpBridge + "\n" + mcpSetup, "setup"})
	args := append([]string{"-T"}, m.sshArgs...)
	cmd := exec.CommandContext(ctx, "ssh", append(args, line)...)
	cmd.Stdin = bytes.NewReader(data)
	err := cmd.Run()
	if err == nil {
		return nil
	}
	var failed *exec.ExitError
	if errors.As(err, &failed) {
		switch failed.ExitCode() {
		case 10:
			return errors.New("could not configure Codex; check codex mcp list on the machine")
		case 11:
			return errors.New("Codex already has a different kitchen MCP server; left it unchanged")
		case 12:
			return errors.New("machine could not verify Kitchen MCP; check tailnet access, token expiry and jot login")
		case 13:
			return errors.New("Kitchen MCP needs a machine-local home directory")
		case 14:
			return errors.New("another Kitchen MCP grant exists; disconnect from the computer that set it up")
		case 16:
			return errors.New("Kitchen MCP setup is already in progress on the machine")
		case 15:
			return errors.New("Kitchen MCP is missing or disabled; disconnect and reconnect")
		}
	}
	return fmt.Errorf("Kitchen MCP setup failed; check SSH and Python 3 on the machine: %w", err)
}
