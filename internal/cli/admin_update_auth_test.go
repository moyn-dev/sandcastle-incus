package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

func TestAuthUpdateCLI(t *testing.T) {
	var posts atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer sample-token" {
			t.Error("missing CLI login")
			w.WriteHeader(401)
			return
		}
		switch r.Method + " " + r.URL.Path {
		case "GET /api/admin/update":
			fmt.Fprint(w, `{"latest":"v1.2.3","components":[{"project":"alpha-infra","instance":"auth","version":"v1.2.0"}]}`)
		case "GET /api/admin/update/status":
			fmt.Fprint(w, `{"id":"prior","state":"running","progress":"restarting"}`)
		case "POST /api/admin/update":
			posts.Add(1)
			var request authapp.UpdateRequest
			if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
				t.Error(err)
			}
			if request.Version != "v1.2.3" || !request.AllTenants {
				t.Errorf("unexpected request: %+v", request)
			}
			w.WriteHeader(http.StatusAccepted)
			fmt.Fprint(w, `{"id":"abc","state":"succeeded","version":"v1.2.3"}`)
		default:
			t.Errorf("unexpected %s %s", r.Method, r.URL)
			http.NotFound(w, r)
		}
	}))
	defer server.Close()
	cfg := commandConfig{adminConfig: scconfig.Admin{Remote: "alpha", AuthHostname: server.URL, AuthToken: "sample-token"}}
	out, err := executeAdminForTestWithConfig(t, cfg, "update", "--via-auth", "--check")
	if err != nil || !strings.Contains(out, "alpha-infra/auth") || !strings.Contains(out, "v1.2.3") {
		t.Fatalf("check: %q, %v", out, err)
	}
	out, err = executeAdminForTestWithConfig(t, cfg, "update", "--via-auth", "--status")
	if err != nil || !strings.Contains(out, "prior") || !strings.Contains(out, "restarting") {
		t.Fatalf("status: %q, %v", out, err)
	}
	for _, flags := range [][]string{{}, {"--prefix", "other", "--yes"}, {"--all", "--yes"}, {"--check", "--status"}} {
		if _, err := executeAdminForTestWithConfig(t, cfg, append([]string{"update", "--via-auth"}, flags...)...); err == nil {
			t.Fatalf("accepted %v", flags)
		}
	}
	if posts.Load() != 0 {
		t.Fatal("started an unconfirmed update")
	}
	cfg.stdinIsTerminal = func(io.Reader) bool { return true }
	cfg.stdin = strings.NewReader("yes\n")
	out, prompt, err := executeAdminForTestWithConfigAndStderr(t, cfg, "update", "--via-auth", "--all-tenants", "--json")
	if err != nil || !strings.Contains(prompt, server.URL) || !strings.Contains(prompt, "v1.2.3") || !strings.Contains(prompt, "sidecar") || !json.Valid([]byte(out)) || posts.Load() != 1 {
		t.Fatalf("update %q prompt %q: %v", out, prompt, err)
	}
}

func TestAuthUpdateFollow(t *testing.T) {
	for _, tc := range []struct{ state, id, wantErr string }{
		{"succeeded", "abc", ""}, {"failed", "abc", "migration failed"}, {"succeeded", "other", "expected update abc"}, {"unexpected", "abc", "unknown state"},
	} {
		t.Run(tc.state+"-"+tc.id, func(t *testing.T) {
			var polls atomic.Int32
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.Method != "GET" || r.URL.Path != "/api/admin/update/status" {
					t.Errorf("unexpected %s %s", r.Method, r.URL)
				}
				switch polls.Add(1) {
				case 1:
					fmt.Fprint(w, `{"id":"abc","state":"running"}`)
				case 2:
					w.WriteHeader(http.StatusBadGateway)
				default:
					fmt.Fprintf(w, `{"id":%q,"state":%q,"error":"migration failed"}`, tc.id, tc.state)
				}
			}))
			defer server.Close()
			var out bytes.Buffer
			ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
			defer cancel()
			err := followUpdateJob(ctx, commandConfig{stdout: &out, stderr: io.Discard}, outputJSON, authapp.DeviceClient{BaseURL: server.URL}, authapp.UpdateJob{ID: "abc", State: "queued"}, time.Millisecond)
			if tc.wantErr == "" {
				if err != nil || !json.Valid(out.Bytes()) || !strings.Contains(out.String(), "succeeded") {
					t.Fatalf("output %s: %v", out.String(), err)
				}
			} else if err == nil || !strings.Contains(err.Error(), tc.wantErr) {
				t.Fatalf("wanted %q, got %v", tc.wantErr, err)
			}
			if polls.Load() != 3 {
				t.Fatalf("polls: %d", polls.Load())
			}
		})
	}
}

func TestAuthUpdateDispatch(t *testing.T) {
	for args, want := range map[string]bool{
		"update --via-auth --check":            true,
		"--output json update --via-auth=true": true,
		"--json update --yes --via-auth":       true,
		"update --check":                       false,
		"update -- --via-auth":                 false,
		"auth-app serve --via-auth":            false,
		"kitchen admission network --via-auth": true,
		"kitchen admission network":            false,
		"kitchen deploy --via-auth":            false,
		"kitchen admission -- --via-auth":      false,
	} {
		if got := viaAuthArgs(strings.Fields(args)); got != want {
			t.Errorf("%s: got %t", args, got)
		}
	}
}
