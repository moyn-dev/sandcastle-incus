package cli

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"time"
)

const fallbackTerm = "xterm-256color"

// commonTerms are in the base terminfo set of every distribution, so a session
// with one of them needs no check and costs no extra login.
var commonTerms = map[string]bool{
	"": true, "dumb": true, "linux": true, "vt100": true, "vt220": true,
	"xterm": true, "xterm-color": true, fallbackTerm: true,
	"screen": true, "screen-256color": true, "tmux": true, "tmux-256color": true,
}

const (
	terminfoInstalled = 10
	terminfoMissing   = 11
)

// ensureTerminfoScript takes the terminal's name as $1 and its entry on stdin.
// A machine without infocmp cannot be asked, and keeps the TERM it was given.
var ensureTerminfoScript = fmt.Sprintf(`command -v infocmp >/dev/null 2>&1 || exit 0
infocmp "$1" >/dev/null 2>&1 && exit 0
tic -x -o "$HOME/.terminfo" - >/dev/null 2>&1
infocmp "$1" >/dev/null 2>&1 && exit %d
exit %d`, terminfoInstalled, terminfoMissing)

// sessionTerm returns the TERM for an interactive SSH session. Terminals such
// as Ghostty and kitty name themselves by a TERM most machines have no terminfo
// entry for, and then top, less and vim fail. The entry is copied to the
// machine; when that fails, the session falls back to fallbackTerm.
//
// A check that cannot log in changes nothing: the session itself reports why.
func sessionTerm(ctx context.Context, config commandConfig, sshArgs []string) string {
	name := os.Getenv("TERM")
	if commonTerms[name] {
		return name
	}
	entry, err := exec.CommandContext(ctx, "infocmp", "-x", name).Output()
	if err != nil {
		entry = nil
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	args := append([]string{"-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"}, sshArgs...)
	args = append(args, remoteCommandLine([]string{"sh", "-c", ensureTerminfoScript, "sh", name}))
	logSSHCommand(config, args)
	check := exec.CommandContext(ctx, "ssh", args...)
	check.Stdin = bytes.NewReader(entry)
	check.WaitDelay = time.Second
	var failed *exec.ExitError
	if !errors.As(check.Run(), &failed) {
		return name
	}
	switch failed.ExitCode() {
	case terminfoInstalled:
		fmt.Fprintf(config.stderr, "Installed the terminfo entry %s in ~/.terminfo on the machine.\n", name)
	case terminfoMissing:
		fmt.Fprintf(config.stderr, "The machine does not know the terminal %s; this session uses TERM=%s.\n", name, fallbackTerm)
		return fallbackTerm
	}
	return name
}
