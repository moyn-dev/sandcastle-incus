package cli

import (
	"bytes"
	"strings"
	"testing"
)

func envOf(values map[string]string) func(string) string {
	return func(key string) string { return values[key] }
}

// #317: SANDCASTLE_ADMIN_REMOTE, then SANDCASTLE_REMOTE, then admin_remote
// from config.yml; nothing named leaves detection to run as before.
func TestAdminRemoteOrder(t *testing.T) {
	for _, tt := range []struct {
		name     string
		adminEnv map[string]string // process environment and ./.env
		env      map[string]string // process environment
		file     string
		want     string
	}{
		{name: "admin env wins", adminEnv: map[string]string{"SANDCASTLE_ADMIN_REMOTE": "c"}, env: map[string]string{"SANDCASTLE_REMOTE": "b"}, file: "a", want: "c"},
		{name: "SANDCASTLE_REMOTE beats the file", env: map[string]string{"SANDCASTLE_REMOTE": "b"}, file: "a", want: "b"},
		{name: "the file alone", file: "a", want: "a"},
		{name: "nothing named", want: ""},
		// A name the Incus config does not know is kept, never replaced by
		// another host; the first connection then fails on it.
		{name: "unknown name kept", env: map[string]string{"SANDCASTLE_REMOTE": "ghost"}, file: "a", want: "ghost"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var stderr bytes.Buffer
			if got := resolveExplicitAdminRemote(envOf(tt.adminEnv), envOf(tt.env), tt.file, &stderr); got != tt.want {
				t.Fatalf("remote = %q, want %q", got, tt.want)
			}
		})
	}
}

// The override of a different admin_remote is said once, on stderr; the
// same name in both, or no admin_remote, says nothing.
func TestAdminRemoteOverrideNoticeGoesToStderr(t *testing.T) {
	var stderr bytes.Buffer
	resolveExplicitAdminRemote(envOf(nil), envOf(map[string]string{"SANDCASTLE_REMOTE": "b"}), "a", &stderr)
	if got := stderr.String(); strings.Count(got, "\n") != 1 || !strings.Contains(got, `"b"`) || !strings.Contains(got, `"a"`) {
		t.Fatalf("stderr = %q", got)
	}
	for _, file := range []string{"b", ""} {
		stderr.Reset()
		resolveExplicitAdminRemote(envOf(nil), envOf(map[string]string{"SANDCASTLE_REMOTE": "b"}), file, &stderr)
		if stderr.Len() != 0 {
			t.Fatalf("file %q: stderr = %q", file, stderr.String())
		}
	}
}
