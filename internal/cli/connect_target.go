package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

// A Launch Target is recognised only where the argument cannot be a machine
// reference: a machine name starts with a letter and holds no "/" or "#", and
// a Sandcastle Path starts with "/", "./", "../" or "~". So `sc connect
// <machine>` keeps its meaning, also on an install without a Kitchen.
func isLaunchTarget(arg string) bool {
	arg = strings.TrimSpace(arg)
	if arg == "" || isPathReference(arg) {
		return false
	}
	return isIssueNumber(arg) || strings.ContainsAny(arg, "/#")
}

func isIssueNumber(arg string) bool {
	_, err := strconv.ParseUint(arg, 10, 64)
	return err == nil && !strings.HasPrefix(arg, "+")
}

// kitchenPollInterval is how often sc asks the Kitchen about a sign-in or a
// launch. Tests shorten it.
var kitchenPollInterval = 2 * time.Second

// kitchenRetryBackoff is the first wait after a request the Kitchen failed
// to answer. Each further wait doubles, up to eight times this. Tests shorten it.
var kitchenRetryBackoff = time.Second

// kitchenPollPatience is how long sc keeps asking about a launch or a sign-in
// that is under way while the Kitchen fails to answer: long enough for a
// Kitchen that restarts on an update, or stalls for seconds under load.
var kitchenPollPatience = 2 * time.Minute

// kitchenLaunchPatience is the same for the launch request, where nothing is
// under way yet that would be lost by stopping.
var kitchenLaunchPatience = 30 * time.Second

// gitOriginURL is the remote of the clone sc runs in. Tests replace it.
var gitOriginURL = func(ctx context.Context) (string, error) {
	out, err := exec.CommandContext(ctx, "git", "config", "--get", "remote.origin.url").Output()
	return strings.TrimSpace(string(out)), err
}

// kitchenLocator is the Auth App call that says where the Kitchen is.
type kitchenLocator interface {
	TenantAccess(context.Context) (authapp.TenantAccessListResult, error)
}

func locateKitchen(ctx context.Context, config commandConfig) (*authapp.KitchenAddress, error) {
	client, err := tenantClient(config)
	if err != nil {
		return nil, err
	}
	locator, ok := client.(kitchenLocator)
	if !ok {
		return nil, nil
	}
	access, err := locator.TenantAccess(ctx)
	if err != nil {
		return nil, err
	}
	return access.Kitchen, nil
}

// connectTarget launches the Box for a Launch Target through the Kitchen when
// it is not there yet, and hands its Sandcastle Path to connect.
func connectTarget(ctx context.Context, config commandConfig, target string, connect func(path string) error) error {
	kitchen, err := locateKitchen(ctx, config)
	if err != nil {
		return err
	}
	if kitchen == nil {
		return fmt.Errorf("%q names a Launch Target (a GitHub URL, owner/repo, owner/repo#n or an issue number), "+
			"but this install has no Kitchen to launch a Box for it. A machine name starts with a letter and has no / or #", target)
	}
	base := strings.TrimRight(kitchen.URL, "/")
	if !kitchen.Member {
		return fmt.Errorf("the Kitchen at %s launches Boxes into a Shared Tenant you are not a member of, so sc cannot connect "+
			"you to a Box: connecting needs Tenant Access to that tenant. The Kitchen works in the browser: %s/go?url=%s. "+
			"To connect from a terminal, ask an operator for Tenant Access", base, base, url.QueryEscape(target))
	}
	if isIssueNumber(target) {
		if target, err = cloneTarget(ctx, target); err != nil {
			return err
		}
	}
	client := kitchenClient{base: base, store: kitchenTokenPath(config), stderr: config.stderr, openBrowser: config.openBrowser}
	box, err := client.launch(ctx, target)
	if err != nil {
		return err
	}
	// The Box is reached by its Sandcastle Path; anything else would be read
	// as a Launch Target again and ask the Kitchen forever.
	if !strings.HasPrefix(box.Path, "/") {
		return fmt.Errorf("the Kitchen named %q as Box %s's Sandcastle Path, which is no absolute path; its KITCHEN_LAUNCH_PROJECT must start with /", box.Path, box.Machine)
	}
	return connect(box.Path)
}

// cloneTarget turns a bare number into owner/repo#n from the clone's origin.
func cloneTarget(ctx context.Context, number string) (string, error) {
	origin, err := gitOriginURL(ctx)
	if err != nil || origin == "" {
		return "", fmt.Errorf("%s names an issue or pull request of the clone you are in, and this directory is not a git clone with a remote named origin; name the repository too, as owner/repo#%s", number, number)
	}
	repository, ok := githubRepositoryOf(origin)
	if !ok {
		return "", fmt.Errorf("the clone's origin %q names no owner/repo; name the repository, as owner/repo#%s", origin, number)
	}
	return repository + "#" + number, nil
}

var repositoryPathPattern = regexp.MustCompile(`^([A-Za-z0-9-]+)/([A-Za-z0-9._-]+?)(?:\.git)?/?$`)

// githubRepositoryOf reads owner/repo from a git remote URL in any of the
// forms git accepts: https://host/o/r.git, ssh://git@host:22/o/r, git@host:o/r.
func githubRepositoryOf(remote string) (string, bool) {
	remote = strings.TrimSpace(remote)
	var path string
	if _, rest, ok := strings.Cut(remote, "://"); ok {
		_, path, ok = strings.Cut(rest, "/")
		if !ok {
			return "", false
		}
	} else if host, rest, ok := strings.Cut(remote, ":"); ok && !strings.Contains(host, "/") {
		path = rest
	} else {
		return "", false
	}
	match := repositoryPathPattern.FindStringSubmatch(path)
	if match == nil {
		return "", false
	}
	return match[1] + "/" + match[2], true
}

// kitchenToken is what sc keeps of a Kitchen sign-in, per remote, mode 0600.
// It names the Kitchen it belongs to, so a moved Kitchen never gets it.
type kitchenToken struct {
	Kitchen string `json:"kitchen"`
	Token   string `json:"token"`
	Login   string `json:"login,omitempty"`
}

func kitchenTokenPath(config commandConfig) string {
	remote := strings.TrimSpace(config.adminConfig.Remote)
	if remote == "" {
		remote = "default"
	}
	return filepath.Join(scconfig.DefaultConfigDir(), remote, "kitchen-token.json")
}

func readKitchenToken(path, kitchen string) string {
	data, err := os.ReadFile(path)
	if err != nil {
		return ""
	}
	var stored kitchenToken
	if json.Unmarshal(data, &stored) != nil || stored.Kitchen != kitchen {
		return ""
	}
	return strings.TrimSpace(stored.Token)
}

func writeKitchenToken(path string, token kitchenToken) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	data, err := json.Marshal(token)
	if err != nil {
		return err
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, data, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}

// kitchenClient speaks the Kitchen's CLI API (kitchen/AGENTS.md, "sc connect").
type kitchenClient struct {
	base        string
	store       string
	stderr      io.Writer
	openBrowser func(string)
	http        *http.Client
}

type kitchenBox struct {
	State   string `json:"state"`
	Job     int64  `json:"job"`
	Machine string `json:"machine"`
	Path    string `json:"path"`
	URL     string `json:"url"`
}

type kitchenError struct {
	status  int
	message string
}

func (e *kitchenError) Error() string {
	return fmt.Sprintf("the Kitchen answered %d: %s", e.status, e.message)
}

func (c kitchenClient) do(ctx context.Context, method, path, token string, body any, into any) (int, error) {
	var reader io.Reader
	if body != nil {
		encoded, err := json.Marshal(body)
		if err != nil {
			return 0, err
		}
		reader = bytes.NewReader(encoded)
	}
	request, err := http.NewRequestWithContext(ctx, method, c.base+path, reader)
	if err != nil {
		return 0, err
	}
	request.Header.Set("Accept", "application/json")
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	if token != "" {
		request.Header.Set("Authorization", "Bearer "+token)
	}
	client := c.http
	if client == nil {
		client = &http.Client{Timeout: 60 * time.Second}
	}
	response, err := client.Do(request)
	if err != nil {
		return 0, fmt.Errorf("reach the Kitchen at %s: %w", c.base, err)
	}
	defer response.Body.Close()
	data, err := io.ReadAll(io.LimitReader(response.Body, 4<<20))
	if err != nil {
		// An answer cut off on the way is no answer.
		return 0, fmt.Errorf("read the Kitchen's answer from %s: %w", c.base, err)
	}
	if response.StatusCode >= 400 {
		var answer struct {
			Error   string `json:"error"`
			Message string `json:"message"`
		}
		_ = json.Unmarshal(data, &answer)
		message := firstNonEmptyString(answer.Error, answer.Message, strings.TrimSpace(response.Status))
		return response.StatusCode, &kitchenError{status: response.StatusCode, message: message}
	}
	if into != nil && len(data) > 0 {
		if err := json.Unmarshal(data, into); err != nil {
			return response.StatusCode, fmt.Errorf("the Kitchen's answer to %s %s is not readable: %w", method, path, err)
		}
	}
	return response.StatusCode, nil
}

// patiently is do for a request that does no harm when it is sent again. A
// request the Kitchen failed to answer (no answer at all, or a 5xx) is sent
// again, after a wait that doubles from kitchenRetryBackoff to eight times
// that, until the Kitchen answers or has failed for patience, counted from the
// first failed request to the start of the last one. Any other answer, a 401,
// 403 or 404 among them, is returned at once.
func (c kitchenClient) patiently(ctx context.Context, patience time.Duration, method, path, token string, body any, into any) (int, error) {
	var failing time.Time
	wait := kitchenRetryBackoff
	for {
		asked := time.Now()
		status, err := c.do(ctx, method, path, token, body, into)
		if err == nil || ctx.Err() != nil || (status != 0 && status < 500) {
			return status, err
		}
		if failing.IsZero() {
			failing = asked
			fmt.Fprintf(c.stderr, "The Kitchen failed a request (%v). Asking again for up to %s.\n", err, patience)
		}
		left := patience - time.Since(failing)
		if left <= 0 {
			return status, fmt.Errorf("the Kitchen kept failing for %s: %w", patience, err)
		}
		if sleepContext(ctx, min(wait, left)) != nil {
			return status, ctx.Err()
		}
		wait = min(wait*2, 8*kitchenRetryBackoff)
	}
}

// launch asks the Kitchen for the Box of a target, signing in first when sc
// holds no token, and again when the Kitchen needs a fresh GitHub grant.
func (c kitchenClient) launch(ctx context.Context, target string) (kitchenBox, error) {
	token := readKitchenToken(c.store, c.base)
	for attempt := 0; attempt < 3; attempt++ {
		if token == "" {
			var err error
			if token, err = c.signIn(ctx, ""); err != nil {
				return kitchenBox{}, err
			}
		}
		var box kitchenBox
		// Safe to repeat: the Kitchen answers a second request for a target
		// with the launch that is under way or the Box that is ready, and a
		// grant launches one Box.
		status, err := c.patiently(ctx, kitchenLaunchPatience, http.MethodPost, "/api/cli/launches", token, map[string]string{"target": target}, &box)
		switch {
		case status == http.StatusUnauthorized:
			_ = os.Remove(c.store)
			token = ""
			continue
		case status == http.StatusPreconditionRequired:
			fmt.Fprintln(c.stderr, "The Kitchen needs your GitHub access once more to launch a new Box.")
			// A renewal of a token revoked meanwhile mints a new one.
			if token, err = c.signIn(ctx, token); err != nil {
				return kitchenBox{}, err
			}
			continue
		case err != nil:
			return kitchenBox{}, err
		}
		if box.State == "launching" {
			if err := c.follow(ctx, token, box); err != nil {
				return kitchenBox{}, err
			}
		}
		if strings.TrimSpace(box.Path) == "" {
			return kitchenBox{}, fmt.Errorf("the Kitchen named no Sandcastle Path for Box %s", box.Machine)
		}
		return box, nil
	}
	return kitchenBox{}, errors.New("the Kitchen kept refusing this sign-in; run `sc kitchen sign-out` and try again")
}

type kitchenSignIn struct {
	UserCode  string `json:"user_code"`
	Secret    string `json:"secret"`
	URL       string `json:"url"`
	Interval  int    `json:"interval"`
	ExpiresIn int    `json:"expires_in"`
}

// signIn runs the Kitchen's browser sign-in for sc. With renew, the approval
// gives that token a fresh GitHub grant instead of minting a new token.
func (c kitchenClient) signIn(ctx context.Context, renew string) (string, error) {
	hostname, _ := os.Hostname()
	var start kitchenSignIn
	if _, err := c.do(ctx, http.MethodPost, "/api/cli/sign-ins", renew, map[string]string{"name": "sc on " + hostname}, &start); err != nil {
		return "", err
	}
	fmt.Fprintf(c.stderr, "Sign in to the Kitchen: open %s\nand enter the code %s.\n", start.URL, start.UserCode)
	if c.openBrowser != nil {
		c.openBrowser(start.URL)
	}
	interval := max(kitchenPollInterval, time.Duration(start.Interval)*time.Second)
	deadline := time.Now().Add(time.Duration(max(start.ExpiresIn, 60)) * time.Second)
	for time.Now().Before(deadline) {
		if err := sleepContext(ctx, interval); err != nil {
			return "", err
		}
		var answer struct {
			State string `json:"state"`
			Login string `json:"login"`
			Token string `json:"token"`
		}
		// Repeating does no harm, and helps while the sign-in is pending. An
		// approved answer that was lost is not recovered: the Kitchen hands
		// the token out once, so the next poll is a 404 and the sign-in ends
		// as expired, as it did before sc repeated anything.
		status, err := c.patiently(ctx, kitchenPollPatience, http.MethodPost, "/api/cli/sign-ins/poll", "", map[string]string{"secret": start.Secret}, &answer)
		if status == http.StatusTooManyRequests {
			interval *= 2
			continue
		}
		if status == http.StatusGone || status == http.StatusNotFound {
			return "", errors.New("the Kitchen sign-in expired before it was approved; run the command again")
		}
		if err != nil {
			return "", err
		}
		if answer.State != "approved" {
			continue
		}
		token := firstNonEmptyString(answer.Token, renew)
		if token == "" {
			return "", errors.New("the Kitchen approved the sign-in but sent no token")
		}
		if answer.Token != "" {
			if err := writeKitchenToken(c.store, kitchenToken{Kitchen: c.base, Token: token, Login: answer.Login}); err != nil {
				return "", fmt.Errorf("keep the Kitchen token: %w", err)
			}
		}
		fmt.Fprintf(c.stderr, "Signed in to the Kitchen as %s.\n", answer.Login)
		return token, nil
	}
	return "", errors.New("the Kitchen sign-in expired before it was approved; run the command again")
}

type kitchenJob struct {
	State   string `json:"state"`
	Machine string `json:"machine"`
	Exit    *int   `json:"exit"`
	Failure string `json:"failure"`
	Phases  []struct {
		N    int    `json:"n"`
		Name string `json:"name"`
	} `json:"phases"`
	Lines []struct {
		ID    int64  `json:"id"`
		Phase int    `json:"phase"`
		Text  string `json:"text"`
	} `json:"lines"`
}

// follow prints a launch's log as it grows, by phase, until the job ends.
func (c kitchenClient) follow(ctx context.Context, token string, box kitchenBox) error {
	fmt.Fprintf(c.stderr, "Launching Box %s.\n", box.Machine)
	var after int64
	shown := -1
	for {
		var job kitchenJob
		path := fmt.Sprintf("/api/cli/jobs/%d?after=%d", box.Job, after)
		if status, err := c.patiently(ctx, kitchenPollPatience, http.MethodGet, path, token, nil, &job); err != nil {
			if ctx.Err() == nil && (status == 0 || status >= 500) {
				return fmt.Errorf("%w. The launch of Box %s may still be running: run the command again to follow it, or see %s/jobs/%d", err, box.Machine, c.base, box.Job)
			}
			return err
		}
		names := map[int]string{}
		for _, phase := range job.Phases {
			names[phase.N] = phase.Name
		}
		for _, line := range job.Lines {
			if line.Phase != shown && line.Phase > 0 {
				fmt.Fprintf(c.stderr, "== %d. %s\n", line.Phase, names[line.Phase])
				shown = line.Phase
			}
			fmt.Fprintln(c.stderr, line.Text)
			after = line.ID
		}
		if len(job.Lines) > 0 && (job.State == "done" || job.State == "failed") {
			continue
		}
		switch job.State {
		case "done":
			fmt.Fprintf(c.stderr, "Box %s is ready.\n", box.Machine)
			return nil
		case "failed":
			return fmt.Errorf("the launch of Box %s failed: %s. The log is at %s/jobs/%d", box.Machine, firstNonEmptyString(job.Failure, "no reason given"), c.base, box.Job)
		}
		if len(job.Lines) == 0 {
			if err := sleepContext(ctx, kitchenPollInterval); err != nil {
				return err
			}
		}
	}
}

func sleepContext(ctx context.Context, d time.Duration) error {
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

// signOut revokes the Kitchen token sc holds for this remote and forgets it.
func signOutOfKitchen(ctx context.Context, config commandConfig) error {
	path := kitchenTokenPath(config)
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		fmt.Fprintln(config.stdout, "Not signed in to a Kitchen.")
		return nil
	}
	if err != nil {
		return err
	}
	var stored kitchenToken
	if err := json.Unmarshal(data, &stored); err == nil && stored.Kitchen != "" && stored.Token != "" {
		client := kitchenClient{base: stored.Kitchen, stderr: config.stderr}
		status, err := client.do(ctx, http.MethodDelete, "/api/cli/token", stored.Token, nil, nil)
		if err != nil && status != http.StatusUnauthorized {
			return fmt.Errorf("revoke the Kitchen token (kept at %s): %w", path, err)
		}
	}
	if err := os.Remove(path); err != nil {
		return err
	}
	fmt.Fprintf(config.stdout, "Signed out of the Kitchen at %s.\n", firstNonEmptyString(stored.Kitchen, "an unknown address"))
	return nil
}

func newKitchenCommand(config commandConfig) *cobra.Command {
	command := &cobra.Command{
		Use:   "kitchen",
		Short: "The Kitchen sign-in that `sc connect <target>` uses",
	}
	command.AddCommand(&cobra.Command{
		Use:   "sign-out",
		Short: "Revoke the Kitchen token sc holds for the current remote, and forget it",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			return signOutOfKitchen(cmd.Context(), config)
		},
	})
	return command
}
