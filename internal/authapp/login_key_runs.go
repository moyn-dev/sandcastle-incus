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

func newLoginKeyRuns() *loginKeyRuns {
	return &loginKeyRuns{byCode: map[string]*loginKeyRun{}, byUser: map[string]*userKeyRuns{}}
}
