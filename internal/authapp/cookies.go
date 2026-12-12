package authapp

import (
	"net/http"
	"strings"
)

// authCookie is one Auth App browser cookie (ADR-0036). Over HTTPS it carries
// the __Host- prefix, which makes the browser refuse a copy set with a Domain
// attribute: Default Project Domains sit under the Auth Hostname, so without
// the prefix a service on any Machine could plant a cookie the Auth App reads.
// The prefix requires Secure, and browsers drop Secure cookies over plain
// HTTP, so a browser on plain HTTP (a BYO edge without TLS, as in the e2e
// `--ingress none` setup) keeps the unprefixed name.
type authCookie struct {
	hostName  string
	plainName string
}

var (
	sessionCookie   = authCookie{hostName: "__Host-sandcastle_session", plainName: "sandcastle_session"}
	loginNextCookie = authCookie{hostName: "__Host-sc_login_next", plainName: "sc_login_next"}
)

// browserOverHTTPS reports whether the browser reached the Auth App over
// HTTPS. The acme and cloudflare fronts only serve the Auth Hostname to
// browsers over HTTPS (the cloudflare front's Caddy sees the tunnel's plain
// HTTP, so its X-Forwarded-Proto says "http"). A BYO edge is trusted to
// report the browser's scheme in X-Forwarded-Proto.
func (h handler) browserOverHTTPS(r *http.Request) bool {
	if h.authIngressMode == IngressModeACME || h.authIngressMode == IngressModeCloudflare || r.TLS != nil {
		return true
	}
	proto, _, _ := strings.Cut(r.Header.Get("X-Forwarded-Proto"), ",")
	return strings.EqualFold(strings.TrimSpace(proto), "https")
}

func (h handler) cookieName(r *http.Request, c authCookie) string {
	if h.browserOverHTTPS(r) {
		return c.hostName
	}
	return c.plainName
}

// readCookie returns the cookie under the name this request's scheme uses.
// Over HTTPS the unprefixed name is never read, so a planted copy is ignored.
func (h handler) readCookie(r *http.Request, c authCookie) (*http.Cookie, error) {
	return r.Cookie(h.cookieName(r, c))
}

// writeCookie sets the cookie with the attributes the __Host- prefix
// requires: Secure, Path "/" and no Domain.
func (h handler) writeCookie(w http.ResponseWriter, r *http.Request, c authCookie, cookie http.Cookie) {
	cookie.Name = h.cookieName(r, c)
	cookie.Path = "/"
	cookie.Domain = ""
	cookie.Secure = h.browserOverHTTPS(r)
	http.SetCookie(w, &cookie)
}

// withUnprefixedCookieExpiry expires the unprefixed cookies a browser still
// sends over HTTPS. Before the __Host- names an HTTPS browser held them; they
// are never read there again, so the user signs in once more and the old
// session cookie does not linger.
func withUnprefixedCookieExpiry(next http.Handler, h handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if h.browserOverHTTPS(r) {
			for _, c := range []authCookie{sessionCookie, loginNextCookie} {
				if _, err := r.Cookie(c.plainName); err == nil {
					http.SetCookie(w, &http.Cookie{Name: c.plainName, Path: "/", MaxAge: -1, Secure: true, HttpOnly: true})
				}
			}
		}
		next.ServeHTTP(w, r)
	})
}
