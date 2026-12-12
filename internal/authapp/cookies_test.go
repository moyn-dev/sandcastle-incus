package authapp

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func simulateLogin(t *testing.T, handler http.Handler, https bool) *http.Response {
	t.Helper()
	request := httptest.NewRequest(http.MethodGet, "/oauth/github/simulate?token=s3cret&username=octocat", nil)
	if https {
		request.Header.Set("X-Forwarded-Proto", "https")
	}
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	if response.Code != http.StatusOK {
		t.Fatalf("simulate = %d %q", response.Code, response.Body.String())
	}
	return response.Result()
}

func machinesPageStatus(handler http.Handler, cookie *http.Cookie, https bool) int {
	request := httptest.NewRequest(http.MethodGet, "/machines", nil)
	if https {
		request.Header.Set("X-Forwarded-Proto", "https")
	}
	request.AddCookie(cookie)
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	return response.Code
}

func TestSessionCookieOverHTTPSCarriesHostPrefix(t *testing.T) {
	db := authDBForTest(t)
	handler := NewHandler(db, HandlerOptions{AuthHostname: "auth.example.com", SimulateGitHubToken: "s3cret"})
	result := simulateLogin(t, handler, true)
	cookies := result.Cookies()
	if len(cookies) != 1 || cookies[0].Name != "__Host-sandcastle_session" || !cookies[0].Secure || cookies[0].Path != "/" {
		t.Fatalf("cookies = %#v", cookies)
	}
	if raw := result.Header.Get("Set-Cookie"); strings.Contains(strings.ToLower(raw), "domain=") {
		t.Fatalf("a __Host- cookie must not carry a Domain: %q", raw)
	}
	if code := machinesPageStatus(handler, cookies[0], true); code != http.StatusOK {
		t.Fatalf("prefixed session over HTTPS = %d, want 200", code)
	}
	planted := &http.Cookie{Name: sessionCookie.plainName, Value: cookies[0].Value}
	if code := machinesPageStatus(handler, planted, true); code != http.StatusFound {
		t.Fatalf("unprefixed session over HTTPS = %d, want the redirect to login", code)
	}
}

func TestSessionCookieOverPlainHTTPKeepsUnprefixedName(t *testing.T) {
	db := authDBForTest(t)
	handler := NewHandler(db, HandlerOptions{AuthHostname: "auth.example.com", SimulateGitHubToken: "s3cret"})
	cookies := simulateLogin(t, handler, false).Cookies()
	if len(cookies) != 1 || cookies[0].Name != "sandcastle_session" || cookies[0].Secure {
		t.Fatalf("cookies = %#v", cookies)
	}
	if code := machinesPageStatus(handler, cookies[0], false); code != http.StatusOK {
		t.Fatalf("session over plain HTTP = %d, want 200", code)
	}
}

func TestLoginNextCookieFollowsTheScheme(t *testing.T) {
	for _, tc := range []struct {
		https  bool
		name   string
		secure bool
	}{
		{https: true, name: "__Host-sc_login_next", secure: true},
		{https: false, name: "sc_login_next", secure: false},
	} {
		request := httptest.NewRequest(http.MethodGet, "/login?next=/device", nil)
		if tc.https {
			request.Header.Set("X-Forwarded-Proto", "https")
		}
		response := httptest.NewRecorder()
		handler{}.setLoginNextCookie(response, request, "/device")
		set := response.Result().Cookies()
		if len(set) != 1 || set[0].Name != tc.name || set[0].Secure != tc.secure || set[0].Path != "/" || set[0].Value != "/device" {
			t.Fatalf("https=%v: cookies = %#v", tc.https, set)
		}

		db := authDBForTest(t)
		if err := UpsertUser(context.Background(), db, User{UserKey: "octocat", GitHubUsername: "octocat", Allowlisted: true}); err != nil {
			t.Fatal(err)
		}
		callback := httptest.NewRequest(http.MethodGet, "/oauth/github/callback", nil)
		if tc.https {
			callback.Header.Set("X-Forwarded-Proto", "https")
		}
		callback.AddCookie(set[0])
		landed := httptest.NewRecorder()
		handler{db: db}.startWebSession(landed, callback, "octocat")
		if location := landed.Header().Get("Location"); location != "/device" {
			t.Fatalf("https=%v: landed at %q, want /device", tc.https, location)
		}
		cleared := false
		for _, c := range landed.Result().Cookies() {
			if c.Name == tc.name && c.MaxAge < 0 {
				cleared = true
			}
		}
		if !cleared {
			t.Fatalf("https=%v: %s not cleared: %#v", tc.https, tc.name, landed.Result().Cookies())
		}
	}
}

func TestSessionCookieBehindTheAuthAppsOwnHTTPSFrontsCarriesHostPrefix(t *testing.T) {
	for _, mode := range []string{IngressModeACME, IngressModeCloudflare} {
		db := authDBForTest(t)
		handler := NewHandler(db, HandlerOptions{AuthHostname: "auth.example.com", SimulateGitHubToken: "s3cret", AuthIngressMode: mode})
		request := httptest.NewRequest(http.MethodGet, "/oauth/github/simulate?token=s3cret&username=octocat", nil)
		// The cloudflare front's Caddy reports the tunnel's plain HTTP.
		request.Header.Set("X-Forwarded-Proto", "http")
		response := httptest.NewRecorder()
		handler.ServeHTTP(response, request)
		cookies := response.Result().Cookies()
		if len(cookies) != 1 || cookies[0].Name != "__Host-sandcastle_session" || !cookies[0].Secure {
			t.Fatalf("%s: cookies = %#v", mode, cookies)
		}
	}
}

// An upgrade moves HTTPS browsers to the __Host- names. The old unprefixed
// cookies are never read there again, so the Auth App expires them.
func TestUnprefixedCookiesExpireOverHTTPS(t *testing.T) {
	db := authDBForTest(t)
	handler := NewHandler(db, HandlerOptions{AuthHostname: "auth.example.com"})
	for _, https := range []bool{true, false} {
		request := httptest.NewRequest(http.MethodGet, "/", nil)
		if https {
			request.Header.Set("X-Forwarded-Proto", "https")
		}
		request.AddCookie(&http.Cookie{Name: "sandcastle_session", Value: "old"})
		request.AddCookie(&http.Cookie{Name: "sc_login_next", Value: "/device"})
		response := httptest.NewRecorder()
		handler.ServeHTTP(response, request)
		var expired []string
		for _, raw := range response.Header().Values("Set-Cookie") {
			if strings.Contains(raw, "Max-Age=0") && strings.Contains(raw, "Path=/") {
				name, _, _ := strings.Cut(raw, "=")
				expired = append(expired, name)
			}
		}
		want := ""
		if https {
			want = "sandcastle_session,sc_login_next"
		}
		if got := strings.Join(expired, ","); got != want {
			t.Fatalf("https=%v: expired %q, want %q (Set-Cookie %q)", https, got, want, response.Header().Values("Set-Cookie"))
		}
	}
}
