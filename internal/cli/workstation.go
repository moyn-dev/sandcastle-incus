package cli

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/url"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/spf13/cobra"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/workstation"
)

// This file is `sc workstation` (#612, kitchen/docs/adr/0008): a person's own machine with T3
// signs up with a Kitchen, and its service links the Boxes the Kitchen lists for it.

// exitStatusError ends sc with code instead of 1. Execute reads it.
type exitStatusError struct {
	code int
	err  error
}

func (e *exitStatusError) Error() string { return e.err.Error() }
func (e *exitStatusError) Unwrap() error { return e.err }

// workstationPollFloor is the shortest wait between two polls of a sign-up. Tests shorten it.
var workstationPollFloor = time.Second

// workstationSignUpLimit is the longest a sign-up waits for its approval.
const workstationSignUpLimit = 10 * time.Minute

// checkKitchenURL takes an https URL, or an http one on a loopback host only: the sign-up's
// answer carries the polling secret and then the key.
func checkKitchenURL(kitchen string) error {
	parsed, err := url.Parse(kitchen)
	if err != nil || parsed.Host == "" {
		return errors.New("--kitchen takes the Kitchen's URL, such as https://kitchen.example.ts.net")
	}
	switch parsed.Scheme {
	case "https":
		return nil
	case "http":
		host := parsed.Hostname()
		if ip := net.ParseIP(host); host == "localhost" || (ip != nil && ip.IsLoopback()) {
			return nil
		}
		return fmt.Errorf("--kitchen %s is plain http: the key would cross the network unencrypted; give its https URL", kitchen)
	default:
		return errors.New("--kitchen takes the Kitchen's URL, such as https://kitchen.example.ts.net")
	}
}

func workstationDir() workstation.Dir {
	return workstation.Dir(filepath.Join(scconfig.DefaultConfigDir(), "workstation"))
}

func newWorkstationCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "workstation",
		Short: "Make this machine a Workstation of a Kitchen: its T3 links the Boxes the Kitchen gives it",
		Long: "A Workstation is a machine with T3 that a person signs up with the Kitchen. Its service, " +
			"`sc workstation run`, asks the Kitchen which Boxes belong to it and links each one into the " +
			"machine's T3 with `t3 environment link`. The Kitchen never connects to the machine.",
	}
	command.AddCommand(
		newWorkstationSignUpCommand(config, opts),
		newWorkstationRunCommand(config),
		newWorkstationStatusCommand(config, opts),
		newWorkstationServiceCommand(config),
	)
	return command
}

func newWorkstationSignUpCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var kitchen, name string
	var replace bool
	command := &cobra.Command{
		Use:   "sign-up --kitchen <url>",
		Short: "Sign this machine up as a Workstation of a Kitchen",
		Long: "Ask the Kitchen for a sign-up, print the address and the code to type there, and wait until " +
			"the person approves it in the browser (10 minutes at most). The key goes to " +
			"~/.config/sandcastle/workstation/key (mode 0600). There is no link with the code filled in: " +
			"type the code yourself. Signing up again makes a new Workstation and needs --replace.",
		Example: "  sc workstation sign-up --kitchen https://kitchen.example.ts.net\n  sc workstation sign-up --kitchen https://kitchen.example.ts.net --name laptop --replace",
		Args:    cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			kitchen = strings.TrimRight(strings.TrimSpace(kitchen), "/")
			if err := checkKitchenURL(kitchen); err != nil {
				return err
			}
			dir := workstationDir()
			if dir.HasKey() && !replace {
				return fmt.Errorf("this machine is a Workstation already (%s); --replace signs it up as a new one", dir.Key())
			}
			if name == "" {
				name, _ = os.Hostname()
			}
			ctx := cmd.Context()
			client := workstation.Client{Base: kitchen}
			started, err := client.StartSignUp(ctx, cut(name, 63), cut(workstation.T3CLI{}.Version(ctx), 32))
			if err != nil {
				return fmt.Errorf("sign-up at %s: %w", kitchen, err)
			}
			fmt.Fprintf(config.stderr, "Open %s, sign in, and type the code %s.\nWaiting for the approval...\n", started.URL, started.UserCode)
			limit := workstationSignUpLimit
			if started.ExpiresIn > 0 {
				limit = min(limit, time.Duration(started.ExpiresIn)*time.Second)
			}
			interval := max(time.Duration(started.Interval)*time.Second, workstationPollFloor)
			deadline := time.Now().Add(limit)
			for {
				approval, err := client.PollSignUp(ctx, started.Secret)
				var refused *workstation.APIError
				switch {
				case err == nil && approval.State == "approved":
					if approval.Key == "" || approval.Workstation.ID == "" {
						return errors.New("the Kitchen approved the sign-up but sent no key")
					}
					saved := workstation.Config{Kitchen: kitchen, Workstation: approval.Workstation.ID, Name: approval.Workstation.Name}
					if err := dir.SignedUp(approval.Key, saved); err != nil {
						return err
					}
					text := fmt.Sprintf("Approved by %s: this machine is Workstation %s (%s).\nStart its service with `sc workstation service install`.", approval.Login, saved.Workstation, saved.Name)
					return writeOutput(config.stdout, opts.output, text, map[string]string{
						"kitchen": kitchen, "workstation": saved.Workstation, "name": saved.Name, "login": approval.Login,
					})
				case err == nil, errors.As(err, &refused) && refused.Status == 429:
					// pending, or polled too fast
				case errors.As(err, &refused) && refused.Status == 404:
					return errors.New("the Kitchen does not know this sign-up any more; run `sc workstation sign-up` again")
				default:
					return err
				}
				if time.Now().After(deadline) {
					return errors.New("nobody approved the sign-up in time; run `sc workstation sign-up` again")
				}
				select {
				case <-ctx.Done():
					return ctx.Err()
				case <-time.After(interval):
				}
			}
		},
	}
	command.Flags().StringVar(&kitchen, "kitchen", "", "the Kitchen's URL")
	command.Flags().StringVar(&name, "name", "", "the label the approval page shows for this machine (default: its hostname)")
	command.Flags().BoolVar(&replace, "replace", false, "sign up again although this machine has a key; the old Workstation stays until you remove it")
	_ = command.MarkFlagRequired("kitchen")
	return command
}

func cut(text string, n int) string {
	if runes := []rune(text); len(runes) > n {
		return string(runes[:n])
	}
	return text
}

func newWorkstationRunCommand(config commandConfig) *cobra.Command {
	return &cobra.Command{
		Use:   "run",
		Short: "The Workstation's service: link the Boxes the Kitchen lists for this machine",
		Long: "Hold the Workstation's lock, turn linkedEnvironmentsEnabled on in this machine's T3, and ask " +
			"the Kitchen for the Workstation's Boxes in a long poll. On each answer link each running Box that " +
			"is not linked, link again a Box whose access changed or whose link ends within 7 days, and unlink " +
			"a link this service made for a Box that left the list. A link this service did not make is never " +
			"touched. Exits with 3 when the Kitchen refuses the key, so systemd does not restart it.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx, stop := signal.NotifyContext(cmd.Context(), syscall.SIGTERM, os.Interrupt)
			defer stop()
			err := runWorkstation(ctx, config)
			if errors.Is(err, context.Canceled) && ctx.Err() != nil {
				return nil
			}
			if errors.Is(err, workstation.ErrUnauthorized) || errors.Is(err, workstation.ErrNotSignedUp) {
				code := workstation.ExitStopped
				if fromEnv, parseErr := strconv.Atoi(os.Getenv(workstation.StopExitEnv)); parseErr == nil {
					code = fromEnv
				}
				return &exitStatusError{code: code, err: err}
			}
			return err
		},
	}
}

func runWorkstation(ctx context.Context, config commandConfig) error {
	dir := workstationDir()
	saved, err := dir.ReadConfig()
	if err != nil {
		return err
	}
	key, err := dir.ReadKey()
	if err != nil {
		return err
	}
	lock, err := workstation.Lock(ctx, dir, config.stderr)
	if err != nil {
		return err
	}
	defer lock.Close()
	settings := workstation.T3Settings()
	if changed, err := workstation.AllowLinkedEnvironments(settings); err != nil {
		return err
	} else if changed {
		fmt.Fprintf(config.stderr, "turned linkedEnvironmentsEnabled on in %s\n", settings)
	}
	fmt.Fprintf(config.stderr, "Workstation %s (%s) of %s: waiting for its Boxes\n", saved.Workstation, saved.Name, saved.Kitchen)
	service := &workstation.Service{
		Dir:    dir,
		Client: workstation.Client{Base: saved.Kitchen, Key: key},
		T3:     workstation.T3CLI{},
		Log:    config.stderr,
	}
	return service.Run(ctx)
}

func newWorkstationStatusCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "status",
		Short: "Show this machine's Workstation: its Kitchen, whether it has a key, and the links its service made",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			dir := workstationDir()
			saved, configErr := dir.ReadConfig()
			if configErr != nil && !errors.Is(configErr, workstation.ErrNotSignedUp) {
				return configErr
			}
			state, err := dir.ReadState()
			if err != nil {
				return err
			}
			answer := struct {
				workstation.Config
				KeyPresent bool                        `json:"key_present"`
				Links      map[string]workstation.Link `json:"links"`
			}{saved, dir.HasKey(), state.Links}
			var text strings.Builder
			if configErr != nil {
				text.WriteString("This machine is no Workstation: `sc workstation sign-up --kitchen <url>` makes it one.\n")
			} else {
				fmt.Fprintf(&text, "Workstation %s (%s) of %s\n", saved.Workstation, saved.Name, saved.Kitchen)
			}
			fmt.Fprintf(&text, "key: %s\n", map[bool]string{true: "present (" + dir.Key() + ")", false: "missing"}[answer.KeyPresent])
			if len(state.Links) == 0 {
				text.WriteString("links: none")
			} else {
				text.WriteString("links:")
				boxes := make([]string, 0, len(state.Links))
				for box := range state.Links {
					boxes = append(boxes, box)
				}
				slices.Sort(boxes)
				for _, box := range boxes {
					link := state.Links[box]
					fmt.Fprintf(&text, "\n  %s  %s  %s  environment %s  until %s", box, link.URL, link.Access, link.EnvironmentID, link.LinkUntil.UTC().Format(time.RFC3339))
				}
			}
			return writeOutput(config.stdout, opts.output, text.String(), answer)
		},
	}
}

func newWorkstationServiceCommand(config commandConfig) *cobra.Command {
	command := &cobra.Command{
		Use:   "service",
		Short: "Install or remove the Workstation's service (systemd user unit on Linux, launchd agent on macOS)",
	}
	command.AddCommand(&cobra.Command{
		Use:   "install",
		Short: "Install and start sc-workstation, which runs `sc workstation run`; safe to repeat",
		Args:  cobra.NoArgs,
		RunE: func(*cobra.Command, []string) error {
			installer, err := workstationInstaller(config)
			if err != nil {
				return err
			}
			return installer.Install()
		},
	}, &cobra.Command{
		Use:   "uninstall",
		Short: "Stop and remove sc-workstation; the key and the links stay",
		Args:  cobra.NoArgs,
		RunE: func(*cobra.Command, []string) error {
			installer, err := workstationInstaller(config)
			if err != nil {
				return err
			}
			return installer.Uninstall()
		},
	})
	return command
}

func workstationInstaller(config commandConfig) (workstation.Installer, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return workstation.Installer{}, err
	}
	sc, err := runningSC()
	if err != nil {
		return workstation.Installer{}, err
	}
	return workstation.Installer{Home: home, GOOS: runtime.GOOS, SC: sc, Path: servicePath(home, sc), UID: os.Getuid(), Out: config.stdout}, nil
}

// runningSC is the absolute path of this sc. It keeps the name on PATH (such as ~/.local/bin/sc)
// when that leads to the same file, so an update that replaces the file behind it still runs.
func runningSC() (string, error) {
	self, err := os.Executable()
	if err != nil {
		return "", err
	}
	resolved, err := filepath.EvalSymlinks(self)
	if err != nil {
		return "", err
	}
	for _, name := range []string{filepath.Base(os.Args[0]), "sc"} {
		onPath, err := exec.LookPath(name)
		if err != nil || !filepath.IsAbs(onPath) {
			continue
		}
		if same, err := filepath.EvalSymlinks(onPath); err == nil && same == resolved {
			return onPath, nil
		}
	}
	return resolved, nil
}

// servicePath is the service's PATH: where t3 is now, where sc is, mise's shims and the usual.
func servicePath(home, sc string) string {
	var dirs []string
	if t3, err := exec.LookPath("t3"); err == nil {
		if abs, err := filepath.Abs(t3); err == nil {
			dirs = append(dirs, filepath.Dir(abs))
		}
	}
	dirs = append(dirs, filepath.Dir(sc), filepath.Join(home, ".local", "bin"), filepath.Join(home, ".local", "share", "mise", "shims"),
		"/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin")
	var unique []string
	for _, dir := range dirs {
		if !slices.Contains(unique, dir) {
			unique = append(unique, dir)
		}
	}
	return strings.Join(unique, ":")
}
