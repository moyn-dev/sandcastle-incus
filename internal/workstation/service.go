package workstation

import (
	"bytes"
	"errors"
	"fmt"
	"html"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
)

// UnitName is the systemd user unit; LaunchdLabel the launchd agent's label.
const (
	UnitName     = "sc-workstation.service"
	LaunchdLabel = "dev.moyn.sc-workstation"
)

// ExitStopped is the exit status of a run that must not be restarted: the Kitchen refused the
// key, or the machine is no Workstation. The unit's RestartPreventExitStatus names it.
const ExitStopped = 3

// StopExitEnv overrides ExitStopped. launchd cannot exempt one status from KeepAlive, so the
// agent sets it to 0, which KeepAlive's SuccessfulExit=false does not restart.
const StopExitEnv = "SC_WORKSTATION_STOP_EXIT"

// Installer writes and loads the service for the running sc.
type Installer struct {
	// Home is the user's home directory.
	Home string
	// GOOS picks systemd (linux) or launchd (darwin).
	GOOS string
	// SC is the absolute path of the sc that runs `workstation run`.
	SC string
	// Path is the PATH the service runs with, so it finds t3.
	Path string
	// UID is the user's id, for launchctl's gui/<uid> domain.
	UID int
	Out io.Writer
}

func (i Installer) unitPath() string {
	return filepath.Join(i.Home, ".config", "systemd", "user", UnitName)
}

func (i Installer) plistPath() string {
	return filepath.Join(i.Home, "Library", "LaunchAgents", LaunchdLabel+".plist")
}

// Unit is the systemd user unit.
func (i Installer) Unit() string {
	return fmt.Sprintf(`# Written by sc workstation service install.
[Unit]
Description=Sandcastle Workstation: links this machine's T3 to its Kitchen Boxes
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=%s workstation run
Environment=PATH=%s
Restart=on-failure
RestartSec=10
RestartPreventExitStatus=%d

[Install]
WantedBy=default.target
`, systemdQuote(i.SC), systemdQuote(i.Path), ExitStopped)
}

// Plist is the launchd agent.
func (i Installer) Plist() string {
	x := html.EscapeString
	log := filepath.Join(i.Home, "Library", "Logs", "sc-workstation.log")
	return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by sc workstation service install. -->
<plist version="1.0">
<dict>
  <key>Label</key><string>` + LaunchdLabel + `</string>
  <key>ProgramArguments</key>
  <array><string>` + x(i.SC) + `</string><string>workstation</string><string>run</string></array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>` + x(i.Path) + `</string>
    <key>` + StopExitEnv + `</key><string>0</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardOutPath</key><string>` + x(log) + `</string>
  <key>StandardErrorPath</key><string>` + x(log) + `</string>
</dict>
</plist>
`
}

// systemdQuote quotes a word for ExecStart and Environment when it needs it.
func systemdQuote(word string) string {
	word = strings.ReplaceAll(word, "%", "%%")
	if !strings.ContainsAny(word, " \t\"'\\") {
		return word
	}
	return strconv.Quote(word)
}

// Install writes the service and starts it; it restarts it only when the file changed.
func (i Installer) Install() error {
	switch i.GOOS {
	case "linux":
		changed, err := writeIfChanged(i.unitPath(), i.Unit())
		if err != nil {
			return err
		}
		if err := i.run("systemctl", "--user", "daemon-reload"); err != nil {
			return err
		}
		if err := i.run("systemctl", "--user", "enable", UnitName); err != nil {
			return err
		}
		verb := "start"
		if changed {
			verb = "restart"
		}
		if err := i.run("systemctl", "--user", verb, UnitName); err != nil {
			return err
		}
		fmt.Fprintf(i.Out, "%s: %s (%s)\n", UnitName, map[bool]string{true: "installed and started", false: "already installed, running"}[changed], i.unitPath())
		fmt.Fprintln(i.Out, "Its log: journalctl --user -u "+UnitName)
		return nil
	case "darwin":
		changed, err := writeIfChanged(i.plistPath(), i.Plist())
		if err != nil {
			return err
		}
		domain := "gui/" + strconv.Itoa(i.UID)
		loaded := i.run("launchctl", "print", domain+"/"+LaunchdLabel) == nil
		if changed && loaded {
			_ = i.run("launchctl", "bootout", domain+"/"+LaunchdLabel)
			loaded = false
		}
		if !loaded {
			if err := i.run("launchctl", "bootstrap", domain, i.plistPath()); err != nil {
				return err
			}
		}
		fmt.Fprintf(i.Out, "%s: %s (%s)\n", LaunchdLabel, map[bool]string{true: "installed and started", false: "already installed, running"}[changed || !loaded], i.plistPath())
		return nil
	}
	return fmt.Errorf("sc workstation service supports Linux (systemd) and macOS (launchd), not %s", i.GOOS)
}

// Uninstall stops the service and removes its file. Nothing installed is no error.
func (i Installer) Uninstall() error {
	switch i.GOOS {
	case "linux":
		if _, err := os.Stat(i.unitPath()); errors.Is(err, os.ErrNotExist) {
			fmt.Fprintf(i.Out, "%s: not installed\n", UnitName)
			return nil
		}
		_ = i.run("systemctl", "--user", "disable", "--now", UnitName)
		if err := os.Remove(i.unitPath()); err != nil {
			return err
		}
		if err := i.run("systemctl", "--user", "daemon-reload"); err != nil {
			return err
		}
		fmt.Fprintf(i.Out, "%s: stopped and removed\n", UnitName)
		return nil
	case "darwin":
		if _, err := os.Stat(i.plistPath()); errors.Is(err, os.ErrNotExist) {
			fmt.Fprintf(i.Out, "%s: not installed\n", LaunchdLabel)
			return nil
		}
		_ = i.run("launchctl", "bootout", "gui/"+strconv.Itoa(i.UID)+"/"+LaunchdLabel)
		if err := os.Remove(i.plistPath()); err != nil {
			return err
		}
		fmt.Fprintf(i.Out, "%s: stopped and removed\n", LaunchdLabel)
		return nil
	}
	return fmt.Errorf("sc workstation service supports Linux (systemd) and macOS (launchd), not %s", i.GOOS)
}

func (i Installer) run(name string, args ...string) error {
	command := exec.Command(name, args...)
	var out bytes.Buffer
	command.Stdout, command.Stderr = &out, &out
	if err := command.Run(); err != nil {
		return fmt.Errorf("%s %s: %v: %s", name, strings.Join(args, " "), err, strings.TrimSpace(out.String()))
	}
	return nil
}

func writeIfChanged(path, content string) (bool, error) {
	if old, err := os.ReadFile(path); err == nil && string(old) == content {
		return false, nil
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return false, err
	}
	return true, writeFileAtomic(path, []byte(content), 0o644)
}
