package workstation

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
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

// settingsLock is the lock file beside T3's settings that the Kitchen's own write on a Box
// (`sc::allow_linked_environments`) takes too.
const settingsLock = ".kitchen-linked-environments.lock"

// settingsKey is one top-level key of T3's settings with its value as written.
type settingsKey struct {
	name  string
	value json.RawMessage
}

// AllowLinkedEnvironments turns linkedEnvironmentsEnabled on in T3's settings and keeps every
// other key, in its order and with its value as written, so a large integer stays one. It holds
// a lock file beside the settings while it reads, merges and renames, so two writers do not lose
// each other's change. It answers whether it changed the file. A file that is no JSON object is
// left alone.
func AllowLinkedEnvironments(path string) (bool, error) {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return false, err
	}
	lock, err := os.OpenFile(filepath.Join(filepath.Dir(path), settingsLock), os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return false, err
	}
	defer lock.Close()
	if err := syscall.Flock(int(lock.Fd()), syscall.LOCK_EX); err != nil {
		return false, fmt.Errorf("lock %s: %w", lock.Name(), err)
	}
	defer syscall.Flock(int(lock.Fd()), syscall.LOCK_UN)

	var keys []settingsKey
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
			if keys, err = readSettingsKeys(data); err != nil {
				return false, fmt.Errorf("%s is not a JSON object, so it is left alone and T3 takes no link until it is fixed", path)
			}
		}
	}
	found := false
	for i, key := range keys {
		if key.name != "linkedEnvironmentsEnabled" {
			continue
		}
		if string(key.value) == "true" {
			return false, nil
		}
		keys[i].value = json.RawMessage("true")
		found = true
	}
	if !found {
		keys = append(keys, settingsKey{name: "linkedEnvironmentsEnabled", value: json.RawMessage("true")})
	}
	var compact bytes.Buffer
	compact.WriteByte('{')
	for i, key := range keys {
		if i > 0 {
			compact.WriteByte(',')
		}
		name, err := json.Marshal(key.name)
		if err != nil {
			return false, err
		}
		compact.Write(name)
		compact.WriteByte(':')
		compact.Write(key.value)
	}
	compact.WriteByte('}')
	var out bytes.Buffer
	if err := json.Indent(&out, compact.Bytes(), "", "  "); err != nil {
		return false, err
	}
	out.WriteByte('\n')
	return true, writeFileAtomic(path, out.Bytes(), mode)
}

// readSettingsKeys reads a JSON object's top-level keys in order, each value compacted as written.
func readSettingsKeys(data []byte) ([]settingsKey, error) {
	decoder := json.NewDecoder(bytes.NewReader(data))
	if token, err := decoder.Token(); err != nil || token != json.Delim('{') {
		return nil, errors.New("not a JSON object")
	}
	var keys []settingsKey
	for decoder.More() {
		token, err := decoder.Token()
		if err != nil {
			return nil, err
		}
		name, ok := token.(string)
		if !ok {
			return nil, errors.New("not a JSON object")
		}
		var value json.RawMessage
		if err := decoder.Decode(&value); err != nil {
			return nil, err
		}
		var compact bytes.Buffer
		if err := json.Compact(&compact, value); err != nil {
			return nil, err
		}
		keys = append(keys, settingsKey{name: name, value: compact.Bytes()})
	}
	if token, err := decoder.Token(); err != nil || token != json.Delim('}') {
		return nil, errors.New("not a JSON object")
	}
	if _, err := decoder.Token(); err != io.EOF {
		return nil, errors.New("more than one JSON value")
	}
	return keys, nil
}
