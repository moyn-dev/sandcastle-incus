package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"syscall"
	"time"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

// loginEnrollLock serializes the part of `sc login` that touches the shared client identity, across every sc
// process on this computer: the poll that sends the client certificate, and the enrollment that may create it.
//
// Two installs on one Incus daemon (gutemine and miraculix on de01) share one trust entry for the client
// certificate. The second install adds its projects to that entry only when its approving poll carries the
// certificate. Two logins started together both polled before either had enrolled, so neither sent a certificate.
// The first enrollment then created the certificate with its own projects, and the second found the client
// "already trusted" and added a remote whose projects the certificate could not reach ("User does not have
// permission for project ..."). Holding this lock from each poll through the enrollment makes the second login's
// approving poll wait for the first enrollment and send the certificate it created. The fix is in the client, so
// it works with every Auth App that already takes the certificate in the poll.
type loginEnrollLock struct {
	path   string
	stderr io.Writer
	file   *os.File
	warned bool
}

func newLoginEnrollLock(stderr io.Writer) *loginEnrollLock {
	return &loginEnrollLock{path: filepath.Join(scconfig.DefaultConfigDir(), "login.lock"), stderr: stderr}
}

// Lock takes the lock, or does nothing when this login already holds it. While another sc login holds it, Lock
// says so once and waits, until the context ends.
func (l *loginEnrollLock) Lock(ctx context.Context) error {
	if l.file != nil {
		return nil
	}
	if err := os.MkdirAll(filepath.Dir(l.path), 0o700); err != nil {
		return fmt.Errorf("create login lock dir: %w", err)
	}
	file, err := os.OpenFile(l.path, os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return fmt.Errorf("open login lock: %w", err)
	}
	for {
		err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
		if err == nil {
			l.file = file
			return nil
		}
		if !errors.Is(err, syscall.EWOULDBLOCK) {
			file.Close()
			return fmt.Errorf("lock %s: %w", l.path, err)
		}
		if !l.warned {
			fmt.Fprintln(l.stderr, "login: another sc login on this computer is enrolling; waiting for it to finish")
			l.warned = true
		}
		select {
		case <-ctx.Done():
			file.Close()
			return ctx.Err()
		case <-time.After(200 * time.Millisecond):
		}
	}
}

// Unlock releases the lock when this login holds it.
func (l *loginEnrollLock) Unlock() {
	if l.file == nil {
		return
	}
	_ = syscall.Flock(int(l.file.Fd()), syscall.LOCK_UN)
	l.file.Close()
	l.file = nil
}
