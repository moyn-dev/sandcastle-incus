package workstation

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

// T3 is the machine's T3 as the service uses it.
type T3 interface {
	Links(ctx context.Context) ([]T3Link, error)
	// Link links url with code at access. The code goes on stdin only.
	Link(ctx context.Context, url string, code Code, access string) error
	Unlink(ctx context.Context, environmentID string) error
}

// T3CLI runs the `t3` on PATH (or Bin).
type T3CLI struct {
	Bin string
}

const t3Timeout = 2 * time.Minute

func (t T3CLI) bin() string {
	if t.Bin != "" {
		return t.Bin
	}
	return "t3"
}

func (t T3CLI) run(ctx context.Context, stdin string, args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, t3Timeout)
	defer cancel()
	command := exec.CommandContext(ctx, t.bin(), args...)
	command.Stdin = strings.NewReader(stdin)
	var stdout, stderr bytes.Buffer
	command.Stdout, command.Stderr = &stdout, &stderr
	if err := command.Run(); err != nil {
		said := strings.TrimSpace(stderr.String())
		if said == "" {
			said = strings.TrimSpace(stdout.String())
		}
		return stdout.String(), fmt.Errorf("t3 %s: %v: %s", strings.Join(args[:min(2, len(args))], " "), err, lastLines(said, 5))
	}
	return stdout.String(), nil
}

func (t T3CLI) Links(ctx context.Context) ([]T3Link, error) {
	out, err := t.run(ctx, "", "environment", "list", "--json")
	if err != nil {
		return nil, err
	}
	return ParseT3Links(out)
}

func (t T3CLI) Link(ctx context.Context, url string, code Code, access string) error {
	_, err := t.run(ctx, url+" "+code.Reveal()+"\n", "environment", "link", "--from", "-", "--access", access)
	if err != nil {
		return errors.New(Scrub(err.Error(), code.Reveal()))
	}
	return nil
}

func (t T3CLI) Unlink(ctx context.Context, environmentID string) error {
	_, err := t.run(ctx, "", "environment", "unlink", environmentID)
	return err
}

// Version is what `t3 --version` prints, or "" when T3 does not answer.
func (t T3CLI) Version(ctx context.Context) string {
	out, err := t.run(ctx, "", "--version")
	if err != nil {
		return ""
	}
	return strings.TrimSpace(lastLines(out, 1))
}

// ParseT3Links reads the JSON list `t3 environment list --json` prints, past anything before it.
func ParseT3Links(out string) ([]T3Link, error) {
	start := strings.Index(out, "[")
	if start < 0 {
		return nil, errors.New("t3 environment list printed no JSON list")
	}
	var links []T3Link
	if err := json.Unmarshal([]byte(strings.TrimSpace(out[start:])), &links); err != nil {
		return nil, fmt.Errorf("t3 environment list printed no JSON list this sc reads: %w", err)
	}
	return links, nil
}

func lastLines(text string, n int) string {
	lines := strings.Split(strings.TrimSpace(text), "\n")
	if len(lines) > n {
		lines = lines[len(lines)-n:]
	}
	return strings.Join(lines, " / ")
}

// T3Settings is the machine's T3 settings file: $T3CODE_HOME/userdata/settings.json, else
// ~/.t3/userdata/settings.json.
func T3Settings() string {
	home := os.Getenv("T3CODE_HOME")
	if home == "" {
		user, _ := os.UserHomeDir()
		home = filepath.Join(user, ".t3")
	}
	return filepath.Join(home, "userdata", "settings.json")
}

// AllowLinkedEnvironments turns linkedEnvironmentsEnabled on in T3's settings and keeps every
// other key. It answers whether it changed the file. A file that is no JSON object is left alone.
func AllowLinkedEnvironments(path string) (bool, error) {
	settings := map[string]any{}
	mode := os.FileMode(0o600)
	data, err := os.ReadFile(path)
	switch {
	case errors.Is(err, os.ErrNotExist):
	case err != nil:
		return false, err
	default:
		if info, err := os.Stat(path); err == nil {
			mode = info.Mode().Perm()
		}
		if len(bytes.TrimSpace(data)) > 0 {
			if err := json.Unmarshal(data, &settings); err != nil || settings == nil {
				return false, fmt.Errorf("%s is not a JSON object, so it is left alone and T3 takes no link until it is fixed", path)
			}
		}
	}
	if settings["linkedEnvironmentsEnabled"] == true {
		return false, nil
	}
	settings["linkedEnvironmentsEnabled"] = true
	out, err := json.MarshalIndent(settings, "", "  ")
	if err != nil {
		return false, err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return false, err
	}
	return true, writeFileAtomic(path, append(out, '\n'), mode)
}
