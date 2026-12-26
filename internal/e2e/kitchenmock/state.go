package kitchenmock

import (
	"crypto/rand"
	"crypto/rsa"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"sync"
	"time"
)

// Permission is what a person may do with a repository, from least to most.
type Permission int

const (
	PermNone Permission = iota
	PermRead
	PermWrite
	PermAdmin
)

func parsePermission(s string) (Permission, error) {
	switch strings.ToLower(s) {
	case "", "none":
		return PermNone, nil
	case "read", "pull":
		return PermRead, nil
	case "write", "push":
		return PermWrite, nil
	case "admin":
		return PermAdmin, nil
	}
	return PermNone, fmt.Errorf("%q is not none, read, write or admin", s)
}

func (p Permission) String() string {
	return [...]string{"none", "read", "write", "admin"}[p]
}

type User struct {
	Login  string
	ID     int64
	Name   string
	Email  string
	Member bool
}

type Repo struct {
	Owner         string
	Name          string
	ID            int64
	CreatedAt     time.Time
	DefaultBranch string
	Private       bool
	ForkOf        string                // owner/name of the parent, or empty
	Access        map[string]Permission // by lower-case login
	Issues        map[int]*Issue
	dir           string
}

func (r *Repo) FullName() string { return r.Owner + "/" + r.Name }

type Issue struct {
	Number int
	ID     int64
	Title  string
	Body   string
	State  string
	Author string
	Pull   *SeedPull
}

type tokenKind string

const (
	tokenUser         tokenKind = "user"
	tokenRefresh      tokenKind = "refresh"
	tokenInstallation tokenKind = "installation"
	tokenFixed        tokenKind = "fixed"
)

// Token is every credential the mock issued. A user token and its refresh token name each other.
type Token struct {
	Value          string    `json:"token"`
	Kind           tokenKind `json:"kind"`
	Login          string    `json:"login,omitempty"`
	InstallationID int64     `json:"installation_id,omitempty"`
	// Repositories and Permissions narrow an installation token: lower-case full names, none for
	// every repository of the installation.
	Repositories []string          `json:"repositories,omitempty"`
	Permissions  map[string]string `json:"permissions,omitempty"`
	ClientID     string            `json:"client_id,omitempty"`
	Expires      time.Time         `json:"expires_at"`
	Revoked      bool              `json:"revoked"`
	Partner      string            `json:"-"`
}

func (t *Token) live(now time.Time) bool {
	return !t.Revoked && (t.Expires.IsZero() || now.Before(t.Expires))
}

type authCode struct {
	clientID    string
	redirectURI string
	challenge   string
	method      string
	login       string
	expires     time.Time
}

// App is a GitHub App made through the manifest flow.
type App struct {
	ID            int64          `json:"id"`
	Slug          string         `json:"slug"`
	Name          string         `json:"name"`
	Owner         string         `json:"owner"`
	ClientID      string         `json:"client_id"`
	ClientSecret  string         `json:"client_secret"`
	WebhookSecret string         `json:"webhook_secret"`
	WebhookURL    string         `json:"webhook_url"`
	Permissions   map[string]any `json:"permissions"`
	Events        []string       `json:"events"`
	key           *rsa.PrivateKey
}

type Installation struct {
	ID      int64  `json:"id"`
	AppID   int64  `json:"app_id"`
	Account string `json:"account"`
	// Type is GitHub's account.type: "Organization" for the seed's organization, "User" for a
	// person's account.
	Type string `json:"type"`
	// Permissions the installation granted; nil grants the App's own.
	Permissions map[string]any `json:"permissions,omitempty"`
}

// granted is what the installation granted: its own permissions, else the App's.
func (i *Installation) granted(app *App) map[string]any {
	if i.Permissions != nil {
		return i.Permissions
	}
	return app.Permissions
}

type manifestCode struct {
	app     *App
	expires time.Time
}

// RequestRecord is one request in the log the test reads.
type RequestRecord struct {
	Seq    int       `json:"seq"`
	Time   time.Time `json:"time"`
	Method string    `json:"method"`
	Path   string    `json:"path"`
	Query  string    `json:"query,omitempty"`
	Status int       `json:"status"`
	Who    string    `json:"who,omitempty"`
	Kind   string    `json:"kind"`
	Detail string    `json:"detail,omitempty"`
}

type RefUpdate struct {
	Ref string `json:"ref"`
	Old string `json:"old"`
	New string `json:"new"`
}

type Push struct {
	Time    time.Time   `json:"time"`
	Repo    string      `json:"repository"`
	Who     string      `json:"who"`
	Updates []RefUpdate `json:"updates"`
}

type Page struct {
	Time      time.Time      `json:"time"`
	Slug      string         `json:"slug"`
	Content   string         `json:"content"`
	Arguments map[string]any `json:"arguments"`
}

type Delivery struct {
	Time      time.Time `json:"time"`
	ID        string    `json:"id"`
	App       string    `json:"app"`
	URL       string    `json:"url"`
	Event     string    `json:"event"`
	Action    string    `json:"action"`
	Signature string    `json:"signature"`
	BadlySent bool      `json:"badly_signed"`
	Status    int       `json:"status"`
	Error     string    `json:"error,omitempty"`
}

type ModelCall struct {
	Time   time.Time `json:"time"`
	Path   string    `json:"path"`
	Model  string    `json:"model"`
	Stream bool      `json:"stream"`
	Prompt string    `json:"prompt"`
}

// Config is how a mock starts.
type Config struct {
	Seed Seed
	// DataDir holds the bare repositories. Required.
	DataDir string
	// Git is the git binary; empty finds it on PATH.
	Git string
	// WebhookClient sends webhooks; nil is http.DefaultClient.
	WebhookClient *http.Client
	// Now is the clock; nil is time.Now.
	Now func() time.Time
}

// Mock is one fake GitHub, model provider and brain.
type Mock struct {
	cfg   Config
	git   string
	repo  string // directory of bare repositories
	caPEM []byte

	mu            sync.Mutex
	seed          Seed
	nextID        int64
	defaultUser   string
	users         map[string]*User
	repos         map[string]*Repo
	tokens        map[string]*Token
	codes         map[string]*authCode
	apps          map[int64]*App
	installations map[int64]*Installation
	manifestCodes map[string]*manifestCode
	mcpSessions   map[string]bool
	// brainFail and modelFail are the HTTP status every brain or model request gets; 0 answers as usual.
	brainFail, modelFail int
	accessLifetime       time.Duration
	refreshLifetime      time.Duration

	requests   []RequestRecord
	pushes     []Push
	pages      []Page
	deliveries []Delivery
	modelCalls []ModelCall
	// armed are commits that land before the first tree or blob request, landed those that did, and
	// objectAnswers how an object answers by its ID instead of as Git has it (objects.go).
	armed         []commitChange
	landed        []map[string]string
	objectAnswers map[string]objectAnswer

	gitMu sync.Mutex
}

func New(cfg Config) (*Mock, error) {
	if cfg.DataDir == "" {
		return nil, fmt.Errorf("kitchenmock: DataDir is required")
	}
	if cfg.Now == nil {
		cfg.Now = time.Now
	}
	if cfg.WebhookClient == nil {
		cfg.WebhookClient = http.DefaultClient
	}
	git := cfg.Git
	if git == "" {
		git = "git"
	}
	m := &Mock{cfg: cfg, git: git, repo: filepath.Join(cfg.DataDir, "repositories")}
	if err := m.Reset(cfg.Seed); err != nil {
		return nil, err
	}
	return m, nil
}

// Reset forgets everything since the start and builds the seed's repositories again.
func (m *Mock) Reset(seed Seed) error {
	if err := seed.validate(); err != nil {
		return err
	}
	m.gitMu.Lock()
	defer m.gitMu.Unlock()
	if err := os.RemoveAll(m.repo); err != nil {
		return err
	}

	m.mu.Lock()
	defer m.mu.Unlock()
	m.seed = seed
	m.nextID = 1000
	m.defaultUser = strings.ToLower(seed.DefaultUser)
	m.users = map[string]*User{}
	m.repos = map[string]*Repo{}
	m.tokens = map[string]*Token{}
	m.codes = map[string]*authCode{}
	m.apps = map[int64]*App{}
	m.installations = map[int64]*Installation{}
	m.manifestCodes = map[string]*manifestCode{}
	m.mcpSessions = map[string]bool{}
	m.brainFail, m.modelFail = 0, 0
	m.requests, m.pushes, m.pages, m.deliveries, m.modelCalls = nil, nil, nil, nil, nil
	m.armed, m.landed, m.objectAnswers = nil, nil, map[string]objectAnswer{}
	m.accessLifetime = 8 * time.Hour
	m.refreshLifetime = 184 * 24 * time.Hour
	if seed.OAuth.AccessLifetimeSeconds > 0 {
		m.accessLifetime = time.Duration(seed.OAuth.AccessLifetimeSeconds) * time.Second
	}
	if seed.OAuth.RefreshLifetimeSeconds > 0 {
		m.refreshLifetime = time.Duration(seed.OAuth.RefreshLifetimeSeconds) * time.Second
	}

	for _, su := range seed.Users {
		u := &User{Login: su.Login, ID: m.id(), Name: su.Name, Email: su.Email, Member: su.Member}
		if u.Email == "" {
			u.Email = su.Login + "@example.com"
		}
		m.users[strings.ToLower(su.Login)] = u
		for _, value := range su.Tokens {
			m.tokens[value] = &Token{Value: value, Kind: tokenFixed, Login: su.Login}
		}
	}
	for _, sr := range seed.Repositories {
		owner, name, _ := strings.Cut(sr.FullName, "/")
		r := &Repo{
			Owner: owner, Name: name, ID: m.id(), CreatedAt: sr.created(),
			DefaultBranch: sr.DefaultBranch,
			Private:       sr.Private == nil || *sr.Private,
			ForkOf:        sr.ForkOf,
			Access:        map[string]Permission{},
			Issues:        map[int]*Issue{},
			dir:           filepath.Join(m.repo, strings.ToLower(owner), strings.ToLower(name)+".git"),
		}
		if r.DefaultBranch == "" && sr.Empty {
			r.DefaultBranch = "main"
		} else if r.DefaultBranch == "" {
			r.DefaultBranch = sr.Branches[0].Name
		}
		for login, p := range sr.Access {
			r.Access[strings.ToLower(login)], _ = parsePermission(p)
		}
		for _, si := range sr.Issues {
			state := si.State
			if state == "" {
				state = "open"
			}
			author := si.Author
			if author == "" {
				author = seed.DefaultUser
			}
			r.Issues[si.Number] = &Issue{Number: si.Number, ID: m.id(), Title: si.Title, Body: si.Body, State: state, Author: author, Pull: si.Pull}
		}
		if err := m.buildRepo(r, sr); err != nil {
			return fmt.Errorf("seed %s: %w", sr.FullName, err)
		}
		m.repos[strings.ToLower(sr.FullName)] = r
	}
	return nil
}

func (m *Mock) id() int64 {
	m.nextID++
	return m.nextID
}

func (m *Mock) now() time.Time { return m.cfg.Now() }

const alnum = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"

func random(n int) string {
	b := make([]byte, n)
	if _, err := rand.Read(b); err != nil {
		panic(err)
	}
	for i := range b {
		b[i] = alnum[int(b[i])%len(alnum)]
	}
	return string(b)
}

// issueUserTokens issues a user token and its refresh token. Callers hold mu.
func (m *Mock) issueUserTokens(login, clientID string) (*Token, *Token) {
	now := m.now()
	access := &Token{Value: "ghu_" + random(36), Kind: tokenUser, Login: login, ClientID: clientID, Expires: now.Add(m.accessLifetime)}
	refresh := &Token{Value: "ghr_" + random(76), Kind: tokenRefresh, Login: login, ClientID: clientID, Expires: now.Add(m.refreshLifetime)}
	access.Partner, refresh.Partner = refresh.Value, access.Value
	m.tokens[access.Value], m.tokens[refresh.Value] = access, refresh
	return access, refresh
}

// principal is who a request speaks for: a person, or a GitHub App installation.
type principal struct {
	user         *User
	installation *Installation
	token        *Token
}

func (p *principal) name() string {
	switch {
	case p == nil:
		return ""
	case p.user != nil:
		return p.user.Login
	case p.installation != nil:
		return fmt.Sprintf("installation:%d", p.installation.ID)
	}
	return ""
}

// permission is what p may do with r. Callers hold mu.
func (m *Mock) permission(p *principal, r *Repo) Permission {
	base := PermNone
	if !r.Private {
		base = PermRead
	}
	switch {
	case p == nil:
		return base
	case p.user != nil:
		return max(base, r.Access[strings.ToLower(p.user.Login)])
	case p.installation != nil && strings.EqualFold(p.installation.Account, r.Owner):
		if p.token != nil && len(p.token.Repositories) > 0 && !slices.Contains(p.token.Repositories, strings.ToLower(r.FullName())) {
			return base
		}
		contents := ""
		if app := m.apps[p.installation.AppID]; app != nil {
			contents, _ = app.Permissions["contents"].(string)
		}
		if p.token != nil && p.token.Permissions != nil {
			contents = p.token.Permissions["contents"]
		}
		switch contents {
		case "write":
			return PermWrite
		case "read":
			return PermRead
		}
		return base
	}
	return base
}

func (m *Mock) sortedRepos() []*Repo {
	out := make([]*Repo, 0, len(m.repos))
	for _, r := range m.repos {
		out = append(out, r)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].FullName() < out[j].FullName() })
	return out
}
