package kitchenmock

import (
	"encoding/base64"
	"fmt"
	"net/http"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"
)

func itoa(n int64) string { return strconv.FormatInt(n, 10) }

// api answers GitHub's REST API. path has no /api/v3 prefix.
func (m *Mock) api(w http.ResponseWriter, r *http.Request, info *requestInfo, path string) {
	seg := strings.Split(strings.Trim(path, "/"), "/")
	is := func(method string, pattern ...string) bool {
		if r.Method != method && !(method == http.MethodGet && r.Method == http.MethodHead) {
			return false
		}
		if len(seg) != len(pattern) {
			return false
		}
		for i, p := range pattern {
			if p != "*" && p != seg[i] {
				return false
			}
		}
		return true
	}

	// The GitHub App's own endpoints authenticate with a JWT or nothing.
	switch {
	case is(http.MethodPost, "app-manifests", "*", "conversions"):
		m.manifestConversion(w, r, info, seg[1])
		return
	case len(seg) >= 1 && seg[0] == "app":
		m.appAPI(w, r, info, seg[1:])
		return
	}

	p, err := m.principalOf(r)
	info.who = p.name()
	if err != nil {
		apiError(w, http.StatusUnauthorized, "Bad credentials")
		return
	}
	requireUser := func() bool {
		if p != nil && p.installation != nil {
			// What GitHub answers an installation token on a person's endpoint.
			apiError(w, http.StatusForbidden, "Resource not accessible by integration")
			return false
		}
		if p == nil || p.user == nil {
			apiError(w, http.StatusUnauthorized, "Requires authentication")
			return false
		}
		return true
	}
	base := baseURL(r)

	switch {
	case is(http.MethodGet, ""):
		writeJSON(w, http.StatusOK, map[string]string{"current_user_url": base + "/api/v3/user"})
	case is(http.MethodGet, "meta"):
		writeJSON(w, http.StatusOK, map[string]any{"verifiable_password_authentication": false, "installed_version": "3.15.0"})
	case is(http.MethodGet, "user"):
		if requireUser() {
			m.mu.Lock()
			body := userJSON(p.user, base, true)
			m.mu.Unlock()
			writeJSON(w, http.StatusOK, body)
		}
	case is(http.MethodGet, "user", "emails"):
		if requireUser() {
			writeJSON(w, http.StatusOK, []map[string]any{{"email": p.user.Email, "primary": true, "verified": true, "visibility": "private"}})
		}
	case is(http.MethodGet, "user", "*"):
		// An account by its id: how the Kitchen learns the login of a person who renamed it.
		id, _ := strconv.ParseInt(seg[1], 10, 64)
		m.mu.Lock()
		var found map[string]any
		for _, u := range m.users {
			if int64(u.ID) == id {
				found = userJSON(u, base, false)
			}
		}
		m.mu.Unlock()
		if found == nil {
			apiError(w, http.StatusNotFound, "Not Found")
			return
		}
		writeJSON(w, http.StatusOK, found)
	case is(http.MethodGet, "users", "*"):
		m.mu.Lock()
		u := m.users[strings.ToLower(seg[1])]
		org := strings.EqualFold(seg[1], m.seed.Organization)
		m.mu.Unlock()
		// GitHub answers /users/{login} for an organization too, with type Organization.
		if org {
			writeJSON(w, http.StatusOK, map[string]any{"login": m.seed.Organization, "type": "Organization",
				"html_url": base + "/" + m.seed.Organization})
			return
		}
		if u == nil {
			apiError(w, http.StatusNotFound, "Not Found")
			return
		}
		writeJSON(w, http.StatusOK, userJSON(u, base, false))
	case is(http.MethodGet, "user", "memberships", "orgs", "*"):
		if !requireUser() {
			return
		}
		m.mu.Lock()
		member := strings.EqualFold(seg[3], m.seed.Organization) && m.users[strings.ToLower(p.user.Login)].Member
		org := m.seed.Organization
		m.mu.Unlock()
		if !member {
			apiError(w, http.StatusNotFound, "Not Found")
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"state": "active", "role": "member", "url": base + "/api/v3/orgs/" + org + "/memberships/" + p.user.Login,
			"organization": map[string]any{"login": org, "id": 1, "type": "Organization"},
			"user":         map[string]any{"login": p.user.Login, "id": p.user.ID},
		})
	case is(http.MethodGet, "orgs", "*", "members", "*"):
		m.mu.Lock()
		u := m.users[strings.ToLower(seg[3])]
		member := u != nil && u.Member && strings.EqualFold(seg[1], m.seed.Organization)
		m.mu.Unlock()
		if member {
			w.WriteHeader(http.StatusNoContent)
		} else {
			w.WriteHeader(http.StatusNotFound)
		}
	case is(http.MethodGet, "orgs", "*", "memberships", "*"):
		// What the Kitchen asks with its App's installation token about a person who is not
		// there. GitHub answers it to the organization's own installation and to its members.
		m.mu.Lock()
		u := m.users[strings.ToLower(seg[3])]
		ours := strings.EqualFold(seg[1], m.seed.Organization)
		asker := p != nil && ((p.installation != nil && strings.EqualFold(p.installation.Account, seg[1])) ||
			(p.user != nil && m.users[strings.ToLower(p.user.Login)].Member))
		member := u != nil && u.Member && ours
		var body map[string]any
		if member {
			body = map[string]any{
				"state": "active", "role": "member",
				"organization": map[string]any{"login": m.seed.Organization, "id": 1, "type": "Organization"},
				"user":         map[string]any{"login": u.Login, "id": u.ID},
			}
		}
		m.mu.Unlock()
		switch {
		case !asker:
			apiError(w, http.StatusForbidden, "Resource not accessible by integration")
		case !member:
			apiError(w, http.StatusNotFound, "Not Found")
		default:
			writeJSON(w, http.StatusOK, body)
		}
	case is(http.MethodGet, "repositories", "*"):
		m.repositoryByID(w, r, info, p, base, seg[1])
	case is(http.MethodGet, "installation", "repositories"):
		m.installationRepositories(w, r, p, base)
	case len(seg) >= 3 && seg[0] == "repos":
		m.repoAPI(w, r, info, p, base, seg[1], seg[2], seg[3:], is)
	default:
		info.detail = "not served"
		apiError(w, http.StatusNotFound, "Not Found")
	}
}

func (m *Mock) repoAPI(w http.ResponseWriter, r *http.Request, info *requestInfo, p *principal, base, owner, name string, rest []string, is func(string, ...string) bool) {
	m.mu.Lock()
	repo := m.repos[strings.ToLower(owner+"/"+name)]
	var perm Permission
	if repo != nil {
		perm = m.permission(p, repo)
	}
	m.mu.Unlock()
	if repo != nil && r.Method == http.MethodGet && len(rest) == 3 && rest[0] == "collaborators" && rest[2] == "permission" {
		m.collaboratorPermission(w, p, repo, rest[1])
		return
	}
	if repo == nil || perm < PermRead {
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	rel := func(pattern ...string) bool { return is(r.Method, append([]string{"repos", "*", "*"}, pattern...)...) }
	sub := strings.Join(rest, "/")
	switch {
	case r.Method == http.MethodGet && len(rest) == 0:
		writeJSON(w, http.StatusOK, m.repoJSON(repo, perm, base))
	case r.Method == http.MethodGet && rel("issues", "*"):
		m.issueAPI(w, repo, base, rest[1], false)
	case r.Method == http.MethodGet && rel("pulls", "*"):
		m.issueAPI(w, repo, base, rest[1], true)
	case r.Method == http.MethodPatch && rel("issues", "*"):
		if perm < PermWrite {
			apiError(w, http.StatusForbidden, "Must have push access to update this issue.")
			return
		}
		form := readForm(r)
		n, _ := strconv.Atoi(rest[1])
		m.mu.Lock()
		issue := repo.Issues[n]
		if issue != nil && (form["state"] == "open" || form["state"] == "closed") {
			issue.State = form["state"]
		}
		m.mu.Unlock()
		m.issueAPI(w, repo, base, rest[1], false)
	case r.Method == http.MethodGet && len(rest) >= 1 && rest[0] == "contents":
		m.contents(w, r, repo, base, strings.TrimPrefix(sub, "contents"))
	case r.Method == http.MethodGet && rel("branches", "*"):
		sha := m.branchSHA(repo, rest[1])
		if sha == "" {
			apiError(w, http.StatusNotFound, "Branch not found")
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"name": rest[1], "commit": map[string]any{"sha": sha}, "protected": false})
	case r.Method == http.MethodGet && len(rest) == 3 && rest[0] == "git" && (rest[1] == "commits" || rest[1] == "trees" || rest[1] == "blobs"):
		m.gitObjects(w, r, info, repo, rest[1], rest[2])
	case r.Method == http.MethodGet && len(rest) == 3 && rest[0] == "git" && rest[1] == "matching-refs" && (rest[2] == "heads" || rest[2] == "tags"):
		m.matchingRefs(w, repo, base, "refs/"+rest[2]+"/")
	case r.Method == http.MethodGet && len(rest) >= 3 && rest[0] == "git" && rest[1] == "ref":
		branch := strings.TrimPrefix(strings.Join(rest[2:], "/"), "heads/")
		sha := m.branchSHA(repo, branch)
		if sha == "" {
			apiError(w, http.StatusNotFound, "Not Found")
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"ref": "refs/heads/" + branch, "object": map[string]any{"sha": sha, "type": "commit"}})
	default:
		info.detail = "not served"
		apiError(w, http.StatusNotFound, "Not Found")
	}
}

// repositoryByID answers `GET /repositories/{id}` as `GET /repos/{owner}/{name}` would for the
// repository with that id (#613): the Keep job finds its repository by id, so a rename between
// the check and the push changes nothing.
func (m *Mock) repositoryByID(w http.ResponseWriter, r *http.Request, info *requestInfo, p *principal, base, id string) {
	m.mu.Lock()
	var repo *Repo
	for _, candidate := range m.repos {
		if strconv.FormatInt(candidate.ID, 10) == id {
			repo = candidate
		}
	}
	m.mu.Unlock()
	if repo == nil {
		info.detail = "no repository " + id
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	m.repoAPI(w, r, info, p, base, repo.Owner, repo.Name, nil, func(method string, pattern ...string) bool { return false })
}

// matchingRefs answers `git/matching-refs/heads` and `…/tags`: every ref under prefix, and GitHub's
// 409 for a repository with no commit at all.
func (m *Mock) matchingRefs(w http.ResponseWriter, repo *Repo, base, prefix string) {
	refs, err := m.refs(repo)
	if err != nil {
		apiError(w, http.StatusInternalServerError, err.Error())
		return
	}
	if len(refs) == 0 {
		apiError(w, http.StatusConflict, "Git Repository is empty.")
		return
	}
	names := make([]string, 0, len(refs))
	for name := range refs {
		if strings.HasPrefix(name, prefix) {
			names = append(names, name)
		}
	}
	sort.Strings(names)
	out := make([]map[string]any, 0, len(names))
	for _, name := range names {
		out = append(out, map[string]any{
			"ref": name, "node_id": "REF_" + name,
			"url":    base + "/api/v3/repos/" + repo.FullName() + "/git/" + name,
			"object": map[string]any{"sha": refs[name], "type": "commit"},
		})
	}
	writeJSON(w, http.StatusOK, out)
}

// collaboratorPermission answers what a login may do on the repository, as GitHub's "Get
// repository permissions for a user" does: for an installation token that reaches the
// repository and may read its metadata, and for a person who can push there. A login without
// access is `none`, not an error; a login nobody has is 404.
func (m *Mock) collaboratorPermission(w http.ResponseWriter, p *principal, repo *Repo, login string) {
	m.mu.Lock()
	defer m.mu.Unlock()
	allowed := false
	switch {
	case p == nil:
	case p.user != nil:
		allowed = m.permission(p, repo) >= PermWrite
	case p.installation != nil && strings.EqualFold(p.installation.Account, repo.Owner) && p.token != nil:
		reaches := len(p.token.Repositories) == 0 || slices.Contains(p.token.Repositories, strings.ToLower(repo.FullName()))
		allowed = reaches && (p.token.Permissions == nil || permissionRank(p.token.Permissions["metadata"]) >= 1)
	}
	if !allowed {
		apiError(w, http.StatusForbidden, "Resource not accessible by integration")
		return
	}
	user := m.users[strings.ToLower(login)]
	if user == nil {
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	perm := repo.Access[strings.ToLower(login)]
	if !repo.Private {
		perm = max(perm, PermRead)
	}
	name := map[Permission]string{PermNone: "none", PermRead: "read", PermWrite: "write", PermAdmin: "admin"}[perm]
	writeJSON(w, http.StatusOK, map[string]any{
		"permission": name, "role_name": name,
		"user": map[string]any{"login": user.Login, "id": user.ID, "type": "User"},
	})
}

func (m *Mock) contents(w http.ResponseWriter, r *http.Request, repo *Repo, base, path string) {
	path = strings.Trim(path, "/")
	ref := r.URL.Query().Get("ref")
	data, sha, ok := m.fileAt(repo, ref, path)
	if !ok {
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	if strings.Contains(r.Header.Get("Accept"), "raw") {
		w.Header().Set("Content-Type", "application/vnd.github.raw; charset=utf-8")
		_, _ = w.Write(data)
		return
	}
	name := path[strings.LastIndex(path, "/")+1:]
	writeJSON(w, http.StatusOK, map[string]any{
		"type": "file", "encoding": "base64", "size": len(data), "name": name, "path": path, "sha": sha,
		"content":      base64.StdEncoding.EncodeToString(data),
		"url":          fmt.Sprintf("%s/api/v3/repos/%s/contents/%s", base, repo.FullName(), path),
		"html_url":     fmt.Sprintf("%s/%s/blob/%s/%s", base, repo.FullName(), ref, path),
		"download_url": nil,
	})
}

func (m *Mock) issueAPI(w http.ResponseWriter, repo *Repo, base, number string, pull bool) {
	n, _ := strconv.Atoi(number)
	m.mu.Lock()
	issue := repo.Issues[n]
	var copied Issue
	if issue != nil {
		copied = *issue
	}
	m.mu.Unlock()
	if issue == nil || (pull && copied.Pull == nil) {
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	if pull {
		writeJSON(w, http.StatusOK, m.pullJSON(repo, &copied, base))
		return
	}
	writeJSON(w, http.StatusOK, m.issueJSON(repo, &copied, base))
}

func (m *Mock) installationRepositories(w http.ResponseWriter, r *http.Request, p *principal, base string) {
	if p == nil || p.installation == nil {
		apiError(w, http.StatusForbidden, "This endpoint requires an installation token.")
		return
	}
	m.mu.Lock()
	var repos []any
	for _, repo := range m.sortedRepos() {
		if perm := m.permission(p, repo); perm >= PermRead {
			repos = append(repos, m.repoJSON(repo, perm, base))
		}
	}
	m.mu.Unlock()
	writeJSON(w, http.StatusOK, map[string]any{"total_count": len(repos), "repositories": repos})
}

func userJSON(u *User, base string, private bool) map[string]any {
	out := map[string]any{
		"login": u.Login, "id": u.ID, "node_id": fmt.Sprintf("U_%d", u.ID), "type": "User", "site_admin": false,
		"name": u.Name, "avatar_url": base + "/avatars/" + u.Login, "html_url": base + "/" + u.Login,
		"url": base + "/api/v3/users/" + u.Login,
	}
	if private {
		out["email"] = u.Email
	}
	return out
}

func (m *Mock) repoJSON(repo *Repo, perm Permission, base string) map[string]any {
	visibility := "public"
	if repo.Private {
		visibility = "private"
	}
	out := map[string]any{
		"id": repo.ID, "node_id": fmt.Sprintf("R_%d", repo.ID), "name": repo.Name, "full_name": repo.FullName(),
		"owner":   map[string]any{"login": repo.Owner, "id": 1, "type": "Organization"},
		"private": repo.Private, "visibility": visibility, "fork": repo.ForkOf != "", "archived": false, "disabled": false,
		"default_branch": repo.DefaultBranch,
		"created_at":     repo.CreatedAt.UTC().Format(time.RFC3339),
		"html_url":       base + "/" + repo.FullName(),
		"clone_url":      base + "/" + repo.FullName() + ".git",
		"url":            base + "/api/v3/repos/" + repo.FullName(),
		"permissions": map[string]bool{
			"admin": perm >= PermAdmin, "maintain": perm >= PermAdmin, "push": perm >= PermWrite,
			"triage": perm >= PermWrite, "pull": perm >= PermRead,
		},
	}
	if repo.ForkOf != "" {
		// The mock knows one generation: the parent is the source.
		parent := map[string]any{"full_name": repo.ForkOf, "html_url": base + "/" + repo.ForkOf}
		out["parent"], out["source"] = parent, parent
	}
	return out
}

func (m *Mock) issueJSON(repo *Repo, issue *Issue, base string) map[string]any {
	out := map[string]any{
		"id": issue.ID, "node_id": fmt.Sprintf("I_%d", issue.ID), "number": issue.Number,
		"title": issue.Title, "body": issue.Body, "state": issue.State, "locked": false,
		"user":     map[string]any{"login": issue.Author},
		"labels":   []any{},
		"html_url": fmt.Sprintf("%s/%s/issues/%d", base, repo.FullName(), issue.Number),
		"url":      fmt.Sprintf("%s/api/v3/repos/%s/issues/%d", base, repo.FullName(), issue.Number),
	}
	if issue.State == "closed" {
		out["state_reason"] = "completed"
	}
	if issue.Pull != nil {
		out["html_url"] = fmt.Sprintf("%s/%s/pull/%d", base, repo.FullName(), issue.Number)
		out["pull_request"] = map[string]any{
			"url":      fmt.Sprintf("%s/api/v3/repos/%s/pulls/%d", base, repo.FullName(), issue.Number),
			"html_url": fmt.Sprintf("%s/%s/pull/%d", base, repo.FullName(), issue.Number),
		}
	}
	return out
}

func (m *Mock) pullJSON(repo *Repo, issue *Issue, base string) map[string]any {
	out := m.issueJSON(repo, issue, base)
	headRepo := repo.FullName()
	if issue.Pull.HeadRepository != "" {
		headRepo = issue.Pull.HeadRepository
	}
	baseRef := issue.Pull.Base
	if baseRef == "" {
		baseRef = repo.DefaultBranch
	}
	side := func(ref, full string) map[string]any {
		owner, name, _ := strings.Cut(full, "/")
		return map[string]any{
			"ref": ref, "label": owner + ":" + ref, "sha": m.branchSHA(repo, ref),
			"repo": map[string]any{"full_name": full, "name": name, "owner": map[string]any{"login": owner}, "clone_url": base + "/" + full + ".git"},
		}
	}
	out["head"] = side(issue.Pull.Head, headRepo)
	out["base"] = side(baseRef, repo.FullName())
	out["merged"] = false
	out["draft"] = false
	delete(out, "pull_request")
	return out
}
