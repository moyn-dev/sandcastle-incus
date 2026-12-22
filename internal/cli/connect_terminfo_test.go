package cli

import (
	"context"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// terminfoSession runs an SSH session against stub tools. The stub ssh runs a
// command it is given in a Machine home of its own, and logs the TERM of a
// session without one.
type terminfoSession struct {
	term          string
	notATerminal  bool
	command       []string
	machineKnows  bool
	machineTic    string
	laptopInfocmp string
	sshCheckExit  string
}

func (s terminfoSession) run(t *testing.T) (sessionTerm, sshCalls, stderr string) {
	t.Helper()
	config, errOut, home := sshConfigTestHome(t, "off")
	config.stdin = strings.NewReader("")
	config.stdinIsTerminal = func(io.Reader) bool { return !s.notATerminal }

	laptop, machine, machineHome := t.TempDir(), t.TempDir(), t.TempDir()
	write := func(dir, name, script string) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/bin/sh\n"+script+"\n"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if s.laptopInfocmp == "" {
		s.laptopInfocmp = `echo "entry for $2"`
	}
	if s.machineTic == "" {
		s.machineTic = `cat > "$HOME/entry"; [ -s "$HOME/entry" ]`
	}
	write(laptop, "infocmp", s.laptopInfocmp)
	write(laptop, "ssh", `echo call >> "$LOG/calls"
for last; do :; done
case "$*" in
*BatchMode=yes*)
	[ -z "$CHECK_EXIT" ] || exit "$CHECK_EXIT"
	HOME="$MACHINE_HOME" PATH="$MACHINE_BIN:/usr/bin:/bin" exec sh -c "$last" ;;
*) printf %s "$TERM" > "$LOG/term" ;;
esac`)
	write(machine, "infocmp", `grep -q "entry for $1" "$HOME/entry" 2>/dev/null`)
	write(machine, "tic", s.machineTic)
	if s.machineKnows {
		if err := os.WriteFile(filepath.Join(machineHome, "entry"), []byte("entry for "+s.term), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for name, value := range map[string]string{
		"PATH": laptop + ":/usr/bin:/bin", "TERM": s.term, "LOG": home, "VERBOSE": "",
		"MACHINE_HOME": machineHome, "MACHINE_BIN": machine, "CHECK_EXIT": s.sshCheckExit,
	} {
		t.Setenv(name, value)
	}
	dialed := connectedWeb()
	dialed.sshArgs = []string{"thies@10.131.0.5"}
	if err := runSSHSession(context.Background(), config, dialed, s.command); err != nil {
		t.Fatal(err)
	}
	read := func(name string) string {
		data, err := os.ReadFile(filepath.Join(home, name))
		if err != nil {
			t.Fatal(err)
		}
		return string(data)
	}
	_, said, _ := strings.Cut(errOut.String(), "\n")
	return read("term"), read("calls"), said
}

func TestConnectGivesTheMachineAnUnknownTerminal(t *testing.T) {
	const once, twice = "call\n", "call\ncall\n"
	const fellBack = "The machine does not know the terminal xterm-ghostty; this session uses TERM=xterm-256color.\n"
	for name, test := range map[string]struct {
		session           terminfoSession
		term, calls, said string
	}{
		"installs the entry": {
			terminfoSession{term: "xterm-ghostty"},
			"xterm-ghostty", twice, "Installed the terminfo entry xterm-ghostty in ~/.terminfo on the machine.\n",
		},
		"entry already there": {
			terminfoSession{term: "xterm-ghostty", machineKnows: true},
			"xterm-ghostty", twice, "",
		},
		"machine cannot install": {
			terminfoSession{term: "xterm-ghostty", machineTic: "exit 1"},
			"xterm-256color", twice, fellBack,
		},
		"laptop has no entry": {
			terminfoSession{term: "xterm-ghostty", laptopInfocmp: "exit 1"},
			"xterm-256color", twice, fellBack,
		},
		"check cannot log in": {
			terminfoSession{term: "xterm-ghostty", sshCheckExit: "255"},
			"xterm-ghostty", twice, "",
		},
		"common terminal":  {terminfoSession{term: "xterm-256color"}, "xterm-256color", once, ""},
		"no TERM":          {terminfoSession{}, "", once, ""},
		"remote command":   {terminfoSession{term: "xterm-ghostty", command: []string{"true"}}, "xterm-ghostty", once, ""},
		"stdin is a pipe":  {terminfoSession{term: "xterm-ghostty", notATerminal: true}, "xterm-ghostty", once, ""},
		"quoted TERM name": {terminfoSession{term: "x'; exit 9; '", machineKnows: true}, "x'; exit 9; '", twice, ""},
	} {
		t.Run(name, func(t *testing.T) {
			term, calls, said := test.session.run(t)
			if term != test.term || calls != test.calls || said != test.said {
				t.Fatalf("TERM %q, ssh calls %q, stderr %q; want %q, %q, %q", term, calls, said, test.term, test.calls, test.said)
			}
		})
	}
}
