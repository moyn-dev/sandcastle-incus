package authapp

import (
	"context"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"testing"
)

// A Machine under a Default Project Domain is same-site with the Auth App,
// so SameSite=Lax lets its page POST to the Auth App with the session
// cookie. The Auth App refuses a cookie-carrying unsafe request that the
// browser marks as coming from another origin.
func TestCrossOriginCookiePostIsRefused(t *testing.T) {
	ctx := context.Background()
	h, db, token := defaultDomainsHandler(t, true, &fakeProjectDomains{})
	if err := UpsertUser(ctx, db, User{UserKey: "root", GitHubUsername: "root", Allowlisted: true, SandcastleAdmin: true}); err != nil {
		t.Fatal(err)
	}
	session, err := CreateSession(ctx, db, "root", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	post := func(headers map[string]string) *httptest.ResponseRecorder {
		form := url.Values{"github_username": {""}}
		req := httptest.NewRequest(http.MethodPost, "/admin/allowlist", strings.NewReader(form.Encode()))
		req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		req.Header.Set("X-Forwarded-Proto", "https")
		req.AddCookie(&http.Cookie{Name: sessionCookie.hostName, Value: session})
		for k, v := range headers {
			req.Header.Set(k, v)
		}
		res := httptest.NewRecorder()
		h.ServeHTTP(res, req)
		return res
	}

	for name, headers := range map[string]map[string]string{
		"machine origin":   {"Origin": "https://x.default.e2e.login.sc.hase.de"},
		"same-site fetch":  {"Sec-Fetch-Site": "same-site"},
		"cross-site fetch": {"Sec-Fetch-Site": "cross-site", "Origin": "https://login.sc.hase.de"},
		"null origin":      {"Origin": "null"},
		"foreign origin":   {"Sec-Fetch-Site": "same-origin", "Origin": "https://evil.example"},
	} {
		if res := post(headers); res.Code != http.StatusForbidden || !strings.Contains(res.Body.String(), "cross-origin") {
			t.Errorf("%s: %d %q, want the cross-origin refusal", name, res.Code, res.Body.String())
		}
	}
	for name, headers := range map[string]map[string]string{
		"same origin":     {"Origin": "https://login.sc.hase.de", "Sec-Fetch-Site": "same-origin"},
		"no fetch header": {},
	} {
		if res := post(headers); res.Code != http.StatusBadRequest {
			t.Errorf("%s: %d %q, want the handler's own 400", name, res.Code, res.Body.String())
		}
	}

	if code, out := zoneRequest(t, h, token, http.MethodPost, "/api/projects", `{"project":"web"}`); code != http.StatusOK {
		t.Fatalf("header-less token request: %d %v", code, out)
	}
	req := httptest.NewRequest(http.MethodPost, "/api/projects", strings.NewReader(`{"project":"api"}`))
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("Origin", "https://x.default.e2e.login.sc.hase.de")
	res := httptest.NewRecorder()
	h.ServeHTTP(res, req)
	if res.Code != http.StatusOK {
		t.Fatalf("a token request without a session cookie is not the guard's business: %d %q", res.Code, res.Body.String())
	}
}
