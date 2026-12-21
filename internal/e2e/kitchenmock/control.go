package kitchenmock

import (
	"encoding/json"
	"net/http"
	"strconv"
	"strings"
	"time"
)

// control is the test-control API under /_mock. path has no /_mock prefix.
func (m *Mock) control(w http.ResponseWriter, r *http.Request, path string) {
	var body map[string]any
	if r.Method == http.MethodPost && r.ContentLength != 0 {
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			apiError(w, http.StatusBadRequest, "the body must be a JSON object: "+err.Error())
			return
		}
	}
	str := func(k string) string { s, _ := body[k].(string); return s }
	get := r.Method == http.MethodGet
	post := r.Method == http.MethodPost

	if m.controlObjects(w, r, path, body) {
		return
	}
	switch {
	case post && path == "/reset":
		m.mu.Lock()
		seed := m.seed
		m.mu.Unlock()
		if err := m.Reset(seed); err != nil {
			apiError(w, http.StatusInternalServerError, err.Error())
			return
		}
		writeJSON(w, http.StatusOK, map[string]string{"reset": "ok"})

	case get && path == "/requests":
		since, _ := strconv.Atoi(r.URL.Query().Get("since"))
		kind := r.URL.Query().Get("kind")
		m.mu.Lock()
		out := []RequestRecord{}
		for _, rec := range m.requests {
			if rec.Seq > since && (kind == "" || rec.Kind == kind) {
				out = append(out, rec)
			}
		}
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	case get && path == "/pushes":
		m.mu.Lock()
		out := append([]Push{}, m.pushes...)
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	case get && path == "/pages":
		m.mu.Lock()
		out := append([]Page{}, m.pages...)
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	case get && path == "/model":
		m.mu.Lock()
		out := append([]ModelCall{}, m.modelCalls...)
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	case get && path == "/webhooks":
		m.mu.Lock()
		out := append([]Delivery{}, m.deliveries...)
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	case post && path == "/webhooks":
		var req WebhookRequest
		b, _ := json.Marshal(body)
		_ = json.Unmarshal(b, &req)
		if req.Action == "" {
			req.Action = "opened"
		}
		if req.Event == "" {
			req.Event = "issues"
		}
		d, err := m.sendWebhook(req, baseURL(r))
		if err != nil {
			apiError(w, http.StatusUnprocessableEntity, err.Error())
			return
		}
		writeJSON(w, http.StatusOK, d)
	case get && path == "/apps":
		m.mu.Lock()
		out := []any{}
		for _, a := range m.apps {
			var installs []int64
			for _, i := range m.installations {
				if i.AppID == a.ID {
					installs = append(installs, i.ID)
				}
			}
			out = append(out, map[string]any{"app": a, "installations": installs})
		}
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)

	case post && path == "/installations":
		// Installs the App (the one named by `app`, else the only one) on `account`, as a person
		// or an organization's owner does at the App's install link, or changes what that
		// installation granted (`permissions`, absent for the App's own).
		account := str("account")
		var permissions map[string]any
		if p, ok := body["permissions"].(map[string]any); ok {
			permissions = p
		}
		m.mu.Lock()
		var app *App
		for _, a := range m.apps {
			if str("app") == "" || a.Slug == str("app") || itoa(a.ID) == str("app") {
				app = a
			}
		}
		var inst *Installation
		if app != nil && account != "" {
			inst = m.install(app, account, permissions)
		}
		var out Installation
		if inst != nil {
			out = *inst
		}
		m.mu.Unlock()
		if inst == nil {
			apiError(w, http.StatusUnprocessableEntity, "the mock has no such App, or no account was named")
			return
		}
		writeJSON(w, http.StatusOK, out)
	case get && path == "/tokens":
		m.mu.Lock()
		out := []Token{}
		for _, t := range m.tokens {
			out = append(out, *t)
		}
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	case post && path == "/tokens":
		m.mu.Lock()
		u := m.users[strings.ToLower(str("login"))]
		var access, refresh *Token
		if u != nil {
			access, refresh = m.issueUserTokens(u.Login, m.seed.OAuth.ClientID)
		}
		m.mu.Unlock()
		if u == nil {
			apiError(w, http.StatusNotFound, "no user "+str("login"))
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"access_token": access.Value, "refresh_token": refresh.Value,
			"expires_at": access.Expires.Unix(), "client_id": access.ClientID})
	case post && path == "/tokens/expire":
		login, value := strings.ToLower(str("login")), str("token")
		m.mu.Lock()
		past := m.now().Add(-time.Second)
		n := 0
		for _, t := range m.tokens {
			if (t.Kind == tokenUser || t.Kind == tokenInstallation) &&
				(value == t.Value || (value == "" && (login == "" || strings.EqualFold(t.Login, login)))) && t.live(m.now()) {
				t.Expires = past
				n++
			}
		}
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, map[string]int{"expired": n})
	case post && (path == "/brain" || path == "/model"):
		status, _ := body["fail"].(float64)
		if status != 0 && (status < 400 || status > 599) {
			apiError(w, http.StatusBadRequest, "fail is an HTTP status from 400 to 599, or 0 to answer as usual")
			return
		}
		m.mu.Lock()
		if path == "/brain" {
			m.brainFail = int(status)
		} else {
			m.modelFail = int(status)
		}
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, map[string]int{"fail": int(status)})
	case post && path == "/lifetime":
		m.mu.Lock()
		if s, ok := body["access_seconds"].(float64); ok && s > 0 {
			m.accessLifetime = time.Duration(s) * time.Second
		}
		if s, ok := body["refresh_seconds"].(float64); ok && s > 0 {
			m.refreshLifetime = time.Duration(s) * time.Second
		}
		out := map[string]int{"access_seconds": int(m.accessLifetime / time.Second), "refresh_seconds": int(m.refreshLifetime / time.Second)}
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)

	case post && path == "/default-user":
		m.mu.Lock()
		u := m.users[strings.ToLower(str("login"))]
		if u != nil {
			m.defaultUser = strings.ToLower(u.Login)
		}
		m.mu.Unlock()
		if u == nil {
			apiError(w, http.StatusNotFound, "no user "+str("login"))
			return
		}
		writeJSON(w, http.StatusOK, map[string]string{"default_user": u.Login})
	case post && path == "/membership":
		member, _ := body["member"].(bool)
		m.mu.Lock()
		u := m.users[strings.ToLower(str("login"))]
		if u != nil {
			u.Member = member
		}
		m.mu.Unlock()
		if u == nil {
			apiError(w, http.StatusNotFound, "no user "+str("login"))
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"login": u.Login, "member": member})
	case post && path == "/access":
		perm, err := parsePermission(str("permission"))
		if err != nil {
			apiError(w, http.StatusBadRequest, err.Error())
			return
		}
		m.mu.Lock()
		repo := m.repos[strings.ToLower(str("repository"))]
		u := m.users[strings.ToLower(str("login"))]
		if repo != nil && u != nil {
			repo.Access[strings.ToLower(u.Login)] = perm
		}
		m.mu.Unlock()
		if repo == nil || u == nil {
			apiError(w, http.StatusNotFound, "no repository or user")
			return
		}
		writeJSON(w, http.StatusOK, map[string]string{"repository": repo.FullName(), "login": u.Login, "permission": perm.String()})
	case post && path == "/rename":
		name := str("name")
		if name == "" || strings.Contains(name, "/") {
			apiError(w, http.StatusBadRequest, "name must be the new name, without the owner")
			return
		}
		m.mu.Lock()
		from := strings.ToLower(str("repository"))
		repo := m.repos[from]
		var to string
		taken := false
		if repo != nil {
			to = strings.ToLower(repo.Owner + "/" + name)
			taken = to != from && m.repos[to] != nil
			if !taken {
				delete(m.repos, from)
				repo.Name = name
				m.repos[to] = repo
			}
		}
		m.mu.Unlock()
		if repo == nil {
			apiError(w, http.StatusNotFound, "no repository "+str("repository"))
			return
		}
		if taken {
			apiError(w, http.StatusUnprocessableEntity, "a repository of that name exists")
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"repository": repo.FullName(), "id": repo.ID})
	case post && path == "/issue":
		number, _ := body["number"].(float64)
		state := str("state")
		if state != "open" && state != "closed" {
			apiError(w, http.StatusBadRequest, "state must be open or closed")
			return
		}
		m.mu.Lock()
		var issue *Issue
		if repo := m.repos[strings.ToLower(str("repository"))]; repo != nil {
			issue = repo.Issues[int(number)]
		}
		if issue != nil {
			issue.State = state
		}
		m.mu.Unlock()
		if issue == nil {
			apiError(w, http.StatusNotFound, "no such issue")
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"number": issue.Number, "state": state})
	case get && strings.HasPrefix(path, "/refs/"):
		m.mu.Lock()
		repo := m.repos[strings.ToLower(strings.TrimPrefix(path, "/refs/"))]
		m.mu.Unlock()
		if repo == nil {
			apiError(w, http.StatusNotFound, "no repository")
			return
		}
		refs, err := m.refs(repo)
		if err != nil {
			apiError(w, http.StatusInternalServerError, err.Error())
			return
		}
		writeJSON(w, http.StatusOK, refs)
	case get && strings.HasPrefix(path, "/file/"):
		m.mu.Lock()
		owner, rest, _ := strings.Cut(strings.TrimPrefix(path, "/file/"), "/")
		name, file, _ := strings.Cut(rest, "/")
		repo := m.repos[strings.ToLower(owner+"/"+name)]
		m.mu.Unlock()
		if repo == nil {
			apiError(w, http.StatusNotFound, "no repository")
			return
		}
		data, _, ok := m.fileAt(repo, r.URL.Query().Get("ref"), file)
		if !ok {
			apiError(w, http.StatusNotFound, "no such file at that ref")
			return
		}
		_, _ = w.Write(data)
	case get && path == "/ca.pem":
		if m.caPEM == nil {
			apiError(w, http.StatusNotFound, "this mock serves no TLS")
			return
		}
		w.Header().Set("Content-Type", "application/x-pem-file")
		_, _ = w.Write(m.caPEM)
	default:
		apiError(w, http.StatusNotFound, "no control endpoint "+r.Method+" /_mock"+path)
	}
}
