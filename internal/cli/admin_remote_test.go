package cli

import (
	"bytes"
	"strings"
	"testing"
)

func envOf(values map[string]string) func(string) string {
	return func(key string) string { return values[key] }
}

func knownRemotes(names ...string) func(string) bool {
	return func(name string) bool {
		for _, known := range names {
			if known == name {
				return true
			}
		}
		return false
	}
}

// #317: SANDCASTLE_ADMIN_REMOTE, then SANDCASTLE_REMOTE, then admin_remote
// from config.yml; nothing named leaves detection to run as before.
func TestAdminRemoteOrder(t *testing.T) {
	known := knownRemotes("a", "b", "c")
	for _, tt := range []struct {
		name string
		env  map[string]string
		file string
		want string
	}{
		{name: "admin env wins", env: map[string]string{"SANDCASTLE_ADMIN_REMOTE": "c", "SANDCASTLE_REMOTE": "b"}, file: "a", want: "c"},
		{name: "SANDCASTLE_REMOTE beats the file", env: map[string]string{"SANDCASTLE_REMOTE": "b"}, file: "a", want: "b"},
		{name: "the file alone", file: "a", want: "a"},
		{name: "nothing named", want: ""},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var stderr bytes.Buffer
			got, err := resolveExplicitAdminRemote(envOf(tt.env), tt.file, known, &stderr)
			if err != nil || got != tt.want {
				t.Fatalf("remote = %q, err = %v; want %q", got, err, tt.want)
			}
		})
	}
}

// The override of a different admin_remote is said once, on stderr; the
// same name in both, or no override, says nothing.
func TestAdminRemoteOverrideNoticeGoesToStderr(t *testing.T) {
	var stderr bytes.Buffer
	if _, err := resolveExplicitAdminRemote(envOf(map[string]string{"SANDCASTLE_REMOTE": "b"}), "a", knownRemotes("a", "b"), &stderr); err != nil {
		t.Fatal(err)
	}
	if got := stderr.String(); strings.Count(got, "\n") != 1 || !strings.Contains(got, `"b"`) || !strings.Contains(got, `"a"`) {
		t.Fatalf("stderr = %q", got)
	}
	for _, file := range []string{"b", ""} {
		stderr.Reset()
		if _, err := resolveExplicitAdminRemote(envOf(map[string]string{"SANDCASTLE_REMOTE": "b"}), file, knownRemotes("b"), &stderr); err != nil || stderr.Len() != 0 {
			t.Fatalf("file %q: stderr = %q, err = %v", file, stderr.String(), err)
		}
	}
}

// A named remote this client does not know is an error, never a fallback.
func TestUnknownAdminRemoteIsAnError(t *testing.T) {
	var stderr bytes.Buffer
	_, err := resolveExplicitAdminRemote(envOf(map[string]string{"SANDCASTLE_REMOTE": "ghost"}), "a", knownRemotes("a"), &stderr)
	if err == nil || !strings.Contains(err.Error(), `"ghost"`) || !strings.Contains(err.Error(), "SANDCASTLE_REMOTE") {
		t.Fatalf("err = %v", err)
	}
	// The unix socket is always there, e.g. inside an appliance.
	if got, err := resolveExplicitAdminRemote(envOf(map[string]string{"SANDCASTLE_REMOTE": "local"}), "", knownRemotes(), &stderr); err != nil || got != "local" {
		t.Fatalf("local: %q, %v", got, err)
	}
}
