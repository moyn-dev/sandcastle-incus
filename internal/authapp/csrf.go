package authapp

import (
	"net/http"
	"net/url"
	"strings"
)

// withCrossOriginGuard refuses an unsafe-method request that carries a
// session cookie and that the browser marks as coming from another origin.
// Default Project Domains put every Machine name under the Auth Hostname, so
// a Machine's page is same-site with the Auth App and SameSite=Lax still
// sends the session cookie with its POST. A request without a session
// cookie (the CLI with a bearer token, a sidecar with its secret) or without
// either fetch header (curl, an old browser) passes.
func withCrossOriginGuard(next http.Handler, h handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if unsafeMethod(r.Method) && carriesSessionCookie(r) && crossOrigin(r, h.authHostname) {
			http.Error(w, "cross-origin request refused: a request signed in by the session cookie must come from the Auth App's own pages", http.StatusForbidden)
			return
		}
		next.ServeHTTP(w, r)
	})
}

func unsafeMethod(method string) bool {
	switch method {
	case http.MethodGet, http.MethodHead, http.MethodOptions, http.MethodTrace:
		return false
	}
	return true
}

func carriesSessionCookie(r *http.Request) bool {
	for _, name := range []string{sessionCookie.hostName, sessionCookie.plainName} {
		if _, err := r.Cookie(name); err == nil {
			return true
		}
	}
	return false
}

// crossOrigin compares the Origin host, not its scheme: a BYO edge may not
// tell the Auth App which scheme the browser used, and a page on another
// scheme of the Auth Hostname is not reachable to a Machine.
func crossOrigin(r *http.Request, authHostname string) bool {
	if site := r.Header.Get("Sec-Fetch-Site"); site != "" && site != "same-origin" {
		return true
	}
	origin := r.Header.Get("Origin")
	if origin == "" {
		return false
	}
	u, err := url.Parse(origin)
	if err != nil || u.Host == "" {
		return true
	}
	return !strings.EqualFold(u.Host, authHostname) && !strings.EqualFold(u.Host, r.Host)
}
