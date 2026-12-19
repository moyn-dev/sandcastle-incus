package kitchenmock

import (
	"encoding/base64"
	"encoding/json"
	"fmt"
	"net/http"
	"os/exec"
	"regexp"
	"strconv"
	"strings"
)

// GitHub's Git database API by object ID (#472): a commit's tree, one tree level and one blob. A test moves a
// branch with POST /_mock/commit, and makes an object missing or a tree truncated with POST /_mock/objects.

var objectID = regexp.MustCompile(`^[0-9a-f]{40}$`)

// commitChange is a commit /_mock/commit added or holds back until the first request of its kind.
type commitChange struct {
	Repository string            `json:"repository"`
	Branch     string            `json:"branch"`
	Files      map[string]string `json:"files"`
	Remove     []string          `json:"remove"`
	// On is "" (now), "tree" or "blob": the commit lands right before the first such request is answered.
	On string `json:"on"`
	TreeChange
}

// objectAnswer is how a tree, blob or commit answers by its ID: "missing" (404) or "truncated" (a tree's last
// entry left out and truncated: true).
type objectAnswer string

func (m *Mock) gitObjects(w http.ResponseWriter, r *http.Request, info *requestInfo, repo *Repo, kind, sha string) {
	info.detail = kind + " " + sha
	m.landArmed(kind)
	m.mu.Lock()
	answer := m.objectAnswers[repo.FullName()+"@"+sha]
	m.mu.Unlock()
	if !objectID.MatchString(sha) || answer == "missing" {
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	actual, err := m.runGit(repo.dir, nil, "cat-file", "-t", sha)
	if err != nil || actual != strings.TrimSuffix(kind, "s") {
		apiError(w, http.StatusNotFound, "Not Found")
		return
	}
	switch kind {
	case "commits":
		tree, _ := m.runGit(repo.dir, nil, "rev-parse", sha+"^{tree}")
		parents, _ := m.runGit(repo.dir, nil, "rev-list", "--parents", "-n", "1", sha)
		list := []map[string]string{}
		for _, parent := range strings.Fields(parents)[1:] {
			list = append(list, map[string]string{"sha": parent})
		}
		writeJSON(w, http.StatusOK, map[string]any{"sha": sha, "tree": map[string]string{"sha": tree}, "parents": list})
	case "trees":
		if r.URL.Query().Has("recursive") {
			info.detail += " recursive: not served"
			apiError(w, http.StatusUnprocessableEntity, "kitchen-mock answers one tree level only")
			return
		}
		entries, err := m.treeEntries(repo, sha)
		if err != nil {
			apiError(w, http.StatusInternalServerError, err.Error())
			return
		}
		truncated := answer == "truncated" && len(entries) > 0
		if truncated {
			entries = entries[:len(entries)-1]
		}
		writeJSON(w, http.StatusOK, map[string]any{"sha": sha, "tree": entries, "truncated": truncated})
	case "blobs":
		cmd := exec.Command(m.git, "cat-file", "blob", sha)
		cmd.Dir = repo.dir
		data, err := cmd.Output()
		if err != nil {
			apiError(w, http.StatusInternalServerError, err.Error())
			return
		}
		if strings.Contains(r.Header.Get("Accept"), "raw") {
			w.Header().Set("Content-Type", "application/vnd.github.raw")
			_, _ = w.Write(data)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"sha": sha, "size": len(data), "encoding": "base64", "content": base64.StdEncoding.EncodeToString(data),
		})
	}
}

// treeEntries is one tree level as GitHub answers it: a tree's mode is 040000 and only a blob has a size.
func (m *Mock) treeEntries(repo *Repo, sha string) ([]map[string]any, error) {
	out, err := m.runGit(repo.dir, nil, "ls-tree", "-l", "-z", sha)
	if err != nil {
		return nil, err
	}
	entries := []map[string]any{}
	for _, line := range strings.Split(out, "\x00") {
		meta, name, ok := strings.Cut(line, "\t")
		if !ok {
			continue
		}
		fields := strings.Fields(meta)
		if len(fields) != 4 {
			return nil, fmt.Errorf("git ls-tree: %q", line)
		}
		mode, kind, id, size := fields[0], fields[1], fields[2], fields[3]
		if kind == "tree" {
			mode = "040000"
		}
		entry := map[string]any{"path": name, "mode": mode, "type": kind, "sha": id}
		if n, err := strconv.ParseInt(size, 10, 64); err == nil && kind == "blob" {
			entry["size"] = n
		}
		entries = append(entries, entry)
	}
	return entries, nil
}

// commitOn adds one commit on top of the branch's tip that writes the change, and moves the branch to it.
func (m *Mock) commitOn(change commitChange) (string, error) {
	m.mu.Lock()
	repo := m.repos[strings.ToLower(change.Repository)]
	m.mu.Unlock()
	if repo == nil {
		return "", fmt.Errorf("no repository %s", change.Repository)
	}
	branch := change.Branch
	if branch == "" {
		branch = repo.DefaultBranch
	}
	m.gitMu.Lock()
	defer m.gitMu.Unlock()
	parent := m.branchSHA(repo, branch)
	if parent == "" {
		return "", fmt.Errorf("%s has no branch %s", repo.FullName(), branch)
	}
	tree, err := m.writeTree(repo.dir, parent, change.Files, change.TreeChange, change.Remove)
	if err != nil {
		return "", err
	}
	commit, err := m.runGit(repo.dir, nil, "commit-tree", tree, "-p", parent, "-m", "mock commit on "+branch)
	if err != nil {
		return "", err
	}
	if _, err := m.runGit(repo.dir, nil, "update-ref", "refs/heads/"+branch, commit, parent); err != nil {
		return "", err
	}
	return commit, nil
}

// landArmed makes the commits held back for the first request of this kind, before it is answered.
func (m *Mock) landArmed(kind string) {
	on := strings.TrimSuffix(kind, "s")
	m.mu.Lock()
	var due, kept []commitChange
	for _, change := range m.armed {
		if change.On == on {
			due = append(due, change)
		} else {
			kept = append(kept, change)
		}
	}
	m.armed = kept
	m.mu.Unlock()
	for _, change := range due {
		if commit, err := m.commitOn(change); err == nil {
			m.mu.Lock()
			m.landed = append(m.landed, map[string]string{"repository": change.Repository, "on": on, "commit": commit})
			m.mu.Unlock()
		}
	}
}

// controlObjects answers POST /_mock/commit, /_mock/objects and GET /_mock/landed. It reports whether it took
// the request.
func (m *Mock) controlObjects(w http.ResponseWriter, r *http.Request, path string, body map[string]any) bool {
	switch {
	case r.Method == http.MethodPost && path == "/commit":
		var change commitChange
		b, _ := json.Marshal(body)
		if err := json.Unmarshal(b, &change); err != nil {
			apiError(w, http.StatusBadRequest, err.Error())
			return true
		}
		switch change.On {
		case "":
			commit, err := m.commitOn(change)
			if err != nil {
				apiError(w, http.StatusUnprocessableEntity, err.Error())
				return true
			}
			writeJSON(w, http.StatusOK, map[string]string{"commit": commit})
		case "tree", "blob":
			m.mu.Lock()
			m.armed = append(m.armed, change)
			m.mu.Unlock()
			writeJSON(w, http.StatusOK, map[string]any{"armed": change.On})
		default:
			apiError(w, http.StatusBadRequest, `on is "", "tree" or "blob"`)
		}
	case r.Method == http.MethodPost && path == "/objects":
		repository, _ := body["repository"].(string)
		sha, _ := body["sha"].(string)
		answer, _ := body["answer"].(string)
		m.mu.Lock()
		repo := m.repos[strings.ToLower(repository)]
		if repo != nil {
			if answer == "" {
				delete(m.objectAnswers, repo.FullName()+"@"+sha)
			} else {
				m.objectAnswers[repo.FullName()+"@"+sha] = objectAnswer(answer)
			}
		}
		m.mu.Unlock()
		if repo == nil {
			apiError(w, http.StatusNotFound, "no repository "+repository)
			return true
		}
		writeJSON(w, http.StatusOK, map[string]string{"sha": sha, "answer": answer})
	case r.Method == http.MethodGet && path == "/landed":
		m.mu.Lock()
		out := append([]map[string]string{}, m.landed...)
		m.mu.Unlock()
		writeJSON(w, http.StatusOK, out)
	default:
		return false
	}
	return true
}
