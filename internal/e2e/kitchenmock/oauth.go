package kitchenmock

import (
	"crypto/sha256"
	"crypto/subtle"
	"encoding/base64"
	"net/http"
	"net/url"
	"strings"
	"time"
)

// authorize approves at once, as the person named by `login`, else the default user.
func (m *Mock) authorize(w http.ResponseWriter, r *http.Request, info *requestInfo) {
	q := r.URL.Query()
	clientID, redirect := q.Get("client_id"), q.Get("redirect_uri")
	login := strings.ToLower(q.Get("login"))

	m.mu.Lock()
	if login == "" {
		login = m.defaultUser
	}
	user := m.users[login]
	_, known := m.clientSecret(clientID)
	m.mu.Unlock()

	switch {
	case !known:
		http.Error(w, "kitchen-mock: no GitHub App has the client ID "+clientID, http.StatusNotFound)
		return
	case user == nil:
		http.Error(w, "kitchen-mock: no user to sign in as. Pass ?login=<user> or set a default user", http.StatusBadRequest)
		return
	}
	info.who = user.Login
	target, err := url.Parse(redirect)
	if err != nil || target.Scheme == "" || target.Host == "" {
		http.Error(w, "kitchen-mock: redirect_uri must be an absolute URL", http.StatusBadRequest)
		return
	}
	method := q.Get("code_challenge_method")
	if q.Get("code_challenge") != "" && method == "" {
		method = "plain"
	}

	code := random(20)
	m.mu.Lock()
	m.codes[code] = &authCode{
		clientID: clientID, redirectURI: redirect, challenge: q.Get("code_challenge"), method: method,
		login: user.Login, expires: m.now().Add(10 * time.Minute),
	}
	m.mu.Unlock()

	back := target.Query()
	back.Set("code", code)
	if state := q.Get("state"); state != "" {
		back.Set("state", state)
	}
	target.RawQuery = back.Encode()
	http.Redirect(w, r, target.String(), http.StatusFound)
}

// clientSecret is the secret of a known client. With no client ID in the seed, any client is
// known and needs no secret. Callers hold mu.
func (m *Mock) clientSecret(clientID string) (string, bool) {
	for _, app := range m.apps {
		if app.ClientID == clientID {
			return app.ClientSecret, true
		}
	}
	if m.seed.OAuth.ClientID == "" {
		return "", true
	}
	if clientID == m.seed.OAuth.ClientID {
		return m.seed.OAuth.ClientSecret, true
	}
	return "", false
}

// accessToken answers the code exchange and the refresh grant as GitHub does: HTTP 200 with an
// `error` field when it refuses, JSON when asked for it, a form otherwise.
func (m *Mock) accessToken(w http.ResponseWriter, r *http.Request, info *requestInfo) {
	if r.Method != http.MethodPost {
		http.Error(w, "POST only", http.StatusMethodNotAllowed)
		return
	}
	form := readForm(r)
	if id, secret, ok := r.BasicAuth(); ok {
		form["client_id"], form["client_secret"] = id, secret
	}
	answer := func(values map[string]any) {
		if strings.Contains(r.Header.Get("Accept"), "json") {
			writeJSON(w, http.StatusOK, values)
			return
		}
		v := url.Values{}
		for k, x := range values {
			switch x := x.(type) {
			case string:
				v.Set(k, x)
			case int:
				v.Set(k, itoa(int64(x)))
			}
		}
		w.Header().Set("Content-Type", "application/x-www-form-urlencoded; charset=utf-8")
		_, _ = w.Write([]byte(v.Encode()))
	}
	refuse := func(code, description string) {
		info.detail = code
		answer(map[string]any{"error": code, "error_description": description, "error_uri": "https://docs.github.com/apps"})
	}

	m.mu.Lock()
	defer m.mu.Unlock()
	secret, known := m.clientSecret(form["client_id"])
	if !known || subtle.ConstantTimeCompare([]byte(secret), []byte(form["client_secret"])) != 1 {
		refuse("incorrect_client_credentials", "The client_id and/or client_secret passed are incorrect.")
		return
	}

	var login string
	switch form["grant_type"] {
	case "", "authorization_code":
		code := m.codes[form["code"]]
		delete(m.codes, form["code"])
		switch {
		case code == nil || m.now().After(code.expires) || code.clientID != form["client_id"]:
			refuse("bad_verification_code", "The code passed is incorrect or expired.")
			return
		case form["redirect_uri"] != "" && form["redirect_uri"] != code.redirectURI:
			refuse("redirect_uri_mismatch", "The redirect_uri MUST match the registered callback URL for this application.")
			return
		case !pkceMatches(code.method, code.challenge, form["code_verifier"]):
			refuse("bad_verification_code", "The code_verifier does not match the code_challenge.")
			return
		}
		login = code.login
	case "refresh_token":
		old := m.tokens[form["refresh_token"]]
		if old == nil || old.Kind != tokenRefresh || !old.live(m.now()) || old.ClientID != form["client_id"] {
			refuse("bad_refresh_token", "The refresh token passed is incorrect or expired.")
			return
		}
		old.Revoked = true
		if access := m.tokens[old.Partner]; access != nil {
			access.Revoked = true
		}
		login = old.Login
	default:
		refuse("unsupported_grant_type", "The grant type is not supported.")
		return
	}

	access, refresh := m.issueUserTokens(login, form["client_id"])
	info.who, info.detail = login, "issued "+form["grant_type"]
	answer(map[string]any{
		"access_token":             access.Value,
		"expires_in":               int(m.accessLifetime / time.Second),
		"refresh_token":            refresh.Value,
		"refresh_token_expires_in": int(m.refreshLifetime / time.Second),
		"token_type":               "bearer",
		"scope":                    "",
	})
}

func pkceMatches(method, challenge, verifier string) bool {
	switch {
	case challenge == "":
		return true
	case method == "S256":
		sum := sha256.Sum256([]byte(verifier))
		return subtle.ConstantTimeCompare([]byte(base64.RawURLEncoding.EncodeToString(sum[:])), []byte(challenge)) == 1
	default:
		return subtle.ConstantTimeCompare([]byte(verifier), []byte(challenge)) == 1
	}
}
