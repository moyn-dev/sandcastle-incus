package kitchenmock

import (
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"time"
)

// Seed is what the mock knows at start and after a reset: one organization, its people, and
// its repositories with branches, files, issues and pull requests.
type Seed struct {
	Organization string     `json:"organization"`
	DefaultUser  string     `json:"default_user,omitempty"`
	OAuth        SeedOAuth  `json:"oauth"`
	Users        []SeedUser `json:"users"`
	Repositories []SeedRepo `json:"repositories"`
	Model        SeedModel  `json:"model"`
	Brain        SeedBrain  `json:"brain"`
}

// SeedOAuth is the GitHub App whose web flow the Kitchen signs in with. An empty client ID
// accepts any client.
type SeedOAuth struct {
	ClientID               string `json:"client_id,omitempty"`
	ClientSecret           string `json:"client_secret,omitempty"`
	AccessLifetimeSeconds  int    `json:"access_lifetime_seconds,omitempty"`
	RefreshLifetimeSeconds int    `json:"refresh_lifetime_seconds,omitempty"`
}

type SeedUser struct {
	Login string `json:"login"`
	Name  string `json:"name,omitempty"`
	Email string `json:"email,omitempty"`
	// Member is active membership of the organization.
	Member bool `json:"member"`
	// Tokens are fixed tokens that never expire, for a runner that skips the OAuth flow.
	Tokens []string `json:"tokens,omitempty"`
}

type SeedRepo struct {
	FullName string `json:"full_name"`
	// CreatedAt is when GitHub says the repository was created, in RFC 3339. Empty is DefaultRepoCreatedAt.
	CreatedAt     string            `json:"created_at,omitempty"`
	Private       *bool             `json:"private,omitempty"`
	DefaultBranch string            `json:"default_branch,omitempty"`
	Branches      []SeedBranch      `json:"branches"`
	Access        map[string]string `json:"access"`
	Issues        []SeedIssue       `json:"issues,omitempty"`
	// ForkOf names the repository this one is a fork of, as owner/name: GitHub then answers fork: true with
	// it as parent and source (#458). Empty is no fork.
	ForkOf string `json:"fork_of,omitempty"`
	// Empty is a repository with no commit, as GitHub makes one without a README (#613, Keep this):
	// it has no branches, `git/matching-refs` answers 409, and a push makes its first refs.
	Empty bool `json:"empty,omitempty"`
}

// SeedBranch is one commit on top of From (the default branch when empty) that writes Files.
// The first branch is the root commit.
type SeedBranch struct {
	Name  string            `json:"name"`
	From  string            `json:"from,omitempty"`
	Files map[string]string `json:"files"`
	TreeChange
}

// TreeChange is what a commit writes beside Files: bytes that are no JSON string, and modes other than 100644.
type TreeChange struct {
	// Binary is a file's content in base64, for bytes a JSON string cannot hold.
	Binary map[string]string `json:"binary,omitempty"`
	// Modes is a path's Git mode: 100755, 120000 (the content is the link's target) or 160000 (the content is the
	// submodule's commit). Every other path is 100644.
	Modes map[string]string `json:"modes,omitempty"`
}

// SeedIssue is an issue, or a pull request when Pull is set. They share one number space.
type SeedIssue struct {
	Number int       `json:"number"`
	Title  string    `json:"title"`
	Body   string    `json:"body,omitempty"`
	State  string    `json:"state,omitempty"`
	Author string    `json:"author,omitempty"`
	Pull   *SeedPull `json:"pull,omitempty"`
}

type SeedPull struct {
	Head string `json:"head"`
	Base string `json:"base,omitempty"`
	// HeadRepository names a fork the head branch lives in. Empty is the repository itself.
	HeadRepository string `json:"head_repository,omitempty"`
}

type SeedModel struct {
	Reply  string `json:"reply,omitempty"`
	APIKey string `json:"api_key,omitempty"`
}

type SeedBrain struct {
	Token string `json:"token,omitempty"`
}

// DefaultSeed is the seed of a mock started without one.
func DefaultSeed() Seed {
	return Seed{
		Organization: "acme",
		DefaultUser:  "alice",
		OAuth:        SeedOAuth{ClientID: "Iv1.kitchenmock", ClientSecret: "kitchenmock-secret"},
		Users: []SeedUser{
			{Login: "alice", Name: "Alice Example", Email: "alice@example.com", Member: true},
			{Login: "bob", Name: "Bob Example", Email: "bob@example.com", Member: true},
			{Login: "mallory", Name: "Mallory Example", Email: "mallory@example.com"},
		},
		Repositories: []SeedRepo{{
			FullName:      "acme/widgets",
			DefaultBranch: "main",
			Branches: []SeedBranch{
				{Name: "main", Files: map[string]string{
					"README.md":          "# widgets\n",
					"kitchen-setup.toml": "[features]\n",
				}},
				{Name: "feature/better", Files: map[string]string{"better.txt": "better\n"}},
			},
			Access: map[string]string{"alice": "admin", "bob": "read"},
			Issues: []SeedIssue{
				{Number: 1, Title: "Make the widgets shine", Body: "They are dull.", Author: "alice"},
				{Number: 2, Title: "Better widgets", Author: "alice", Pull: &SeedPull{Head: "feature/better"}},
				// 3 is launched by `sc c` alone (step ct-c), so its Box has no job before. 4 is spare: a
				// test launches onto a Machine made by hand under its Box name.
				{Number: 3, Title: "A Box that sc c launches", Author: "alice"},
				{Number: 4, Title: "A Box on a Machine made by hand", Author: "alice"},
			},
		}},
		Model: SeedModel{Reply: "The mock model read the sessions. The box did its work."},
	}
}

// LoadSeed reads a seed file. An empty path is the default seed.
func LoadSeed(path string) (Seed, error) {
	if path == "" {
		return DefaultSeed(), nil
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return Seed{}, err
	}
	var seed Seed
	decoder := json.NewDecoder(strings.NewReader(string(data)))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&seed); err != nil {
		return Seed{}, fmt.Errorf("seed %s: %w", path, err)
	}
	return seed, seed.validate()
}

func (s Seed) validate() error {
	if s.Organization == "" {
		return fmt.Errorf("seed: organization is required")
	}
	logins := map[string]bool{}
	for _, user := range s.Users {
		if user.Login == "" {
			return fmt.Errorf("seed: a user has no login")
		}
		logins[strings.ToLower(user.Login)] = true
	}
	if s.DefaultUser != "" && !logins[strings.ToLower(s.DefaultUser)] {
		return fmt.Errorf("seed: default_user %q is not a user", s.DefaultUser)
	}
	for _, repo := range s.Repositories {
		owner, name, ok := strings.Cut(repo.FullName, "/")
		if !ok || owner == "" || name == "" || strings.Contains(name, "/") {
			return fmt.Errorf("seed: %q is not owner/name", repo.FullName)
		}
		if _, err := time.Parse(time.RFC3339, repo.CreatedAt); repo.CreatedAt != "" && err != nil {
			return fmt.Errorf("seed: %s: created_at %q is not an RFC 3339 time", repo.FullName, repo.CreatedAt)
		}
		if parent, child, ok := strings.Cut(repo.ForkOf, "/"); repo.ForkOf != "" && (!ok || parent == "" || child == "" || strings.Contains(child, "/")) {
			return fmt.Errorf("seed: %s: fork_of %q is not owner/name", repo.FullName, repo.ForkOf)
		}
		if repo.Empty != (len(repo.Branches) == 0) {
			return fmt.Errorf("seed: %s must have branches, or be empty and have none", repo.FullName)
		}
		for login, permission := range repo.Access {
			if !logins[strings.ToLower(login)] {
				return fmt.Errorf("seed: %s grants %q, who is not a user", repo.FullName, login)
			}
			if _, err := parsePermission(permission); err != nil {
				return fmt.Errorf("seed: %s: %w", repo.FullName, err)
			}
		}
	}
	return nil
}

// DefaultRepoCreatedAt is the created_at of a seeded repository that names none: long before any
// test sets a secret, so the Kitchen takes the repository to be older than its secrets (#325).
const DefaultRepoCreatedAt = "2020-01-01T00:00:00Z"

func (sr SeedRepo) created() time.Time {
	at := sr.CreatedAt
	if at == "" {
		at = DefaultRepoCreatedAt
	}
	t, _ := time.Parse(time.RFC3339, at)
	return t
}
