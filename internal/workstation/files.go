// Package workstation is the machine side of a Workstation (kitchen/docs/adr/0008): the
// sign-up, the files it keeps, the Kitchen's Workstation API, and the service that brings the
// machine's T3 links in line with the Kitchen's list.
package workstation

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"
)

// Dir is ~/.config/sandcastle/workstation: the key, config.json, state.json and the lock.
type Dir string

func (d Dir) Key() string    { return filepath.Join(string(d), "key") }
func (d Dir) Config() string { return filepath.Join(string(d), "config.json") }
func (d Dir) State() string  { return filepath.Join(string(d), "state.json") }
func (d Dir) Lock() string   { return filepath.Join(string(d), "lock") }

// Config is config.json: the Kitchen the machine signed up with and the Workstation it became.
type Config struct {
	Kitchen     string `json:"kitchen"`
	Workstation string `json:"workstation"`
	Name        string `json:"name"`
}

// Link is what the service keeps of one link it made, by Box id (B-n).
type Link struct {
	EnvironmentID string    `json:"environment_id"`
	URL           string    `json:"url"`
	Access        string    `json:"access"`
	LinkUntil     time.Time `json:"link_until"`
}

// State is state.json: the links this service made. It only ever unlinks these.
type State struct {
	Links map[string]Link `json:"links"`
}

// ErrNotSignedUp is a machine without a key or config.json.
var ErrNotSignedUp = errors.New("this machine is no Workstation yet: run `sc workstation sign-up --kitchen <url>` first")

// HasKey reports whether the key file exists, without reading it.
func (d Dir) HasKey() bool {
	info, err := os.Stat(d.Key())
	return err == nil && info.Size() > 0
}

// ReadKey reads the Workstation key.
func (d Dir) ReadKey() (string, error) {
	data, err := os.ReadFile(d.Key())
	if errors.Is(err, os.ErrNotExist) {
		return "", ErrNotSignedUp
	}
	if err != nil {
		return "", err
	}
	key := strings.TrimSpace(string(data))
	if key == "" {
		return "", ErrNotSignedUp
	}
	return key, nil
}

func (d Dir) ReadConfig() (Config, error) {
	var config Config
	data, err := os.ReadFile(d.Config())
	if errors.Is(err, os.ErrNotExist) {
		return config, ErrNotSignedUp
	}
	if err != nil {
		return config, err
	}
	if err := json.Unmarshal(data, &config); err != nil {
		return config, fmt.Errorf("read %s: %w", d.Config(), err)
	}
	if config.Kitchen == "" {
		return config, fmt.Errorf("%s names no Kitchen", d.Config())
	}
	return config, nil
}

// ReadState reads state.json. A missing file is no links.
func (d Dir) ReadState() (State, error) {
	state := State{Links: map[string]Link{}}
	data, err := os.ReadFile(d.State())
	if errors.Is(err, os.ErrNotExist) {
		return state, nil
	}
	if err != nil {
		return state, err
	}
	if err := json.Unmarshal(data, &state); err != nil {
		return state, fmt.Errorf("read %s: %w", d.State(), err)
	}
	if state.Links == nil {
		state.Links = map[string]Link{}
	}
	return state, nil
}

// SignedUp writes what a sign-up gives: the key, config.json, and state.json when there is none.
// An existing state.json stays: its links are still links this service made on this machine,
// and only this service may unlink them (implementation-notes.md, #612).
func (d Dir) SignedUp(key string, config Config) error {
	if err := os.MkdirAll(string(d), 0o700); err != nil {
		return err
	}
	if err := os.Chmod(string(d), 0o700); err != nil {
		return err
	}
	if err := writeFileAtomic(d.Key(), []byte(key+"\n"), 0o600); err != nil {
		return err
	}
	data, err := json.MarshalIndent(config, "", "  ")
	if err != nil {
		return err
	}
	if err := writeFileAtomic(d.Config(), append(data, '\n'), 0o600); err != nil {
		return err
	}
	if _, err := os.Stat(d.State()); errors.Is(err, os.ErrNotExist) {
		return d.WriteState(State{Links: map[string]Link{}})
	}
	return nil
}

func (d Dir) WriteState(state State) error {
	if state.Links == nil {
		state.Links = map[string]Link{}
	}
	data, err := json.MarshalIndent(state, "", "  ")
	if err != nil {
		return err
	}
	if err := os.MkdirAll(string(d), 0o700); err != nil {
		return err
	}
	return writeFileAtomic(d.State(), append(data, '\n'), 0o600)
}

// writeFileAtomic writes a temp file beside path and renames it over path.
func writeFileAtomic(path string, data []byte, mode os.FileMode) error {
	tmp, err := os.CreateTemp(filepath.Dir(path), "."+filepath.Base(path)+".*")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	if err := tmp.Chmod(mode); err != nil {
		tmp.Close()
		return err
	}
	if _, err := tmp.Write(data); err != nil {
		tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	return os.Rename(tmp.Name(), path)
}
