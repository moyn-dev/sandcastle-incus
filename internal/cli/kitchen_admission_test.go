package cli

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

func TestKitchenAdmissionThroughTheAuthApp(t *testing.T) {
	var requests []authapp.KitchenAdmissionRequest
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer sample-token" || r.Method+" "+r.URL.Path != "POST /api/admin/kitchen/admission" {
			t.Errorf("unexpected %s %s", r.Method, r.URL)
			http.NotFound(w, r)
			return
		}
		var request authapp.KitchenAdmissionRequest
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
		}
		requests = append(requests, request)
		if request.Tenant == "acme" {
			w.WriteHeader(http.StatusUnprocessableEntity)
			fmt.Fprint(w, `{"error":"tenant acme has no Kitchen on this install (Kitchens: moyn)"}`)
			return
		}
		fmt.Fprint(w, `{"tenant":"moyn","project":"gm-moyn-services","machine":"kitchen","previous":"organization","admission":"network","changed":true}`)
	}))
	defer server.Close()
	cfg := commandConfig{adminConfig: scconfig.Admin{Remote: "alpha", AuthHostname: server.URL, AuthToken: "sample-token"}}

	out, err := executeAdminForTestWithConfig(t, cfg, "kitchen", "admission", "network", "--via-auth", "--yes")
	if err != nil || !strings.Contains(out, "admission network (was organization)") || !strings.Contains(out, "gm-moyn-services/kitchen") {
		t.Fatalf("change: %q, %v", out, err)
	}
	if len(requests) != 1 || requests[0] != (authapp.KitchenAdmissionRequest{Admission: "network"}) {
		t.Fatalf("requests = %+v", requests)
	}
	if _, err := executeAdminForTestWithConfig(t, cfg, "kitchen", "admission", "network", "--via-auth", "--yes", "--tenant", "acme"); err == nil || !strings.Contains(err.Error(), "tenant acme has no Kitchen") {
		t.Fatalf("the Auth App's refusal must reach the operator: %v", err)
	}
	for _, args := range [][]string{
		{"network", "--yes"},
		{"tailnet", "--via-auth", "--yes"},
		{"network", "--via-auth"},
	} {
		if _, err := executeAdminForTestWithConfig(t, cfg, append([]string{"kitchen", "admission"}, args...)...); err == nil {
			t.Fatalf("accepted %v", args)
		}
	}
	if len(requests) != 2 {
		t.Fatalf("a refused or unconfirmed command reached the Auth App: %+v", requests)
	}
}
