package workstation

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// Client speaks the Kitchen's Workstation API (/api/workstation, ADR-0009 decisions 3, 9-11).
type Client struct {
	Base string
	// Key is the Workstation key; the sign-up calls need none.
	Key  string
	HTTP *http.Client
}

// ListTimeout is how long one GET /boxes may take: the Kitchen holds it up to 50 seconds.
const ListTimeout = 75 * time.Second

// callTimeout is the limit of every other request.
const callTimeout = 30 * time.Second

// PairingTimeout outlasts the Kitchen's own limit on a pairing (330 s): its `sc` calls on the Box can
// take minutes, and a code is only worth asking for when the answer is awaited.
const PairingTimeout = 345 * time.Second

// ErrUnauthorized is the Kitchen's 401: the key is wrong, expired or its Workstation removed.
var ErrUnauthorized = errors.New("the Kitchen does not accept this Workstation's key (expired, or the Workstation was removed): sign the machine up again with `sc workstation sign-up --replace`")

// ErrSignUpExpired is the poll's 410: the sign-up expired or its key was collected.
var ErrSignUpExpired = errors.New("the sign-up expired before it was approved; run `sc workstation sign-up` again")

// APIError is any other answer that is not a success.
type APIError struct {
	Status int
	// Code is the answer's "error" word or sentence.
	Code string
	// RetryAfter is the answer's retry_after or Retry-After, when it gave one.
	RetryAfter time.Duration
}

func (e *APIError) Error() string {
	if e.Code == "" {
		return fmt.Sprintf("the Kitchen answered %d", e.Status)
	}
	return fmt.Sprintf("the Kitchen answered %d: %s", e.Status, e.Code)
}

// SignUp is the answer to POST /sign-ups.
type SignUp struct {
	UserCode  string `json:"user_code"`
	Secret    string `json:"secret"`
	URL       string `json:"url"`
	Interval  int    `json:"interval"`
	ExpiresIn int    `json:"expires_in"`
}

// Identity names a Workstation.
type Identity struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

// Approval is the poll's answer.
type Approval struct {
	State       string   `json:"state"`
	Key         string   `json:"key"`
	Workstation Identity `json:"workstation"`
	Login       string   `json:"login"`
}

// ListedBox is one Box on the Workstation's list. URL is "" when the Kitchen sent null.
type ListedBox struct {
	Box       string     `json:"box"`
	Name      string     `json:"name"`
	URL       string     `json:"url"`
	Running   bool       `json:"running"`
	LinkUntil *time.Time `json:"link_until"`
}

// BoxList is the answer to GET /boxes.
type BoxList struct {
	Version     string      `json:"version"`
	Workstation Identity    `json:"workstation"`
	Access      string      `json:"access"`
	Boxes       []ListedBox `json:"boxes"`
}

// Code is a pairing code. It prints as [code], so no format verb can put it in a log.
type Code string

func (Code) String() string   { return "[code]" }
func (Code) GoString() string { return "[code]" }

// Reveal is the code itself, for the one place it goes: t3's stdin.
func (c Code) Reveal() string { return string(c) }

// Pairing is the answer to POST /boxes/{box}/pairing.
type Pairing struct {
	URL       string    `json:"url"`
	Code      Code      `json:"code"`
	ExpiresAt time.Time `json:"expires_at"`
}

// Report is the body of POST /reports.
type Report struct {
	Box       string     `json:"box"`
	Result    string     `json:"result"`
	LinkUntil *time.Time `json:"link_until,omitempty"`
	Message   string     `json:"message,omitempty"`
}

func (c Client) StartSignUp(ctx context.Context, hostname, t3Version string) (SignUp, error) {
	var answer SignUp
	err := c.do(ctx, http.MethodPost, "/api/workstation/sign-ups", map[string]string{"hostname": hostname, "t3_version": t3Version}, &answer, callTimeout)
	return answer, err
}

// PollSignUp asks about a sign-up. A 410 is ErrSignUpExpired.
func (c Client) PollSignUp(ctx context.Context, secret string) (Approval, error) {
	var answer Approval
	err := c.do(ctx, http.MethodPost, "/api/workstation/sign-ups/poll", map[string]string{"secret": secret}, &answer, callTimeout)
	var refused *APIError
	if errors.As(err, &refused) && refused.Status == http.StatusGone {
		return answer, ErrSignUpExpired
	}
	return answer, err
}

// Boxes is the long poll: the Kitchen answers when the list differs from after, or after 50 s.
func (c Client) Boxes(ctx context.Context, after string) (BoxList, error) {
	var answer BoxList
	err := c.do(ctx, http.MethodGet, "/api/workstation/boxes?after="+url.QueryEscape(after), nil, &answer, ListTimeout)
	return answer, err
}

func (c Client) Pairing(ctx context.Context, box string, renew bool) (Pairing, error) {
	var answer Pairing
	err := c.do(ctx, http.MethodPost, "/api/workstation/boxes/"+url.PathEscape(box)+"/pairing", map[string]bool{"renew": renew}, &answer, PairingTimeout)
	return answer, err
}

func (c Client) Report(ctx context.Context, report Report) error {
	report.Message = Scrub(report.Message, "")
	return c.do(ctx, http.MethodPost, "/api/workstation/reports", report, nil, callTimeout)
}

func (c Client) do(ctx context.Context, method, path string, body, into any, timeout time.Duration) error {
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	var reader io.Reader
	if body != nil {
		data, err := json.Marshal(body)
		if err != nil {
			return err
		}
		reader = bytes.NewReader(data)
	}
	request, err := http.NewRequestWithContext(ctx, method, strings.TrimRight(c.Base, "/")+path, reader)
	if err != nil {
		return err
	}
	request.Header.Set("Accept", "application/json")
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	if c.Key != "" {
		request.Header.Set("Authorization", "Bearer "+c.Key)
	}
	httpClient := c.HTTP
	if httpClient == nil {
		httpClient = http.DefaultClient
	}
	response, err := httpClient.Do(request)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	data, err := io.ReadAll(io.LimitReader(response.Body, 1<<20))
	if err != nil {
		return err
	}
	if response.StatusCode == http.StatusUnauthorized {
		return ErrUnauthorized
	}
	if response.StatusCode < 200 || response.StatusCode > 299 {
		var refusal struct {
			Error      string `json:"error"`
			Message    string `json:"message"`
			RetryAfter *int   `json:"retry_after"`
		}
		_ = json.Unmarshal(data, &refusal)
		apiErr := &APIError{Status: response.StatusCode, Code: refusal.Error}
		if apiErr.Code == "" {
			apiErr.Code = refusal.Message
		}
		apiErr.Code = Scrub(apiErr.Code, "")
		if refusal.RetryAfter != nil {
			apiErr.RetryAfter = time.Duration(*refusal.RetryAfter) * time.Second
		} else if seconds, err := strconv.Atoi(response.Header.Get("Retry-After")); err == nil {
			apiErr.RetryAfter = time.Duration(seconds) * time.Second
		}
		return apiErr
	}
	if into == nil || len(bytes.TrimSpace(data)) == 0 {
		return nil
	}
	if err := json.Unmarshal(data, into); err != nil {
		return fmt.Errorf("the Kitchen's answer to %s %s is no JSON this sc reads: %w", method, strings.SplitN(path, "?", 2)[0], err)
	}
	return nil
}

// MaxMessage is the longest message a report carries (ADR-0009, decision 11).
const MaxMessage = 300

// Scrub replaces code with [code] and cuts text to MaxMessage characters.
func Scrub(text, code string) string {
	if code != "" {
		text = strings.ReplaceAll(text, code, "[code]")
	}
	text = strings.TrimSpace(text)
	if runes := []rune(text); len(runes) > MaxMessage {
		text = string(runes[:MaxMessage-1]) + "…"
	}
	return text
}
