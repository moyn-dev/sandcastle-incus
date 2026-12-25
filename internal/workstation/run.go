package workstation

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"syscall"
	"time"
)

// Backoff after an error: from FirstBackoff, doubled, up to MaxBackoff (ADR-0008, decision 9).
var (
	FirstBackoff = 5 * time.Second
	MaxBackoff   = 5 * time.Minute
)

// defaultRetry is the wait after a 409 or 429 that names no time.
const defaultRetry = time.Minute

// Service is `sc workstation run`: the long poll and the converge.
type Service struct {
	Dir    Dir
	Client Client
	T3     T3
	Log    io.Writer
	Now    func() time.Time
	// Sleep waits, or returns ctx's error. Tests shorten it.
	Sleep func(ctx context.Context, d time.Duration) error

	// reported is the last failure reported per Box, so the same failure is reported once.
	reported map[string]string
}

// Lock takes the service's flock on Dir.Lock(). While another copy holds it, it says so once
// and waits. The lock goes with the returned file.
func Lock(ctx context.Context, dir Dir, log io.Writer) (*os.File, error) {
	if err := os.MkdirAll(string(dir), 0o700); err != nil {
		return nil, err
	}
	file, err := os.OpenFile(dir.Lock(), os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, err
	}
	for said := false; ; said = true {
		err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
		if err == nil {
			return file, nil
		}
		if !errors.Is(err, syscall.EWOULDBLOCK) {
			file.Close()
			return nil, fmt.Errorf("lock %s: %w", dir.Lock(), err)
		}
		if !said {
			fmt.Fprintf(log, "another sc workstation run holds %s; waiting for it\n", dir.Lock())
		}
		select {
		case <-ctx.Done():
			file.Close()
			return nil, ctx.Err()
		case <-time.After(time.Second):
		}
	}
}

func (s *Service) now() time.Time {
	if s.Now != nil {
		return s.Now()
	}
	return time.Now()
}

func (s *Service) sleep(ctx context.Context, d time.Duration) error {
	if s.Sleep != nil {
		return s.Sleep(ctx, d)
	}
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-time.After(d):
		return nil
	}
}

func (s *Service) logf(format string, args ...any) {
	fmt.Fprintf(s.Log, s.now().UTC().Format(time.RFC3339)+" "+format+"\n", args...)
}

// Run polls the list and converges until ctx ends or the Kitchen refuses the key
// (ErrUnauthorized, which the command turns into exit 3).
func (s *Service) Run(ctx context.Context) error {
	version := ""
	backoff := time.Duration(0)
	var last *BoxList
	var retryAt time.Time
	for {
		pollCtx, cancel := ctx, context.CancelFunc(func() {})
		if last != nil && !retryAt.IsZero() {
			// A deferred renewal or link: stop waiting for a new list at its time.
			pollCtx, cancel = context.WithDeadline(ctx, retryAt)
		}
		list, err := s.Client.Boxes(pollCtx, version)
		cancel()
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if err != nil && last != nil && !retryAt.IsZero() && !s.now().Before(retryAt) {
			list, err = *last, nil
		}
		if err == nil {
			last, version = &list, list.Version
			retryAt, err = s.Converge(ctx, list)
		}
		if errors.Is(err, ErrUnauthorized) {
			// `sc workstation sign-up --replace` writes a new key while the service runs.
			if fresh, changed := s.keyChanged(); changed {
				s.logf("the key changed on disk; using the new one")
				s.Client.Key, version, last, retryAt = fresh, "", nil, time.Time{}
				continue
			}
			return err
		}
		if err != nil {
			backoff = min(max(backoff*2, FirstBackoff), MaxBackoff)
			s.logf("%s; trying again in %s", Scrub(err.Error(), ""), backoff)
			if err := s.sleep(ctx, backoff); err != nil {
				return err
			}
			continue
		}
		backoff = 0
	}
}

func (s *Service) keyChanged() (string, bool) {
	key, err := s.Dir.ReadKey()
	return key, err == nil && key != s.Client.Key
}

// Converge brings the machine's links in line with list once. It answers when a deferred
// step is due (zero for none), and an error only for what stops the whole pass.
func (s *Service) Converge(ctx context.Context, list BoxList) (time.Time, error) {
	state, err := s.Dir.ReadState()
	if err != nil {
		return time.Time{}, err
	}
	links, err := s.T3.Links(ctx)
	if err != nil {
		return time.Time{}, err
	}
	var retryAt time.Time
	for _, action := range Converge(list, state, links, s.now()) {
		wait, err := s.apply(ctx, action, &state)
		if errors.Is(err, ErrUnauthorized) || ctx.Err() != nil {
			return retryAt, errors.Join(err, ctx.Err())
		}
		if err != nil {
			// state.json could not be written: stop the pass, so nothing goes on unrecorded.
			return retryAt, fmt.Errorf("%s: %w", action.Box.Box, err)
		}
		if wait > 0 {
			at := s.now().Add(wait)
			if retryAt.IsZero() || at.Before(retryAt) {
				retryAt = at
			}
		}
	}
	return retryAt, nil
}

func (s *Service) apply(ctx context.Context, action Action, state *State) (time.Duration, error) {
	box := action.Box.Box
	switch action.Kind {
	case ActForeign:
		s.logf("%s: %s; left alone", box, action.Why)
		return 0, s.fail(ctx, box, action.Why)
	case ActUnlink, ActForget:
		if action.Kind == ActUnlink {
			if err := s.T3.Unlink(ctx, action.Link.EnvironmentID); err != nil {
				s.logf("%s: unlink %s failed: %s", box, action.Link.EnvironmentID, Scrub(err.Error(), ""))
				return 0, s.fail(ctx, box, "unlink: "+err.Error())
			}
		}
		delete(state.Links, box)
		if err := s.Dir.WriteState(*state); err != nil {
			return 0, err
		}
		s.logf("%s: unlinked environment %s", box, action.Link.EnvironmentID)
		// The Box left the list, so the Kitchen answers 404 here; the report is for display only.
		return 0, s.report(ctx, Report{Box: box, Result: "unlinked"})
	case ActLink, ActRenew:
		return s.link(ctx, action, state)
	}
	return 0, nil
}

func (s *Service) link(ctx context.Context, action Action, state *State) (time.Duration, error) {
	box := action.Box.Box
	renew := action.Kind == ActRenew
	pairing, err := s.Client.Pairing(ctx, box, renew)
	var refused *APIError
	if errors.As(err, &refused) {
		wait := refused.RetryAfter
		if wait <= 0 {
			wait = defaultRetry
		}
		switch {
		case refused.Status == http.StatusConflict && (refused.Code == "busy" || refused.Code == "window_open"),
			refused.Status == http.StatusTooManyRequests:
			s.logf("%s: the Kitchen says %s; asking again in %s", box, firstNonEmpty(refused.Code, "too many requests"), wait)
			return wait, nil
		case refused.Status == http.StatusConflict && refused.Code == "not_running",
			refused.Status == http.StatusNotFound:
			s.logf("%s: the Kitchen says %s; waiting for the next list", box, firstNonEmpty(refused.Code, "not on the list"))
			return 0, nil
		}
	}
	if err != nil {
		if errors.Is(err, ErrUnauthorized) {
			return 0, err
		}
		s.logf("%s: no pairing code: %s", box, Scrub(err.Error(), ""))
		return 0, s.fail(ctx, box, "pairing: "+err.Error())
	}
	target := firstNonEmpty(pairing.URL, action.Box.URL)
	if err := s.T3.Link(ctx, target, pairing.Code, action.Access); err != nil {
		message := Scrub(err.Error(), pairing.Code.Reveal())
		s.logf("%s: link failed: %s", box, message)
		return 0, s.fail(ctx, box, message)
	}
	links, err := s.T3.Links(ctx)
	if err != nil {
		return 0, s.fail(ctx, box, Scrub("linked, but "+err.Error(), pairing.Code.Reveal()))
	}
	var made *T3Link
	for i := range links {
		if links[i].leadsTo(target) {
			made = &links[i]
			break
		}
	}
	if made == nil {
		return 0, s.fail(ctx, box, "T3 lists no link to "+target+" after linking it")
	}
	until := s.now().Add(LinkLifetime)
	if made.ExpiresAt != nil {
		until = *made.ExpiresAt
	}
	if old := action.Link.EnvironmentID; renew && old != "" && old != made.EnvironmentID {
		// A renewal that made another environment: the old one is ours, and goes.
		if err := s.T3.Unlink(ctx, old); err != nil {
			s.logf("%s: unlink of the replaced environment %s failed: %s", box, old, Scrub(err.Error(), ""))
		}
	}
	state.Links[box] = Link{EnvironmentID: made.EnvironmentID, URL: target, Access: action.Access, LinkUntil: until.UTC()}
	if err := s.Dir.WriteState(*state); err != nil {
		return 0, err
	}
	verb := "linked"
	if renew {
		verb = "renewed (" + action.Why + ")"
	}
	s.logf("%s: %s as environment %s at %s, until %s", box, verb, made.EnvironmentID, action.Access, until.UTC().Format(time.RFC3339))
	delete(s.reported, box)
	return 0, s.report(ctx, Report{Box: box, Result: "linked", LinkUntil: &until})
}

// fail reports a failure for box, once per message.
func (s *Service) fail(ctx context.Context, box, message string) error {
	message = Scrub(message, "")
	if s.reported == nil {
		s.reported = map[string]string{}
	}
	if s.reported[box] == message {
		return nil
	}
	s.reported[box] = message
	return s.report(ctx, Report{Box: box, Result: "failed", Message: message})
}

// report sends a report. Only a 401 matters to the caller; the rest is logged.
func (s *Service) report(ctx context.Context, report Report) error {
	err := s.Client.Report(ctx, report)
	if err == nil || errors.Is(err, ErrUnauthorized) {
		return err
	}
	var refused *APIError
	if errors.As(err, &refused) && refused.Status == http.StatusNotFound {
		return nil
	}
	s.logf("%s: report %s not taken: %s", report.Box, report.Result, Scrub(err.Error(), ""))
	return nil
}

func firstNonEmpty(values ...string) string {
	for _, value := range values {
		if value != "" {
			return value
		}
	}
	return ""
}
