package cli

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
)

const sampleJotToken = "example-jot-token-never-print"

func stubJot(t *testing.T, create string) string {
	t.Helper()
	dir := t.TempDir()
	calls := filepath.Join(dir, "calls")
	t.Setenv("JOT_TEST_CALLS", calls)
	t.Setenv("PATH", dir)
	script := `#!/bin/sh
echo "$*" >> "$JOT_TEST_CALLS"
case "$1" in
 whoami) echo '{"name":"example","private":"example-jot-token-never-print"}'; exit 0 ;;
 identity) ` + create + ` ;;
 *) exit 2 ;;
esac
`
	if err := os.WriteFile(filepath.Join(dir, "jot"), []byte(script), 0755); err != nil {
		t.Fatal(err)
	}
	return calls
}

func jotKitchen(t *testing.T) *fakeKitchen {
	t.Helper()
	k := newFakeKitchen(t)
	k.handle("GET", "/cli/jot", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"login": "alice", "configured": false}
	})
	return k
}

func jotConfirmation(out string, configured bool) bool {
	var fields map[string]any
	return json.Unmarshal([]byte(out), &fields) == nil && len(fields) == 2 &&
		fields["login"] == "alice" && fields["configured"] == configured
}

func TestUpdateJotLogin(t *testing.T) {
	for _, lifetime := range []string{"2160h", "168h"} {
		t.Run(lifetime, func(t *testing.T) {
			k := jotKitchen(t)
			run := newKitchenRun(t, k)
			calls := stubJot(t, `echo '{"identity_id":"person-1","expires_at":"2027-01-15T00:00:00Z","token":"`+sampleJotToken+`"}'`)
			var puts int
			k.handle("PUT", "/cli/jot", func(call fakeKitchenCall) (int, any) {
				if len(call.Body) != 1 || call.Body["value"] != sampleJotToken {
					t.Error("expected only the new personal token")
				}
				puts++
				if puts == 1 {
					return 503, map[string]string{"message": sampleJotToken}
				}
				return 200, map[string]any{"login": "alice", "configured": true}
			})
			args := []string{"update-jot-login"}
			if lifetime != "2160h" {
				args = append(args, "--expires-in", lifetime, "--json")
			}
			out, stderr, err := run.sc(args...)
			if err != nil || puts != 2 || len(run.opened) != 1 || strings.Contains(out+stderr, sampleJotToken) {
				t.Fatalf("update failed or exposed a token: err=%v, uploads=%d", err, puts)
			}
			if lifetime == "2160h" {
				for _, want := range []string{"alice", k.server.URL, "person-1"} {
					if !strings.Contains(out+stderr, want) {
						t.Errorf("missing %q", want)
					}
				}
			} else if !jotConfirmation(out, true) {
				t.Fatalf("expected JSON confirmation")
			}
			data, err := os.ReadFile(calls)
			if err != nil {
				t.Fatal(err)
			}
			lines := strings.Split(strings.TrimSpace(string(data)), "\n")
			if len(lines) != 2 || !strings.Contains(lines[0], "whoami") {
				t.Fatalf("expected identity check and one mint, got %q", lines)
			}
			for _, want := range []string{"identity automation-token create", "--label kitchen", "--expires-in " + lifetime, "--json"} {
				if !strings.Contains(lines[1], want) {
					t.Errorf("missing %q in %s", want, lines[1])
				}
			}
			for _, line := range lines {
				if !strings.Contains(line, "--server https://jot.moyn.dev") {
					t.Errorf("missing server in %s", line)
				}
			}
		})
	}
}

func TestUpdateJotLoginWithoutLocalJot(t *testing.T) {
	k := jotKitchen(t)
	k.handle("DELETE", "/cli/jot", func(fakeKitchenCall) (int, any) { return 200, map[string]any{"login": "alice", "configured": false} })
	run := newKitchenRun(t, k)
	run.signedIn()
	t.Setenv("PATH", t.TempDir())
	for _, flag := range []string{"--status", "--remove"} {
		out, _, err := run.sc("update-jot-login", flag, "--json")
		if err != nil || !jotConfirmation(out, false) {
			t.Fatalf("%s: %v %s", flag, err, out)
		}
	}
	if strings.Count(strings.Join(k.calls, " "), "DELETE /api/cli/jot") != 1 {
		t.Fatalf("requests %v", k.calls)
	}
}

func TestUpdateJotLoginRejectsInvalidFlagsBeforeSignIn(t *testing.T) {
	run := newKitchenRun(t, jotKitchen(t))
	for _, args := range [][]string{{"--status", "--remove"}, {"--remove", "--expires-in", "1h"}, {"--status", "--expires-in", "2h"}, {"--expires-in", "0s"}, {"--expires-in", "-1h"}, {"--expires-in", "later"}, {"unexpected"}} {
		if _, _, err := run.sc(append([]string{"update-jot-login"}, args...)...); err == nil {
			t.Errorf("accepted %v", args)
		}
	}
	if len(run.opened) != 0 {
		t.Fatal("invalid arguments prompted sign-in")
	}
}

func TestUpdateJotLoginStopsOnBadJotOutput(t *testing.T) {
	for _, response := range []string{`echo '{}'`, `echo 'not-json'`, `echo '{"token":""}'`, `echo '` + sampleJotToken + `' >&2; exit 1`} {
		k := jotKitchen(t)
		run := newKitchenRun(t, k)
		run.signedIn()
		stubJot(t, response)
		out, stderr, err := run.sc("update-jot-login")
		if err == nil || strings.Contains(out+stderr+fmt.Sprint(err), sampleJotToken) || len(k.calls) != 1 {
			t.Fatal("bad jot response was uploaded, echoed or accepted")
		}
	}
}

func TestUpdateJotLoginChecksKitchenBeforeMinting(t *testing.T) {
	k := newFakeKitchen(t)
	k.handle("GET", "/cli/jot", func(fakeKitchenCall) (int, any) { return 404, nil })
	run := newKitchenRun(t, k)
	run.signedIn()
	calls := stubJot(t, "exit 1")
	_, _, err := run.sc("update-jot-login")
	if _, statErr := os.Stat(calls); err == nil || !os.IsNotExist(statErr) {
		t.Fatal("ran jot before establishing Kitchen support")
	}
}

func TestUpdateJotLoginDoesNotForwardToken(t *testing.T) {
	var forwarded atomic.Bool
	other := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { forwarded.Store(true) }))
	defer other.Close()
	k := jotKitchen(t)
	k.handle("PUT", "/cli/jot", func(fakeKitchenCall) (int, any) {
		return 307, fakeKitchenStream(func(w http.ResponseWriter, r *http.Request) {
			http.Redirect(w, r, other.URL, http.StatusTemporaryRedirect)
		})
	})
	run := newKitchenRun(t, k)
	run.signedIn()
	stubJot(t, `echo '{"token":"`+sampleJotToken+`"}'`)
	_, _, err := run.sc("update-jot-login")
	if err == nil || forwarded.Load() || len(k.calls) != 2 {
		t.Fatal("expected a refused redirect on upload")
	}
}

func TestUpdateJotLoginDoesNotChangeAccountsAfterMinting(t *testing.T) {
	k := jotKitchen(t)
	run := newKitchenRun(t, k)
	run.signedIn()
	stubJot(t, `echo '{"token":"`+sampleJotToken+`"}'`)
	k.handle("PUT", "/cli/jot", func(fakeKitchenCall) (int, any) { return 401, map[string]string{"error": sampleJotToken} })
	out, stderr, err := run.sc("update-jot-login", "--json")
	if err == nil || out != "" || strings.Contains(stderr+err.Error(), sampleJotToken) || len(run.opened) != 0 || len(k.calls) != 2 {
		t.Fatal("failed upload should stop without reauthentication or printing the submitted value")
	}
}
