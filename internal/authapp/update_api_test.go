package authapp

import (
	"context"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

type testDeploymentUpdates struct{ job *UpdateJob }

func (d *testDeploymentUpdates) Check(context.Context) (UpdateStatus, error) {
	return UpdateStatus{Latest: "v1.2.3"}, nil
}
func (d *testDeploymentUpdates) Status() (*UpdateJob, error) { return d.job, nil }
func (d *testDeploymentUpdates) Start(req UpdateRequest) (UpdateJob, error) {
	if d.job != nil {
		return UpdateJob{}, ErrUpdateActive
	}
	d.job = &UpdateJob{ID: "first", State: "queued", Version: req.Version, AllTenants: req.AllTenants}
	return *d.job, nil
}

func TestDeploymentUpdateAPI(t *testing.T) {
	db := authDBForTest(t)
	token := func(name string, admin bool) string {
		t.Helper()
		if err := UpsertUser(t.Context(), db, User{UserKey: name, GitHubUsername: name, Allowlisted: true, SandcastleAdmin: admin}); err != nil {
			t.Fatal(err)
		}
		s, err := CreateCLIToken(t.Context(), db, name, time.Now())
		if err != nil {
			t.Fatal(err)
		}
		return s
	}
	member, admin := token("member", false), token("operator", true)
	service := &testDeploymentUpdates{}
	handler := NewHandler(db, HandlerOptions{Updates: service})
	call := func(method, path, token, body string, want int) string {
		t.Helper()
		r := httptest.NewRequest(method, "/api/admin/update"+path, strings.NewReader(body))
		if token != "" {
			r.Header.Set("Authorization", "Bearer "+token)
		}
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		if w.Code != want {
			t.Fatalf("%s %s got %d %q, want %d", method, path, w.Code, w.Body.String(), want)
		}
		return w.Body.String()
	}
	const valid = `{"version":"v1.2.3","allTenants":true}`
	for _, path := range []string{"", "/status"} {
		call("GET", path, "", "", 401)
		call("GET", path, member, "", 403)
	}
	call("POST", "", "", valid, 401)
	call("POST", "", member, valid, 403)
	call("GET", "/status", admin, "", 404)
	call("GET", "", admin, "", 200)
	for _, bad := range []string{`{"version":"v1.2.3","prefix":"other"}`, `{"version":"v1.2.3","url":"https://example.org"}`, `{"version":"latest"}`, valid + "{}", valid + strings.Repeat(" ", 1024)} {
		call("POST", "", admin, bad, 400)
	}
	if service.job != nil {
		t.Fatal("unexpected job before first authorized request")
	}
	call("POST", "", admin, valid, 202)
	call("POST", "", admin, valid, 409)
	if body := call("GET", "/status", admin, "", 200); !strings.Contains(body, `"id":"first"`) || !service.job.AllTenants {
		t.Fatal(body)
	}
}
