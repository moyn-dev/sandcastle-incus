package cli

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

// This file is sc's client for the Kitchen's CLI API (kitchen/AGENTS.md,
// "sc connect <target>"). `sc connect <target>` and every `sc box` and
// `sc kitchen` command go through it.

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

// kitchenAnswerTimeout is how long sc waits for the Kitchen's answer to one
// request. Tests shorten it.
var kitchenAnswerTimeout = 60 * time.Second

// kitchenPairingTimeout and kitchenSessionsTimeout are the same for the
// routes the Kitchen itself gives more time than that: each is a little above
// the route's Timeout::after in kitchen/src/routes/api.rs (cli_boxes), so the
// Kitchen's own answer arrives before sc gives up. The pairing route has
// Timeout::after(3.minutes()), the two sessions routes Timeout::after(75.seconds()).
var (
	kitchenPairingTimeout  = 3*time.Minute + 15*time.Second
	kitchenSessionsTimeout = 75*time.Second + 15*time.Second
)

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

// newKitchenClient is the client for the Kitchen at base, with the token sc
// keeps for the current remote.
func newKitchenClient(config commandConfig, base string) kitchenClient {
	return kitchenClient{base: strings.TrimRight(base, "/"), store: kitchenTokenPath(config), stderr: config.stderr, openBrowser: config.openBrowser}
}

// kitchenFor is the client every `sc box` and `sc kitchen` command starts
// from. It finds the Kitchen as `sc connect <target>` does and, unlike it,
// asks for no Tenant Access: a person who is not a member of the Shared Tenant
// uses these commands as they use the Kitchen's pages.
func kitchenFor(ctx context.Context, config commandConfig) (kitchenClient, error) {
	kitchen, err := locateKitchen(ctx, config)
	if err != nil {
		return kitchenClient{}, err
	}
	if kitchen == nil || strings.TrimSpace(kitchen.URL) == "" {
		return kitchenClient{}, errors.New("this install has no Kitchen, so there are no Boxes to manage; `sc ls` lists your machines")
	}
	return newKitchenClient(config, kitchen.URL), nil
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
	// timeout is how long one answer may take, where it is not
	// kitchenAnswerTimeout.
	timeout time.Duration
	// once has call send a request one time only, whatever its method.
	once bool
}

// waiting is the client for a route the Kitchen gives timeout to answer.
func (c kitchenClient) waiting(timeout time.Duration) kitchenClient {
	c.timeout = timeout
	return c
}

// sendingOnce is the client for a request whose second sending would get a
// different answer than the first: sc then says that it does not know how the
// first one went, and not what the second one found.
func (c kitchenClient) sendingOnce() kitchenClient {
	c.once = true
	return c
}

type kitchenBox struct {
	State   string `json:"state"`
	Job     int64  `json:"job"`
	Machine string `json:"machine"`
	Path    string `json:"path"`
	URL     string `json:"url"`
	// Existing, Started and Note say whether the Box was there before the
	// launch and whether the launch started the job it names. A Kitchen
	// from before #547 sends none of them.
	Existing *bool  `json:"existing,omitempty"`
	Started  *bool  `json:"started,omitempty"`
	Note     string `json:"note,omitempty"`
}

// kitchenError is a refusal: the status and the sentence the Kitchen sent,
// with what the three richer errors of its API carry (kitchen/AGENTS.md).
type kitchenError struct {
	status  int
	message string
	// busy is the unfinished job a 409 names, for sc to follow instead.
	busy *kitchenJobRef
	// field is the input a 422 refuses: "name", "value" or "mode".
	field string
}

func (e *kitchenError) Error() string {
	return fmt.Sprintf("the Kitchen answered %d: %s", e.status, e.message)
}

func kitchenErrorOf(response *http.Response, data []byte) *kitchenError {
	var answer struct {
		Error   string `json:"error"`
		Message string `json:"message"`
		Job     int64  `json:"job"`
		Kind    string `json:"kind"`
		Field   string `json:"field"`
	}
	_ = json.Unmarshal(data, &answer)
	refusal := &kitchenError{
		status:  response.StatusCode,
		message: firstNonEmptyString(answer.Error, answer.Message, strings.TrimSpace(response.Status)),
		field:   answer.Field,
	}
	if response.StatusCode == http.StatusConflict && answer.Job != 0 {
		machine, _, _ := strings.Cut(answer.Error, " ")
		refusal.busy = &kitchenJobRef{Job: answer.Job, Kind: answer.Kind, Machine: machine}
	}
	return refusal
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
	timeout := kitchenAnswerTimeout
	if c.timeout > 0 {
		timeout = c.timeout
	}
	client := &http.Client{Timeout: timeout}
	if path == jotPath {
		// A 307 or 308 would replay the personal token at the redirect destination.
		client.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	}
	response, err := client.Do(request)
	if err != nil {
		return 0, fmt.Errorf("reach the Kitchen at %s: %w", c.base, err)
	}
	defer response.Body.Close()
	if path == jotPath && response.StatusCode >= 300 {
		// A proxy may echo the submitted value. Even retry diagnostics must omit the body.
		return response.StatusCode, &kitchenError{status: response.StatusCode, message: http.StatusText(response.StatusCode)}
	}
	data, err := io.ReadAll(io.LimitReader(response.Body, 4<<20))
	if err != nil {
		// An answer cut off on the way is no answer.
		return 0, fmt.Errorf("read the Kitchen's answer from %s: %w", c.base, err)
	}
	if response.StatusCode >= 400 {
		return response.StatusCode, kitchenErrorOf(response, data)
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

// kitchenLaunchRenewal is what sc says before the browser trip a new Box needs.
const kitchenLaunchRenewal = "The Kitchen needs your GitHub access once more to launch a new Box."

// kitchenReadRenewal is the same for a request that asks GitHub who may see
// what another person launched.
const kitchenReadRenewal = "The Kitchen needs your GitHub access once more."

// authorized runs attempt with the Kitchen token sc holds. It signs in first
// when sc holds none, signs in again when the Kitchen answers 401, and renews
// the GitHub grant, saying renewal, when it answers 428. It returns the token
// the attempt got through with.
func (c kitchenClient) authorized(ctx context.Context, renewal string, attempt func(token string) (int, error)) (string, error) {
	token := readKitchenToken(c.store, c.base)
	for tries := 0; tries < 3; tries++ {
		if token == "" {
			var err error
			if token, err = c.signIn(ctx, ""); err != nil {
				return "", err
			}
		}
		status, err := attempt(token)
		switch {
		case status == http.StatusUnauthorized:
			_ = os.Remove(c.store)
			token = ""
			continue
		case status == http.StatusPreconditionRequired:
			fmt.Fprintln(c.stderr, renewal)
			// A renewal of a token revoked meanwhile mints a new one.
			if token, err = c.signIn(ctx, token); err != nil {
				return "", err
			}
			continue
		case err != nil:
			return "", err
		}
		return token, nil
	}
	return "", errors.New("the Kitchen kept refusing this sign-in; run `sc kitchen sign-out` and try again")
}

// call sends one request of an `sc box` or `sc kitchen` command and reads the
// Kitchen's JSON answer into into. It signs in and renews as authorized does.
// A GET, PUT or DELETE the Kitchen failed to answer is sent again, as
// patiently does; a POST is sent once, because a second one could start a
// second thing, and so is every request of a sendingOnce client. A refusal
// comes back as a *kitchenError with its status.
func (c kitchenClient) call(ctx context.Context, method, path string, body any, into any) (int, error) {
	return c.callFor(ctx, kitchenLaunchPatience, method, path, body, into)
}

// callFor is call with the patience it has with a Kitchen that fails to answer.
func (c kitchenClient) callFor(ctx context.Context, patience time.Duration, method, path string, body any, into any) (int, error) {
	var status int
	_, err := c.authorized(ctx, kitchenReadRenewal, func(token string) (int, error) {
		var err error
		if method == http.MethodPost || c.once {
			status, err = c.do(ctx, method, path, token, body, into)
		} else {
			status, err = c.patiently(ctx, patience, method, path, token, body, into)
		}
		return status, err
	})
	return status, err
}

// read is call for a GET whose answer --json prints: it returns the answer
// as the Kitchen sent it, and reads it into shape for the text.
func (c kitchenClient) read(ctx context.Context, path string, shape any) (json.RawMessage, error) {
	var answer json.RawMessage
	if _, err := c.call(ctx, http.MethodGet, path, nil, &answer); err != nil {
		return nil, err
	}
	if err := json.Unmarshal(answer, shape); err != nil {
		return nil, fmt.Errorf("the Kitchen's answer to GET %s is not readable: %w", path, err)
	}
	return answer, nil
}

// launch asks the Kitchen for the Box of a target, signing in first when sc
// holds no token, and again when the Kitchen needs a fresh GitHub grant.
// A launch that failed comes back as the job it failed with, and an error.
func (c kitchenClient) launch(ctx context.Context, target string) (kitchenBox, kitchenFollowed, error) {
	return c.launchWith(ctx, kitchenLaunchBody(target, kitchenFirstThread{}))
}

// kitchenFirstThread is the thread a launch asks the Box to start in place of
// the default one that reads the issue or pull request. No message, no thread.
type kitchenFirstThread struct {
	Message, Title, Model string
}

// kitchenLaunchBody is the body of POST /api/cli/launches.
func kitchenLaunchBody(target string, thread kitchenFirstThread) map[string]any {
	body := map[string]any{"target": target}
	for key, value := range map[string]string{"message": thread.Message, "title": thread.Title, "model": thread.Model} {
		if value != "" {
			body[key] = value
		}
	}
	return body
}

// newKitchenRequestID is the key of one request for another Box.
func newKitchenRequestID() (string, error) {
	key := make([]byte, 16)
	if _, err := rand.Read(key); err != nil {
		return "", err
	}
	return "sc-" + hex.EncodeToString(key), nil
}

// kitchenAnsweredNew refuses the answer to a request for another Box from a
// Kitchen that does not know the request: a Kitchen from before #547 ignores
// new and request_id and answers with the first Box, and sends no existing.
func kitchenAnsweredNew(body map[string]any, box kitchenBox) error {
	if body["new"] != true || box.Existing != nil {
		return nil
	}
	return fmt.Errorf("this Kitchen is too old for --new: it ignored the request for another Box and answered with your first Box for the target, %s, which it launches or has ready; ask its operator to update the Kitchen", box.Machine)
}

// launchWith is launch with the whole body, a first thread included.
func (c kitchenClient) launchWith(ctx context.Context, body map[string]any) (kitchenBox, kitchenFollowed, error) {
	var box kitchenBox
	// Safe to repeat: the Kitchen answers a second request for a target with
	// the launch that is under way or the Box that is ready, a request for
	// another Box with the Box its request_id made, and a grant launches one
	// Box.
	token, err := c.authorized(ctx, kitchenLaunchRenewal, func(token string) (int, error) {
		box = kitchenBox{}
		return c.patiently(ctx, kitchenLaunchPatience, http.MethodPost, "/api/cli/launches", token, body, &box)
	})
	if err != nil {
		return kitchenBox{}, kitchenFollowed{}, err
	}
	if err := kitchenAnsweredNew(body, box); err != nil {
		return kitchenBox{}, kitchenFollowed{}, err
	}
	if box.State == "launching" {
		// The launch is followed with the token that started it, and a
		// refusal ends the follow, as `sc connect <target>` always did.
		poll := func(path string, answer *json.RawMessage) (int, error) {
			return c.patiently(ctx, kitchenPollPatience, http.MethodGet, path, token, nil, answer)
		}
		if followed, err := c.followBy(ctx, kitchenJobRef{Job: box.Job, Kind: "launch", Machine: box.Machine}, poll); err != nil {
			return kitchenBox{}, followed, err
		}
	}
	if strings.TrimSpace(box.Path) == "" {
		return kitchenBox{}, kitchenFollowed{}, fmt.Errorf("the Kitchen named no Sandcastle Path for Box %s", box.Machine)
	}
	return box, kitchenFollowed{}, nil
}

type kitchenSignIn struct {
	UserCode string `json:"user_code"`
	Secret   string `json:"secret"`
	URL      string `json:"url"`
	// URLComplete is URL with the code in it, so the page has it filled in
	// and one click approves. A Kitchen from before it sends none.
	URLComplete string `json:"url_complete"`
	Interval    int    `json:"interval"`
	ExpiresIn   int    `json:"expires_in"`
}

// signIn runs the Kitchen's browser sign-in for sc. With renew, the approval
// gives that token a fresh GitHub grant instead of minting a new token.
func (c kitchenClient) signIn(ctx context.Context, renew string) (string, error) {
	hostname, _ := os.Hostname()
	var start kitchenSignIn
	if _, err := c.do(ctx, http.MethodPost, "/api/cli/sign-ins", renew, map[string]string{"name": "sc on " + hostname}, &start); err != nil {
		return "", err
	}
	link := start.URL
	if start.URLComplete != "" {
		link = start.URLComplete
		fmt.Fprintf(c.stderr, "Sign in to the Kitchen: open %s\nand approve if it shows the code %s.\n", link, start.UserCode)
	} else {
		fmt.Fprintf(c.stderr, "Sign in to the Kitchen: open %s\nand enter the code %s.\n", link, start.UserCode)
	}
	if c.openBrowser != nil {
		c.openBrowser(link)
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
		// The approval ran into GitHub's rate limit and the sign-in is over.
		// The Kitchen's sentence says when to try again, so it stands alone.
		var refusal *kitchenError
		if status == http.StatusFailedDependency && errors.As(err, &refusal) {
			return "", errors.New(refusal.message)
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

// kitchenJob is a job as GET /api/cli/jobs/{job} answers it.
type kitchenJob struct {
	ID      int64  `json:"id"`
	Kind    string `json:"kind"`
	State   string `json:"state"`
	Machine string `json:"machine"`
	Exit    *int   `json:"exit"`
	Failure string `json:"failure"`
	Phases  []struct {
		N       int    `json:"n"`
		Name    string `json:"name"`
		Outcome string `json:"outcome"`
	} `json:"phases"`
	Lines []struct {
		ID    int64  `json:"id"`
		Phase int    `json:"phase"`
		Text  string `json:"text"`
	} `json:"lines"`
	// Links are the ways into the Box, for the starter of a launch while the
	// pairing link is valid.
	Links json.RawMessage `json:"links"`
}

// kitchenJobRef names a job to follow, as the Kitchen's 202 and 409 answers
// name it: {"job", "kind", "machine"}.
type kitchenJobRef struct {
	Job     int64  `json:"job"`
	Kind    string `json:"kind"`
	Machine string `json:"machine"`
}

// kitchenJobWords is what sc says about a job of each kind: when it starts
// to follow it, when the job is done, and what it calls the job in an error.
var kitchenJobWords = map[string]struct{ following, done, noun string }{
	"launch": {"Launching Box %s.", "Box %s is ready.", "launch"},
	"stop":   {"Stopping Box %s.", "Box %s is stopped.", "stop"},
	"delete": {"Deleting Box %s.", "Box %s is deleted.", "delete"},
}

// kitchenFollowed is a job as its follow ended: the Kitchen's last answer
// about it as it came, which --json prints, and what sc read out of it. It is
// empty when the follow ended before the job did.
type kitchenFollowed struct {
	kitchenJob
	answer json.RawMessage
}

// follow prints a job's log to stderr as it grows, by phase, until the job
// ends, and returns the job as it ended. A failed job is an error, and comes
// back with it. Each poll signs in and renews as call does, so a follow
// outlasts the token and the GitHub grant it started with.
func (c kitchenClient) follow(ctx context.Context, followed kitchenJobRef) (kitchenFollowed, error) {
	return c.followBy(ctx, followed, func(path string, answer *json.RawMessage) (int, error) {
		return c.callFor(ctx, kitchenPollPatience, http.MethodGet, path, nil, answer)
	})
}

// followBy is follow with the request that asks the Kitchen for the job.
func (c kitchenClient) followBy(ctx context.Context, followed kitchenJobRef, poll func(path string, answer *json.RawMessage) (int, error)) (kitchenFollowed, error) {
	words, known := kitchenJobWords[followed.Kind]
	if !known {
		words = kitchenJobWords["launch"]
		words.following, words.done, words.noun = "Following the job of Box %s.", "The job of Box %s is done.", "job"
	}
	fmt.Fprintf(c.stderr, words.following+"\n", followed.Machine)
	var after int64
	shown := -1
	for {
		var answer json.RawMessage
		path := fmt.Sprintf("/api/cli/jobs/%d?after=%d", followed.Job, after)
		if status, err := poll(path, &answer); err != nil {
			if ctx.Err() == nil && (status == 0 || status >= 500) {
				return kitchenFollowed{}, fmt.Errorf("%w. The %s of Box %s may still be running: run the command again to follow it, or see %s/jobs/%d", err, words.noun, followed.Machine, c.base, followed.Job)
			}
			return kitchenFollowed{}, err
		}
		var job kitchenJob
		if err := json.Unmarshal(answer, &job); err != nil {
			return kitchenFollowed{}, fmt.Errorf("the Kitchen's answer to GET %s is not readable: %w", path, err)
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
			fmt.Fprintf(c.stderr, words.done+"\n", followed.Machine)
			return kitchenFollowed{job, answer}, nil
		case "failed":
			return kitchenFollowed{job, answer}, fmt.Errorf("the %s of Box %s failed: %s. The log is at %s/jobs/%d", words.noun, followed.Machine, firstNonEmptyString(job.Failure, "no reason given"), c.base, followed.Job)
		}
		if len(job.Lines) == 0 {
			if err := sleepContext(ctx, kitchenPollInterval); err != nil {
				return kitchenFollowed{}, err
			}
		}
	}
}

// download streams the Kitchen's answer to GET path into file, without
// holding it in memory, and returns the path it wrote. With an empty file it
// takes the name the Kitchen gives in Content-Disposition, in the current
// directory, and refuses to replace a file that is there. A named file is
// replaced. It writes beside the file and renames, so a download that fails
// leaves no half file under the name. With the file "-" it writes to stdout
// instead. It signs in and renews as call does.
//
// Nothing else in sc handles a signal: Ctrl-C ends the process where it
// stands, and the file beside the name would stay. So for as long as the
// download runs, SIGINT and SIGTERM end it here, and it removes that file.
func (c kitchenClient) download(ctx context.Context, path, file string, stdout io.Writer) (string, error) {
	ctx, stop := signal.NotifyContext(ctx, os.Interrupt, syscall.SIGTERM)
	defer stop()
	var written string
	_, err := c.authorized(ctx, kitchenReadRenewal, func(token string) (int, error) {
		request, err := http.NewRequestWithContext(ctx, http.MethodGet, c.base+path, nil)
		if err != nil {
			return 0, err
		}
		request.Header.Set("Authorization", "Bearer "+token)
		// No overall timeout: an archive takes as long as it takes, and ctx
		// still ends it. No redirect is followed: the request carries the
		// Kitchen token.
		client := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
		response, err := client.Do(request)
		if err != nil {
			return 0, fmt.Errorf("reach the Kitchen at %s: %w", c.base, err)
		}
		defer response.Body.Close()
		if response.StatusCode >= 400 {
			data, _ := io.ReadAll(io.LimitReader(response.Body, 64<<10))
			return response.StatusCode, kitchenErrorOf(response, data)
		}
		if response.StatusCode >= 300 {
			return response.StatusCode, fmt.Errorf("the Kitchen answered %s to %s, not the file", response.Status, path)
		}
		if file == "-" {
			if _, err := io.Copy(stdout, response.Body); err != nil {
				return 0, fmt.Errorf("read the Kitchen's answer from %s: %w", c.base, err)
			}
			written = file
			return response.StatusCode, nil
		}
		target := file
		if target == "" {
			if target = attachmentName(response.Header.Get("Content-Disposition")); target == "" {
				return response.StatusCode, fmt.Errorf("the Kitchen named no file for %s; name one with -o", path)
			}
			// The Kitchen chose this name, so it replaces nothing.
			if _, err := os.Lstat(target); err == nil {
				return response.StatusCode, fmt.Errorf("%s exists already; name another file with -o", target)
			}
		}
		partial, err := os.CreateTemp(filepath.Dir(target), filepath.Base(target)+".*.part")
		if err != nil {
			return response.StatusCode, err
		}
		defer os.Remove(partial.Name())
		if _, err := io.Copy(partial, response.Body); err != nil {
			partial.Close()
			return 0, fmt.Errorf("read the Kitchen's answer from %s: %w", c.base, err)
		}
		if err := partial.Close(); err != nil {
			return response.StatusCode, err
		}
		if err := os.Rename(partial.Name(), target); err != nil {
			return response.StatusCode, err
		}
		written = target
		return response.StatusCode, nil
	})
	if err != nil && ctx.Err() != nil {
		return "", errors.New("the download was interrupted; nothing is kept of it")
	}
	return written, err
}

// attachmentName is the file name of a Content-Disposition header, without
// any directory a careless or hostile answer put in front of it. A name that
// starts with a dot is no name: a download writes no hidden file.
func attachmentName(header string) string {
	_, params, err := mime.ParseMediaType(header)
	if err != nil {
		return ""
	}
	name := filepath.Base(strings.ReplaceAll(params["filename"], "\\", "/"))
	if name == "/" || strings.HasPrefix(name, ".") {
		return ""
	}
	return name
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
