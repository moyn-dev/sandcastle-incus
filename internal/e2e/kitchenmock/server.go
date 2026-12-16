package kitchenmock

import (
	"encoding/base64"
	"encoding/json"
	"errors"
	"net/http"
	"strings"
)

// requestInfo is what a handler tells the request log about a request.
type requestInfo struct {
	kind   string
	who    string
	detail string
}

type statusWriter struct {
	http.ResponseWriter
	status int
}

func (w *statusWriter) WriteHeader(status int) {
	if w.status == 0 {
		w.status = status
	}
	w.ResponseWriter.WriteHeader(status)
}

func (w *statusWriter) Write(b []byte) (int, error) {
	if w.status == 0 {
		w.status = http.StatusOK
	}
	return w.ResponseWriter.Write(b)
}

func (w *statusWriter) Flush() {
	if f, ok := w.ResponseWriter.(http.Flusher); ok {
		f.Flush()
	}
}

func (m *Mock) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	sw := &statusWriter{ResponseWriter: w}
	info := &requestInfo{kind: "other"}
	m.route(sw, r, info)
	if info.kind == "control" {
		return
	}
	m.mu.Lock()
	m.requests = append(m.requests, RequestRecord{
		Seq: len(m.requests) + 1, Time: m.now(), Method: r.Method, Path: r.URL.Path, Query: r.URL.RawQuery,
		Status: sw.status, Who: info.who, Kind: info.kind, Detail: info.detail,
	})
	m.mu.Unlock()
}

func (m *Mock) route(w http.ResponseWriter, r *http.Request, info *requestInfo) {
	path := r.URL.Path
	switch {
	case strings.HasPrefix(path, "/_mock/"):
		info.kind = "control"
		m.control(w, r, strings.TrimPrefix(path, "/_mock"))
	case path == "/":
		info.kind = "root"
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		_, _ = w.Write([]byte("kitchen-mock: GitHub, a model provider and a brain, for tests\n"))
	case path == "/login/oauth/authorize":
		info.kind = "oauth"
		m.authorize(w, r, info)
	case path == "/login/oauth/access_token":
		info.kind = "oauth"
		m.accessToken(w, r, info)
	case path == "/settings/apps/new" || (strings.HasPrefix(path, "/organizations/") && strings.HasSuffix(path, "/settings/apps/new")):
		info.kind = "manifest"
		m.newAppFromManifest(w, r, info)
	case path == "/v1/messages" || path == "/v1/messages/count_tokens":
		info.kind = "model"
		m.messages(w, r, info)
	case path == "/_api/auth/automation-token" && r.Method == http.MethodPost:
		info.kind = "jot"
		var input struct{ Token string }
		if json.NewDecoder(r.Body).Decode(&input) != nil || (input.Token != "example-jot-value-388" && input.Token != "alice-mcp-415" && input.Token != "bob-mcp-415") {
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		id := "alice-jot"
		if input.Token == "bob-mcp-415" {
			id = "bob-jot"
		}
		writeJSON(w, http.StatusOK, map[string]string{"access_token": "access-" + id})
	case path == "/_api/whoami" && r.Method == http.MethodGet:
		info.kind = "jot"
		token := tokenOf(r)
		if token != "access-alice-jot" && token != "access-bob-jot" {
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		writeJSON(w, http.StatusOK, map[string]string{"id": strings.TrimPrefix(token, "access-")})
	case path == "/mcp":
		info.kind = "brain"
		m.mcp(w, r, info)
	case path == "/api/graphql" || path == "/graphql":
		info.kind = "graphql"
		m.graphql(w, r, info)
	case strings.HasPrefix(path, "/api/v3/") || path == "/api/v3":
		info.kind = "api"
		m.api(w, r, info, strings.TrimPrefix(path, "/api/v3"))
	default:
		if owner, name, rest, ok := gitServicePath(path); ok {
			m.serveGit(w, r, info, owner, name, rest)
			return
		}
		info.kind = "api"
		m.api(w, r, info, path)
	}
}

var errBadCredentials = errors.New("bad credentials")

// principalOf reads the token of Authorization: `token`, `Bearer`, or Basic with the token as
// password. No header is (nil, nil). A token the mock does not accept is an error.
func (m *Mock) principalOf(r *http.Request) (*principal, error) {
	value := tokenOf(r)
	if value == "" {
		return nil, nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	t := m.tokens[value]
	if t == nil || t.Kind == tokenRefresh || !t.live(m.now()) {
		return nil, errBadCredentials
	}
	if t.Kind == tokenInstallation {
		inst := m.installations[t.InstallationID]
		if inst == nil {
			return nil, errBadCredentials
		}
		return &principal{installation: inst, token: t}, nil
	}
	u := m.users[strings.ToLower(t.Login)]
	if u == nil {
		return nil, errBadCredentials
	}
	return &principal{user: u, token: t}, nil
}

func tokenOf(r *http.Request) string {
	h := r.Header.Get("Authorization")
	scheme, value, _ := strings.Cut(h, " ")
	switch strings.ToLower(scheme) {
	case "token", "bearer":
		return strings.TrimSpace(value)
	case "basic":
		raw, err := base64.StdEncoding.DecodeString(strings.TrimSpace(value))
		if err != nil {
			return ""
		}
		user, pass, _ := strings.Cut(string(raw), ":")
		if pass == "" || pass == "x-oauth-basic" {
			return user
		}
		return pass
	}
	return ""
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.WriteHeader(status)
	enc := json.NewEncoder(w)
	enc.SetEscapeHTML(false)
	_ = enc.Encode(v)
}

func apiError(w http.ResponseWriter, status int, message string) {
	writeJSON(w, status, map[string]string{
		"message":           message,
		"documentation_url": "https://docs.github.com/rest",
		"status":            http.StatusText(status),
	})
}

// baseURL is the address the request came to, which the mock puts in the links it hands out.
func baseURL(r *http.Request) string {
	scheme := "http"
	if r.TLS != nil {
		scheme = "https"
	}
	return scheme + "://" + r.Host
}

func readForm(r *http.Request) map[string]string {
	out := map[string]string{}
	if strings.HasPrefix(r.Header.Get("Content-Type"), "application/json") {
		var body map[string]any
		_ = json.NewDecoder(r.Body).Decode(&body)
		for k, v := range body {
			if s, ok := v.(string); ok {
				out[k] = s
			}
		}
		return out
	}
	_ = r.ParseForm()
	for k, v := range r.Form {
		if len(v) > 0 {
			out[k] = v[0]
		}
	}
	return out
}
