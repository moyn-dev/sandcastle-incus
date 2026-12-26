package kitchenmock

import (
	"bytes"
	"encoding/base64"
	"fmt"
	"net/http"
	"net/http/cgi"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strings"
)

var fixedCommitEnv = []string{
	"GIT_AUTHOR_NAME=Kitchen Mock", "GIT_AUTHOR_EMAIL=mock@example.com", "GIT_AUTHOR_DATE=2026-01-01T00:00:00Z",
	"GIT_COMMITTER_NAME=Kitchen Mock", "GIT_COMMITTER_EMAIL=mock@example.com", "GIT_COMMITTER_DATE=2026-01-01T00:00:00Z",
	"GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL=/dev/null", "GIT_TERMINAL_PROMPT=0",
}

func (m *Mock) runGit(dir string, stdin []byte, args ...string) (string, error) {
	cmd := exec.Command(m.git, args...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), fixedCommitEnv...)
	if stdin != nil {
		cmd.Stdin = bytes.NewReader(stdin)
	}
	var out, errOut bytes.Buffer
	cmd.Stdout, cmd.Stderr = &out, &errOut
	if err := cmd.Run(); err != nil {
		return "", fmt.Errorf("git %s: %w: %s", strings.Join(args, " "), err, strings.TrimSpace(errOut.String()))
	}
	return strings.TrimSpace(out.String()), nil
}

// buildRepo makes the bare repository a seed describes, one commit per branch.
func (m *Mock) buildRepo(r *Repo, sr SeedRepo) error {
	if err := os.MkdirAll(r.dir, 0o755); err != nil {
		return err
	}
	if _, err := m.runGit(r.dir, nil, "init", "-q", "--bare", "-b", r.DefaultBranch); err != nil {
		return err
	}
	if _, err := m.runGit(r.dir, nil, "config", "http.receivepack", "true"); err != nil {
		return err
	}
	tips := map[string]string{}
	for i, b := range sr.Branches {
		var parent string
		if i > 0 {
			from := b.From
			if from == "" {
				from = r.DefaultBranch
			}
			parent = tips[from]
			if parent == "" {
				return fmt.Errorf("branch %s starts from %s, which comes later or not at all", b.Name, from)
			}
		}
		tree, err := m.writeTree(r.dir, parent, b.Files, b.TreeChange, nil)
		if err != nil {
			return err
		}
		args := []string{"commit-tree", tree, "-m", "seed " + b.Name}
		if parent != "" {
			args = append(args, "-p", parent)
		}
		commit, err := m.runGit(r.dir, nil, args...)
		if err != nil {
			return err
		}
		if _, err := m.runGit(r.dir, nil, "update-ref", "refs/heads/"+b.Name, commit); err != nil {
			return err
		}
		tips[b.Name] = commit
	}
	if tips[r.DefaultBranch] == "" && !sr.Empty {
		return fmt.Errorf("default branch %s is not among the branches", r.DefaultBranch)
	}
	return nil
}

// writeTree is parent's tree with files written over it and remove taken out, through a private index. A
// change's binary files are base64, and its modes say which paths are executables, symbolic links or gitlinks.
func (m *Mock) writeTree(dir, parent string, files map[string]string, change TreeChange, remove []string) (string, error) {
	index, err := os.CreateTemp("", "kitchenmock-index-")
	if err != nil {
		return "", err
	}
	index.Close()
	os.Remove(index.Name())
	defer os.Remove(index.Name())

	git := func(stdin []byte, args ...string) (string, error) {
		cmd := exec.Command(m.git, args...)
		cmd.Dir = dir
		cmd.Env = append(os.Environ(), append(fixedCommitEnv, "GIT_INDEX_FILE="+index.Name())...)
		if stdin != nil {
			cmd.Stdin = bytes.NewReader(stdin)
		}
		var out, errOut bytes.Buffer
		cmd.Stdout, cmd.Stderr = &out, &errOut
		if err := cmd.Run(); err != nil {
			return "", fmt.Errorf("git %s: %w: %s", args[0], err, errOut.String())
		}
		return strings.TrimSpace(out.String()), nil
	}
	if parent != "" {
		if _, err := git(nil, "read-tree", parent); err != nil {
			return "", err
		}
	}
	if len(remove) > 0 {
		var removal strings.Builder
		for _, p := range remove {
			fmt.Fprintf(&removal, "0 %s\t%s\n", strings.Repeat("0", 40), p)
		}
		if _, err := git([]byte(removal.String()), "update-index", "--index-info"); err != nil {
			return "", err
		}
	}
	contents := map[string][]byte{}
	for p, text := range files {
		contents[p] = []byte(text)
	}
	for p, encoded := range change.Binary {
		data, err := base64.StdEncoding.DecodeString(encoded)
		if err != nil {
			return "", fmt.Errorf("binary %s: %w", p, err)
		}
		contents[p] = data
	}
	paths := make([]string, 0, len(contents))
	for p := range contents {
		paths = append(paths, p)
	}
	sort.Strings(paths)
	for _, p := range paths {
		mode := change.Modes[p]
		if mode == "" {
			mode = "100644"
		}
		var object string
		switch mode {
		case "100644", "100755", "120000":
			if object, err = git(contents[p], "hash-object", "-w", "--stdin"); err != nil {
				return "", err
			}
		case "160000":
			object = strings.TrimSpace(string(contents[p]))
		default:
			return "", fmt.Errorf("%s: mode %s is not one a seed writes", p, mode)
		}
		if _, err := git(nil, "update-index", "--add", "--cacheinfo", mode+","+object+","+p); err != nil {
			return "", err
		}
	}
	return git(nil, "write-tree")
}

// refs maps each branch and tag to its commit.
func (m *Mock) refs(r *Repo) (map[string]string, error) {
	out, err := m.runGit(r.dir, nil, "for-each-ref", "--format=%(refname) %(objectname)")
	if err != nil {
		return nil, err
	}
	refs := map[string]string{}
	for _, line := range strings.Split(out, "\n") {
		if name, sha, ok := strings.Cut(line, " "); ok {
			refs[name] = sha
		}
	}
	return refs, nil
}

func (m *Mock) branchSHA(r *Repo, branch string) string {
	sha, _ := m.runGit(r.dir, nil, "rev-parse", "-q", "--verify", "refs/heads/"+branch+"^{commit}")
	return sha
}

// fileAt is a file's content at a ref, and whether it exists.
func (m *Mock) fileAt(r *Repo, ref, path string) ([]byte, string, bool) {
	if ref == "" {
		ref = r.DefaultBranch
	}
	spec := ref + ":" + strings.TrimPrefix(path, "/")
	sha, err := m.runGit(r.dir, nil, "rev-parse", "-q", "--verify", spec)
	if err != nil {
		return nil, "", false
	}
	kind, err := m.runGit(r.dir, nil, "cat-file", "-t", sha)
	if err != nil || kind != "blob" {
		return nil, "", false
	}
	cmd := exec.Command(m.git, "cat-file", "blob", sha)
	cmd.Dir = r.dir
	data, err := cmd.Output()
	if err != nil {
		return nil, "", false
	}
	return data, sha, true
}

// serveGit answers git's smart HTTP for /<owner>/<repo>[.git]/<service path>.
func (m *Mock) serveGit(w http.ResponseWriter, r *http.Request, info *requestInfo, owner, name, rest string) {
	info.kind = "git"
	p, authErr := m.principalOf(r)
	m.mu.Lock()
	repo := m.repos[strings.ToLower(owner+"/"+strings.TrimSuffix(name, ".git"))]
	var perm Permission
	if repo != nil {
		perm = m.permission(p, repo)
	}
	m.mu.Unlock()
	info.who = p.name()

	push := rest == "/git-receive-pack" || r.URL.Query().Get("service") == "git-receive-pack"
	if authErr != nil || (p == nil && (repo == nil || perm < PermRead || push)) {
		w.Header().Set("WWW-Authenticate", `Basic realm="GitHub"`)
		http.Error(w, "Invalid username or token. Password authentication is not supported for Git operations.", http.StatusUnauthorized)
		return
	}
	if repo == nil || perm < PermRead {
		http.Error(w, "Repository not found.", http.StatusNotFound)
		return
	}
	if push && perm < PermWrite {
		http.Error(w, fmt.Sprintf("Permission to %s.git denied to %s.", repo.FullName(), p.name()), http.StatusForbidden)
		return
	}

	var before map[string]string
	if push && rest == "/git-receive-pack" {
		m.gitMu.Lock()
		defer m.gitMu.Unlock()
		before, _ = m.refs(repo)
	}
	rel, _ := filepath.Rel(m.repo, repo.dir)
	r2 := r.Clone(r.Context())
	r2.URL.Path = "/" + filepath.ToSlash(rel) + rest
	handler := &cgi.Handler{
		Path: m.gitPath(),
		Args: []string{"http-backend"},
		Env: []string{
			"GIT_PROJECT_ROOT=" + m.repo,
			"GIT_HTTP_EXPORT_ALL=1",
			"REMOTE_USER=" + p.name(),
			"GIT_CONFIG_NOSYSTEM=1",
			"GIT_CONFIG_GLOBAL=/dev/null",
		},
		InheritEnv: []string{"PATH", "HOME"},
	}
	handler.ServeHTTP(w, r2)

	if before != nil {
		after, err := m.refs(repo)
		if err != nil {
			return
		}
		var updates []RefUpdate
		for ref, sha := range after {
			if before[ref] != sha {
				updates = append(updates, RefUpdate{Ref: ref, Old: before[ref], New: sha})
			}
		}
		for ref, sha := range before {
			if _, ok := after[ref]; !ok {
				updates = append(updates, RefUpdate{Ref: ref, Old: sha})
			}
		}
		if len(updates) > 0 {
			sort.Slice(updates, func(i, j int) bool { return updates[i].Ref < updates[j].Ref })
			m.mu.Lock()
			m.pushes = append(m.pushes, Push{Time: m.now(), Repo: repo.FullName(), Who: p.name(), Updates: updates})
			m.mu.Unlock()
			info.detail = fmt.Sprintf("%d ref(s) updated", len(updates))
		}
	}
}

func (m *Mock) gitPath() string {
	if filepath.IsAbs(m.git) {
		return m.git
	}
	if path, err := exec.LookPath(m.git); err == nil {
		return path
	}
	return m.git
}

// gitServicePath splits /<owner>/<repo>[.git]/<rest> when rest is a smart HTTP path.
func gitServicePath(path string) (owner, name, rest string, ok bool) {
	parts := strings.SplitN(strings.TrimPrefix(path, "/"), "/", 3)
	if len(parts) != 3 {
		return "", "", "", false
	}
	rest = "/" + parts[2]
	switch rest {
	case "/info/refs", "/git-upload-pack", "/git-receive-pack":
		return parts[0], parts[1], rest, true
	}
	return "", "", "", false
}
