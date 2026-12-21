package kitchenmock

import (
	"bytes"
	"crypto"
	"crypto/hmac"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha1"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// manifest is the part of a GitHub App manifest the mock reads.
type manifest struct {
	Name           string `json:"name"`
	URL            string `json:"url"`
	RedirectURL    string `json:"redirect_url"`
	HookAttributes struct {
		URL    string `json:"url"`
		Active *bool  `json:"active"`
	} `json:"hook_attributes"`
	DefaultPermissions map[string]any `json:"default_permissions"`
	DefaultEvents      []string       `json:"default_events"`
}

// newAppFromManifest is GitHub's "create GitHub App from manifest" page, approved at once: it
// makes the App, installs it on the organization, and sends the browser to the manifest's
// redirect_url with a code.
func (m *Mock) newAppFromManifest(w http.ResponseWriter, r *http.Request, info *requestInfo) {
	_ = r.ParseForm()
	raw := r.Form.Get("manifest")
	var mf manifest
	if err := json.Unmarshal([]byte(raw), &mf); err != nil || mf.Name == "" || mf.RedirectURL == "" {
		http.Error(w, "kitchen-mock: the form needs a manifest with name and redirect_url", http.StatusBadRequest)
		return
	}
	redirect, err := url.Parse(mf.RedirectURL)
	if err != nil || redirect.Scheme == "" {
		http.Error(w, "kitchen-mock: redirect_url must be an absolute URL", http.StatusBadRequest)
		return
	}
	key, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		http.Error(w, err.Error(), http.StatusInternalServerError)
		return
	}

	m.mu.Lock()
	owner := m.seed.Organization
	if !strings.HasPrefix(r.URL.Path, "/organizations/") {
		owner = m.defaultUser
	}
	app := &App{
		ID: m.id(), Name: mf.Name, Slug: slugOf(mf.Name), Owner: owner,
		ClientID: "Iv23" + random(16), ClientSecret: random(40), WebhookSecret: random(32),
		WebhookURL: mf.HookAttributes.URL, Permissions: mf.DefaultPermissions, Events: mf.DefaultEvents, key: key,
	}
	if app.Permissions == nil {
		app.Permissions = map[string]any{}
	}
	m.apps[app.ID] = app
	inst := &Installation{ID: m.id(), AppID: app.ID, Account: owner, Type: m.accountType(owner)}
	m.installations[inst.ID] = inst
	code := random(32)
	m.manifestCodes[code] = &manifestCode{app: app, expires: m.now().Add(time.Hour)}
	m.mu.Unlock()

	info.detail = "app " + app.Slug
	q := redirect.Query()
	q.Set("code", code)
	if state := r.URL.Query().Get("state"); state != "" {
		q.Set("state", state)
	}
	redirect.RawQuery = q.Encode()
	http.Redirect(w, r, redirect.String(), http.StatusFound)
}

// accountType is GitHub's account.type of a login: the seed's organization is one, every other
// account a person's. Call it with m.mu held.
func (m *Mock) accountType(login string) string {
	if strings.EqualFold(login, m.seed.Organization) {
		return "Organization"
	}
	return "User"
}

// install installs the App on account, as a person does at /apps/<slug>/installations/new, or
// changes what an installation there granted. nil permissions grant the App's own. Call it with
// m.mu held.
func (m *Mock) install(app *App, account string, permissions map[string]any) *Installation {
	for _, inst := range m.installations {
		if inst.AppID == app.ID && strings.EqualFold(inst.Account, account) {
			inst.Permissions = permissions
			return inst
		}
	}
	inst := &Installation{ID: m.id(), AppID: app.ID, Account: account, Type: m.accountType(account), Permissions: permissions}
	m.installations[inst.ID] = inst
	return inst
}

func slugOf(name string) string {
	var b strings.Builder
	for _, c := range strings.ToLower(name) {
		if (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') {
			b.WriteRune(c)
		} else if b.Len() > 0 && !strings.HasSuffix(b.String(), "-") {
			b.WriteByte('-')
		}
	}
	return strings.TrimSuffix(b.String(), "-")
}

func (m *Mock) manifestConversion(w http.ResponseWriter, r *http.Request, info *requestInfo, code string) {
	m.mu.Lock()
	mc := m.manifestCodes[code]
	delete(m.manifestCodes, code)
	m.mu.Unlock()
	if mc == nil || m.now().After(mc.expires) {
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	app := mc.app
	info.detail = "app " + app.Slug
	der := x509.MarshalPKCS1PrivateKey(app.key)
	base := baseURL(r)
	writeJSON(w, http.StatusCreated, map[string]any{
		"id": app.ID, "slug": app.Slug, "node_id": fmt.Sprintf("A_%d", app.ID), "name": app.Name,
		"owner":          map[string]any{"login": app.Owner, "type": "Organization"},
		"client_id":      app.ClientID,
		"client_secret":  app.ClientSecret,
		"webhook_secret": app.WebhookSecret,
		"pem":            string(pem.EncodeToMemory(&pem.Block{Type: "RSA PRIVATE KEY", Bytes: der})),
		"html_url":       base + "/apps/" + app.Slug,
		"permissions":    app.Permissions,
		"events":         app.Events,
		"created_at":     m.now().UTC().Format(time.RFC3339),
	})
}

// appAPI is /app/...: authenticated by a JWT the App signed with its private key.
func (m *Mock) appAPI(w http.ResponseWriter, r *http.Request, info *requestInfo, seg []string) {
	app, err := m.verifyJWT(r)
	if err != nil {
		info.detail = err.Error()
		apiError(w, http.StatusUnauthorized, "A JSON web token could not be decoded: "+err.Error())
		return
	}
	info.who = "app:" + app.Slug
	base := baseURL(r)
	switch {
	case r.Method == http.MethodGet && len(seg) == 0:
		writeJSON(w, http.StatusOK, map[string]any{"id": app.ID, "slug": app.Slug, "name": app.Name, "client_id": app.ClientID,
			"owner": map[string]any{"login": app.Owner}, "permissions": app.Permissions, "events": app.Events})
	case r.Method == http.MethodGet && len(seg) == 1 && seg[0] == "installations":
		m.mu.Lock()
		var out []any
		for _, inst := range m.installations {
			if inst.AppID == app.ID {
				out = append(out, installationJSON(inst, app, base))
			}
		}
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	case len(seg) >= 2 && seg[0] == "installations":
		id, _ := strconv.ParseInt(seg[1], 10, 64)
		m.mu.Lock()
		inst := m.installations[id]
		m.mu.Unlock()
		if inst == nil || inst.AppID != app.ID {
			apiError(w, http.StatusNotFound, "Not Found")
			return
		}
		switch {
		case r.Method == http.MethodGet && len(seg) == 2:
			writeJSON(w, http.StatusOK, installationJSON(inst, app, base))
		case r.Method == http.MethodPost && len(seg) == 3 && seg[2] == "access_tokens":
			m.installationToken(w, r, inst, app)
		default:
			apiError(w, http.StatusNotFound, "Not Found")
		}
	default:
		apiError(w, http.StatusNotFound, "Not Found")
	}
}

func installationJSON(inst *Installation, app *App, base string) map[string]any {
	return map[string]any{
		"id": inst.ID, "app_id": app.ID, "app_slug": app.Slug, "target_type": inst.Type,
		"account":              map[string]any{"login": inst.Account, "type": inst.Type},
		"access_tokens_url":    fmt.Sprintf("%s/api/v3/app/installations/%d/access_tokens", base, inst.ID),
		"repository_selection": "all", "permissions": inst.granted(app), "events": app.Events,
	}
}

// verifyJWT checks an RS256 JWT as GitHub does: issuer the App's ID or client ID, signed with
// the App's key, at most ten minutes long, and current.
func (m *Mock) verifyJWT(r *http.Request) (*App, error) {
	scheme, raw, _ := strings.Cut(r.Header.Get("Authorization"), " ")
	if !strings.EqualFold(scheme, "bearer") {
		return nil, errors.New("no bearer JWT")
	}
	parts := strings.Split(strings.TrimSpace(raw), ".")
	if len(parts) != 3 {
		return nil, errors.New("not a JWT")
	}
	var header struct {
		Alg string `json:"alg"`
	}
	var claims struct {
		Iss any   `json:"iss"`
		Iat int64 `json:"iat"`
		Exp int64 `json:"exp"`
	}
	if err := decodeSegment(parts[0], &header); err != nil || header.Alg != "RS256" {
		return nil, errors.New("the header is not RS256")
	}
	if err := decodeSegment(parts[1], &claims); err != nil {
		return nil, errors.New("the claims are not JSON")
	}
	issuer := fmt.Sprint(claims.Iss)
	if f, ok := claims.Iss.(float64); ok {
		issuer = strconv.FormatInt(int64(f), 10)
	}
	m.mu.Lock()
	var app *App
	for _, a := range m.apps {
		if itoa(a.ID) == issuer || a.ClientID == issuer {
			app = a
		}
	}
	m.mu.Unlock()
	if app == nil {
		return nil, fmt.Errorf("no App has the issuer %q", issuer)
	}
	sig, err := base64.RawURLEncoding.DecodeString(parts[2])
	if err != nil {
		return nil, errors.New("the signature is not base64url")
	}
	sum := sha256.Sum256([]byte(parts[0] + "." + parts[1]))
	if err := rsa.VerifyPKCS1v15(&app.key.PublicKey, crypto.SHA256, sum[:], sig); err != nil {
		return nil, errors.New("the signature does not match the App's key")
	}
	now := m.now().Unix()
	switch {
	case claims.Exp <= now:
		return nil, errors.New("'Expiration time' claim ('exp') is too far in the past")
	case claims.Iat > now+60:
		return nil, errors.New("'Issued at' claim ('iat') must be an Integer representing a time in the past")
	case claims.Exp-claims.Iat > 600:
		return nil, errors.New("'Expiration time' claim ('exp') is too far in the future")
	}
	return app, nil
}

func decodeSegment(s string, v any) error {
	b, err := base64.RawURLEncoding.DecodeString(s)
	if err != nil {
		return err
	}
	return json.Unmarshal(b, v)
}

// WebhookRequest asks the mock to deliver one event to an App's webhook URL.
type WebhookRequest struct {
	App         string `json:"app,omitempty"`
	Event       string `json:"event"`
	Action      string `json:"action"`
	Repository  string `json:"repository"`
	Number      int    `json:"number"`
	Sender      string `json:"sender,omitempty"`
	BadlySigned bool   `json:"badly_signed,omitempty"`
	// Repositories are the full names an installation event is about: the installation's on
	// `installation`, the added ones on `installation_repositories` (removed with the action `removed`).
	Repositories []string `json:"repositories,omitempty"`
}

func (m *Mock) sendWebhook(req WebhookRequest, base string) (Delivery, error) {
	m.mu.Lock()
	var app *App
	for _, a := range m.apps {
		if req.App == "" || a.Slug == req.App || itoa(a.ID) == req.App {
			app = a
		}
	}
	repo := m.repos[strings.ToLower(req.Repository)]
	var inst *Installation
	for _, i := range m.installations {
		if app != nil && i.AppID == app.ID {
			inst = i
		}
	}
	updated := m.now().UTC().Format(time.RFC3339)
	about := req.Event == "installation" || req.Event == "installation_repositories"
	var payload map[string]any
	switch {
	case about:
		named := []any{}
		for _, name := range req.Repositories {
			named = append(named, map[string]any{"full_name": name, "name": name[strings.LastIndex(name, "/")+1:]})
		}
		payload = map[string]any{"action": req.Action}
		if req.Event == "installation" {
			payload["repositories"] = named
		} else {
			added, removed := named, []any{}
			if req.Action == "removed" {
				added, removed = removed, added
			}
			payload["repositories_added"], payload["repositories_removed"] = added, removed
			payload["repository_selection"] = "selected"
		}
	case repo != nil && repo.Issues[req.Number] != nil:
		copied := *repo.Issues[req.Number]
		payload = map[string]any{"action": req.Action, "repository": m.repoJSON(repo, PermRead, base)}
		switch req.Event {
		case "pull_request":
			if copied.Pull != nil {
				pull := m.pullJSON(repo, &copied, base)
				pull["updated_at"] = updated
				payload["pull_request"] = pull
				payload["number"] = copied.Number
			}
		default:
			issue := m.issueJSON(repo, &copied, base)
			issue["updated_at"] = updated
			payload["issue"] = issue
		}
	}
	sender := req.Sender
	if sender == "" {
		sender = m.defaultUser
	}
	m.mu.Unlock()

	switch {
	case app == nil:
		return Delivery{}, fmt.Errorf("no App %q", req.App)
	case app.WebhookURL == "":
		return Delivery{}, fmt.Errorf("the App %s has no webhook URL", app.Slug)
	case about && inst == nil:
		return Delivery{}, fmt.Errorf("the App %s has no installation", app.Slug)
	case payload == nil:
		return Delivery{}, fmt.Errorf("no issue or pull request %s#%d", req.Repository, req.Number)
	case req.Event == "pull_request" && payload["pull_request"] == nil:
		return Delivery{}, fmt.Errorf("%s#%d is not a pull request", req.Repository, req.Number)
	}
	payload["sender"] = map[string]any{"login": sender}
	payload["organization"] = map[string]any{"login": app.Owner}
	switch {
	case about:
		selection := "all"
		if len(req.Repositories) > 0 {
			selection = "selected"
		}
		var suspended any
		if req.Action == "suspend" {
			suspended = updated
		}
		payload["installation"] = map[string]any{"id": inst.ID, "account": map[string]any{"login": inst.Account, "type": inst.Type},
			"repository_selection": selection, "permissions": inst.granted(app), "suspended_at": suspended}
	case inst != nil:
		payload["installation"] = map[string]any{"id": inst.ID, "node_id": fmt.Sprintf("MDIz_%d", inst.ID)}
	}
	body, _ := json.Marshal(payload)

	secret := app.WebhookSecret
	if req.BadlySigned {
		secret = "not-" + secret
	}
	mac := hmac.New(sha256.New, []byte(secret))
	mac.Write(body)
	sig256 := "sha256=" + hex.EncodeToString(mac.Sum(nil))
	mac1 := hmac.New(sha1.New, []byte(secret))
	mac1.Write(body)

	d := Delivery{Time: m.now(), ID: random(8) + "-" + random(4), App: app.Slug, URL: app.WebhookURL, Event: req.Event,
		Action: req.Action, Signature: sig256, BadlySent: req.BadlySigned}
	hr, _ := http.NewRequest(http.MethodPost, app.WebhookURL, bytes.NewReader(body))
	hr.Header.Set("Content-Type", "application/json")
	hr.Header.Set("User-Agent", "GitHub-Hookshot/kitchenmock")
	hr.Header.Set("X-GitHub-Event", req.Event)
	hr.Header.Set("X-GitHub-Delivery", d.ID)
	hr.Header.Set("X-GitHub-Hook-ID", "1")
	hr.Header.Set("X-GitHub-Hook-Installation-Target-Type", "integration")
	hr.Header.Set("X-GitHub-Hook-Installation-Target-ID", itoa(app.ID))
	hr.Header.Set("X-Hub-Signature-256", sig256)
	hr.Header.Set("X-Hub-Signature", "sha1="+hex.EncodeToString(mac1.Sum(nil)))
	resp, err := m.cfg.WebhookClient.Do(hr)
	if err != nil {
		d.Error = err.Error()
	} else {
		d.Status = resp.StatusCode
		resp.Body.Close()
	}
	m.mu.Lock()
	m.deliveries = append(m.deliveries, d)
	m.mu.Unlock()
	return d, nil
}

// installationToken mints an installation token as GitHub does: narrowed to the repositories
// (by name, of the installation's account, or by id) and the permissions the body asks for, and
// refused with 422 when it asks for a permission the App was not granted or a repository it
// cannot reach. The answer names the repositories of a narrowed token, as GitHub's does.
func (m *Mock) installationToken(w http.ResponseWriter, r *http.Request, inst *Installation, app *App) {
	var req struct {
		Repositories  []string          `json:"repositories"`
		RepositoryIDs []int64           `json:"repository_ids"`
		Permissions   map[string]string `json:"permissions"`
	}
	if r.ContentLength != 0 {
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			apiError(w, http.StatusBadRequest, "Problems parsing JSON")
			return
		}
	}
	granted := map[string]string{}
	for name, level := range inst.granted(app) {
		if s, ok := level.(string); ok {
			granted[name] = s
		}
	}
	// GitHub gives every App with a repository permission the metadata to read.
	if len(granted) > 0 && granted["metadata"] == "" {
		granted["metadata"] = "read"
	}
	permissions := granted
	if len(req.Permissions) > 0 {
		for name, level := range req.Permissions {
			if permissionRank(granted[name]) < permissionRank(level) {
				apiError(w, http.StatusUnprocessableEntity, "The permissions requested are not granted to this installation.")
				return
			}
		}
		permissions = req.Permissions
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	unreachable := func() {
		apiError(w, http.StatusUnprocessableEntity, "There is at least one repository that does not exist or is not accessible to the parent installation.")
	}
	var repositories []string
	var named []map[string]any
	for _, name := range req.Repositories {
		repo := m.repos[strings.ToLower(inst.Account+"/"+name)]
		if repo == nil {
			unreachable()
			return
		}
		repositories = append(repositories, strings.ToLower(repo.FullName()))
		named = append(named, map[string]any{"id": repo.ID, "name": repo.Name, "full_name": repo.FullName()})
	}
	for _, id := range req.RepositoryIDs {
		var repo *Repo
		for _, candidate := range m.repos {
			if candidate.ID == id && strings.EqualFold(candidate.Owner, inst.Account) {
				repo = candidate
			}
		}
		if repo == nil {
			unreachable()
			return
		}
		repositories = append(repositories, strings.ToLower(repo.FullName()))
		named = append(named, map[string]any{"id": repo.ID, "name": repo.Name, "full_name": repo.FullName()})
	}
	t := &Token{Value: statelessToken(app.ID), Kind: tokenInstallation, InstallationID: inst.ID, Expires: m.now().Add(time.Hour),
		Repositories: repositories, Permissions: permissions}
	m.tokens[t.Value] = t
	answer := map[string]any{
		"token": t.Value, "expires_at": t.Expires.UTC().Format(time.RFC3339),
		"permissions": permissions, "repository_selection": "all",
	}
	if len(repositories) > 0 {
		answer["repository_selection"] = "selected"
		answer["repositories"] = named
	}
	writeJSON(w, http.StatusCreated, answer)
}

// statelessToken makes an installation token in the format GitHub mints since 2026:
// ghs_<app id>_<JWT>, about 520 characters, with dots, and dashes and underscores from the
// JWT's base64url. The JWT is made up: the mock finds a token by its whole value.
func statelessToken(appID int64) string {
	part := func(n int) string {
		b := make([]byte, n)
		if _, err := rand.Read(b); err != nil {
			panic(err)
		}
		return base64.RawURLEncoding.EncodeToString(b)
	}
	return fmt.Sprintf("ghs_%d_%s.%s.%s", appID, part(27), part(96), part(256))
}

func permissionRank(level string) int {
	switch level {
	case "read":
		return 1
	case "write":
		return 2
	case "admin":
		return 3
	}
	return 0
}
