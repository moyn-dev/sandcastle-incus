package authapp

import (
	"sync"
	"time"
)

// loginKeyRuns holds the key distribution that device logins start after the
// poll response is written. byCode answers "did this device code start a run,
// and how did it end"; byUser keeps one run in flight per user.
type loginKeyRuns struct {
	mu     sync.Mutex
	byCode map[string]*loginKeyRun
	byUser map[string]*userKeyRuns
}

// userKeyRuns is one user's queue: the run in flight and at most one run
// waiting behind it. A user has one User SSH Public Key, so a newer login
// replaces the waiting run's key instead of queueing a third run.
type userKeyRuns struct {
	running *loginKeyRun
	next    *loginKeyRun
}

// loginKeyRun is one distribution of one key. Several device codes can point
// at the same run. warning and finishedAt are valid once done is closed.
type loginKeyRun struct {
	publicKey  string
	distribute func() string
	done       chan struct{}
	warning    string
	finishedAt time.Time
}

// loginKeyRunTimeout bounds one run. The walk measured in #232 took more than
// 100 s for a few dozen Machines; the provisioning beside it gets 8 minutes
// and a run that waits behind this one should not wait longer than that.
const loginKeyRunTimeout = 8 * time.Minute

// loginKeyResultTTL is how long a finished run stays readable by its device
// code. A device login lives for deviceLoginTTL, so its polls end within it.
const loginKeyResultTTL = deviceLoginTTL

func newLoginKeyRuns() *loginKeyRuns {
	return &loginKeyRuns{byCode: map[string]*loginKeyRun{}, byUser: map[string]*userKeyRuns{}}
}

// warning returns what a finished run of this device code could not do. It is
// empty while the run is waiting or in flight, and after a clean run.
func (r *loginKeyRuns) warning(deviceCode string) string {
	r.mu.Lock()
	defer r.mu.Unlock()
	if run := r.byCode[deviceCode]; run != nil {
		return run.warning
	}
	return ""
}

// start distributes publicKey for a device code that has no run yet.
// distribute returns the warning for a later poll, "" when all went well.
func (r *loginKeyRuns) start(deviceCode string, userKey string, publicKey string, distribute func() string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.forgetFinishedBefore(timeNow().Add(-loginKeyResultTTL))
	if _, started := r.byCode[deviceCode]; started {
		return
	}
	queue := r.byUser[userKey]
	switch {
	case queue == nil:
		run := &loginKeyRun{publicKey: publicKey, distribute: distribute, done: make(chan struct{})}
		r.byUser[userKey] = &userKeyRuns{running: run}
		r.byCode[deviceCode] = run
		go r.drain(userKey, run)
	case queue.next != nil:
		queue.next.publicKey, queue.next.distribute = publicKey, distribute
		r.byCode[deviceCode] = queue.next
	case queue.running.publicKey == publicKey:
		r.byCode[deviceCode] = queue.running
	default:
		queue.next = &loginKeyRun{publicKey: publicKey, distribute: distribute, done: make(chan struct{})}
		r.byCode[deviceCode] = queue.next
	}
}

func (r *loginKeyRuns) drain(userKey string, run *loginKeyRun) {
	for run != nil {
		r.mu.Lock()
		distribute := run.distribute
		r.mu.Unlock()

		warning := distribute()

		r.mu.Lock()
		run.warning, run.finishedAt = warning, timeNow()
		close(run.done)
		queue := r.byUser[userKey]
		queue.running, queue.next = queue.next, nil
		run = queue.running
		if run == nil {
			delete(r.byUser, userKey)
		}
		r.mu.Unlock()
	}
}

// forgetFinishedBefore runs under r.mu. A device code forgotten here starts a
// new run when it is polled again, which is safe: the distribution is
// idempotent.
func (r *loginKeyRuns) forgetFinishedBefore(cutoff time.Time) {
	for deviceCode, run := range r.byCode {
		if !run.finishedAt.IsZero() && run.finishedAt.Before(cutoff) {
			delete(r.byCode, deviceCode)
		}
	}
}
