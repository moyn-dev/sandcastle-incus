package kitchenmock

import (
	"encoding/json"
	"fmt"
	"net/http"
	"strconv"
	"strings"
)

// The GraphQL endpoint answers the queries gh sends. It parses the query's selections and
// projects the mock's objects onto them, so a client gets exactly the fields it asked for. A
// field the mock does not know is null.

type gqlField struct {
	alias, name string
	args        map[string]any
	selections  []gqlSelection
}

// gqlSelection is a field, a fragment spread, or an inline fragment.
type gqlSelection struct {
	field    *gqlField
	spread   string
	onType   string
	children []gqlSelection
}

type gqlDoc struct {
	operations map[string][]gqlSelection
	first      string
	fragments  map[string]gqlFragment
}

type gqlFragment struct {
	onType     string
	selections []gqlSelection
}

type gqlParser struct {
	toks []string
	pos  int
	vars map[string]any
}

func tokenizeGraphQL(s string) []string {
	var toks []string
	for i := 0; i < len(s); {
		c := s[i]
		switch {
		case c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == ',':
			i++
		case c == '#':
			for i < len(s) && s[i] != '\n' {
				i++
			}
		case c == '"':
			j := i + 1
			for j < len(s) && s[j] != '"' {
				if s[j] == '\\' {
					j++
				}
				j++
			}
			toks = append(toks, s[i:min(j+1, len(s))])
			i = j + 1
		case strings.HasPrefix(s[i:], "..."):
			toks = append(toks, "...")
			i += 3
		case strings.ContainsRune("{}()[]:!$=@", rune(c)):
			toks = append(toks, string(c))
			i++
		default:
			j := i
			for j < len(s) && (s[j] == '_' || s[j] == '-' || s[j] == '.' || (s[j] >= '0' && s[j] <= '9') || (s[j] >= 'a' && s[j] <= 'z') || (s[j] >= 'A' && s[j] <= 'Z')) {
				j++
			}
			if j == i {
				j = i + 1
			}
			toks = append(toks, s[i:j])
			i = j
		}
	}
	return toks
}

func (p *gqlParser) peek() string {
	if p.pos < len(p.toks) {
		return p.toks[p.pos]
	}
	return ""
}

func (p *gqlParser) next() string {
	t := p.peek()
	p.pos++
	return t
}

func (p *gqlParser) expect(t string) error {
	if got := p.next(); got != t {
		return fmt.Errorf("graphql: expected %q, got %q", t, got)
	}
	return nil
}

func parseGraphQL(query string, vars map[string]any) (*gqlDoc, error) {
	p := &gqlParser{toks: tokenizeGraphQL(query), vars: vars}
	doc := &gqlDoc{operations: map[string][]gqlSelection{}, fragments: map[string]gqlFragment{}}
	for p.peek() != "" {
		switch p.peek() {
		case "fragment":
			p.next()
			name := p.next()
			if err := p.expect("on"); err != nil {
				return nil, err
			}
			on := p.next()
			sel, err := p.selectionSet()
			if err != nil {
				return nil, err
			}
			doc.fragments[name] = gqlFragment{onType: on, selections: sel}
		case "{", "query", "mutation":
			name := ""
			if p.peek() != "{" {
				p.next()
				if t := p.peek(); t != "(" && t != "{" {
					name = p.next()
				}
			}
			if p.peek() == "(" {
				for p.next() != ")" {
					if p.peek() == "" {
						return nil, fmt.Errorf("graphql: unterminated variable list")
					}
				}
			}
			sel, err := p.selectionSet()
			if err != nil {
				return nil, err
			}
			if len(doc.operations) == 0 {
				doc.first = name
			}
			doc.operations[name] = sel
		default:
			return nil, fmt.Errorf("graphql: unexpected %q", p.peek())
		}
	}
	return doc, nil
}

func (p *gqlParser) selectionSet() ([]gqlSelection, error) {
	if err := p.expect("{"); err != nil {
		return nil, err
	}
	var out []gqlSelection
	for p.peek() != "}" {
		if p.peek() == "" {
			return nil, fmt.Errorf("graphql: unterminated selection set")
		}
		if p.peek() == "..." {
			p.next()
			if p.peek() == "on" {
				p.next()
				on := p.next()
				p.skipDirectives()
				children, err := p.selectionSet()
				if err != nil {
					return nil, err
				}
				out = append(out, gqlSelection{onType: on, children: children})
			} else {
				name := p.next()
				p.skipDirectives()
				out = append(out, gqlSelection{spread: name})
			}
			continue
		}
		f := &gqlField{name: p.next()}
		if p.peek() == ":" {
			p.next()
			f.alias, f.name = f.name, p.next()
		}
		if p.peek() == "(" {
			p.next()
			f.args = map[string]any{}
			for p.peek() != ")" {
				name := p.next()
				if err := p.expect(":"); err != nil {
					return nil, err
				}
				v, err := p.value()
				if err != nil {
					return nil, err
				}
				f.args[name] = v
			}
			p.next()
		}
		p.skipDirectives()
		if p.peek() == "{" {
			sel, err := p.selectionSet()
			if err != nil {
				return nil, err
			}
			f.selections = sel
		}
		out = append(out, gqlSelection{field: f})
	}
	p.next()
	return out, nil
}

func (p *gqlParser) skipDirectives() {
	for p.peek() == "@" {
		p.next()
		p.next()
		if p.peek() != "(" {
			continue
		}
		for t := p.next(); t != ")" && t != ""; t = p.next() {
		}
	}
}

func (p *gqlParser) value() (any, error) {
	t := p.next()
	switch {
	case t == "$":
		return p.vars[p.next()], nil
	case strings.HasPrefix(t, `"`):
		s, err := strconv.Unquote(t)
		if err != nil {
			return strings.Trim(t, `"`), nil
		}
		return s, nil
	case t == "[":
		var list []any
		for p.peek() != "]" {
			if p.peek() == "" {
				return nil, fmt.Errorf("graphql: unterminated list")
			}
			v, err := p.value()
			if err != nil {
				return nil, err
			}
			list = append(list, v)
		}
		p.next()
		return list, nil
	case t == "{":
		obj := map[string]any{}
		for p.peek() != "}" {
			k := p.next()
			if err := p.expect(":"); err != nil {
				return nil, err
			}
			v, err := p.value()
			if err != nil {
				return nil, err
			}
			obj[k] = v
		}
		p.next()
		return obj, nil
	case t == "true" || t == "false":
		return t == "true", nil
	case t == "null":
		return nil, nil
	}
	if n, err := strconv.ParseFloat(t, 64); err == nil {
		return n, nil
	}
	return t, nil
}

// gqlObject answers one field of an object. A nil answer is null.
type gqlObject func(field string, args map[string]any) any

func (d *gqlDoc) project(obj gqlObject, sels []gqlSelection, out map[string]any) {
	typename, _ := obj("__typename", nil).(string)
	applies := func(on string) bool { return on == "" || typename == "" || on == typename || !isConcrete(on) }
	for _, s := range sels {
		switch {
		case s.spread != "":
			if frag := d.fragments[s.spread]; applies(frag.onType) {
				d.project(obj, frag.selections, out)
			}
		case s.field == nil:
			if applies(s.onType) {
				d.project(obj, s.children, out)
			}
		default:
			key := s.field.alias
			if key == "" {
				key = s.field.name
			}
			out[key] = d.value(obj(s.field.name, s.field.args), s.field.selections)
		}
	}
}

// isConcrete tells object types from interfaces and unions, whose fragments always apply.
func isConcrete(t string) bool {
	switch t {
	case "Node", "Actor", "RepositoryOwner", "UniformResourceLocatable", "IssueOrPullRequest", "Assignable", "Closable", "Comment", "Labelable":
		return false
	}
	return true
}

func (d *gqlDoc) value(v any, sels []gqlSelection) any {
	switch v := v.(type) {
	case gqlObject:
		if len(sels) == 0 {
			return nil
		}
		out := map[string]any{}
		d.project(v, sels, out)
		return out
	case []gqlObject:
		list := make([]any, len(v))
		for i, o := range v {
			list[i] = d.value(o, sels)
		}
		return list
	}
	return v
}

func (m *Mock) graphql(w http.ResponseWriter, r *http.Request, info *requestInfo) {
	p, err := m.principalOf(r)
	info.who = p.name()
	if err != nil || p == nil {
		apiError(w, http.StatusUnauthorized, "This endpoint requires you to be authenticated.")
		return
	}
	var req struct {
		Query         string         `json:"query"`
		Variables     map[string]any `json:"variables"`
		OperationName string         `json:"operationName"`
	}
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		writeJSON(w, http.StatusBadRequest, map[string]any{"errors": []any{map[string]string{"message": "Problems parsing JSON"}}})
		return
	}
	doc, err := parseGraphQL(req.Query, req.Variables)
	if err != nil {
		info.detail = err.Error()
		writeJSON(w, http.StatusOK, map[string]any{"errors": []any{map[string]string{"message": err.Error()}}})
		return
	}
	op := req.OperationName
	if op == "" {
		op = doc.first
	}
	info.detail = op
	var errs []any
	data := map[string]any{}
	doc.project(m.queryRoot(p, baseURL(r), &errs), doc.operations[op], data)
	body := map[string]any{"data": data}
	if len(errs) > 0 {
		body["errors"] = errs
	}
	writeJSON(w, http.StatusOK, body)
}

func argString(args map[string]any, k string) string {
	s, _ := args[k].(string)
	return s
}

func argInt(args map[string]any, k string) int {
	switch v := args[k].(type) {
	case float64:
		return int(v)
	case string:
		n, _ := strconv.Atoi(v)
		return n
	}
	return 0
}

func (m *Mock) queryRoot(p *principal, base string, errs *[]any) gqlObject {
	return func(field string, args map[string]any) any {
		switch field {
		case "__typename":
			return "Query"
		case "viewer":
			if p.user == nil {
				return nil
			}
			return m.gqlUser(p.user, base)
		case "repository":
			owner, name := argString(args, "owner"), argString(args, "name")
			m.mu.Lock()
			repo := m.repos[strings.ToLower(owner+"/"+name)]
			var perm Permission
			if repo != nil {
				perm = m.permission(p, repo)
			}
			m.mu.Unlock()
			if repo == nil || perm < PermRead {
				*errs = append(*errs, map[string]any{"type": "NOT_FOUND", "path": []string{"repository"},
					"message": fmt.Sprintf("Could not resolve to a Repository with the name '%s/%s'.", owner, name)})
				return nil
			}
			return m.gqlRepo(repo, perm, base, errs)
		case "user":
			m.mu.Lock()
			u := m.users[strings.ToLower(argString(args, "login"))]
			m.mu.Unlock()
			if u == nil {
				return nil
			}
			return m.gqlUser(u, base)
		}
		return nil
	}
}

func (m *Mock) gqlUser(u *User, base string) gqlObject {
	return func(field string, _ map[string]any) any {
		switch field {
		case "__typename":
			return "User"
		case "login":
			return u.Login
		case "id":
			return fmt.Sprintf("U_%d", u.ID)
		case "databaseId":
			return u.ID
		case "name":
			return u.Name
		case "email":
			return u.Email
		case "url":
			return base + "/" + u.Login
		}
		return nil
	}
}

func gqlOwner(login string) gqlObject {
	return func(field string, _ map[string]any) any {
		switch field {
		case "__typename":
			return "Organization"
		case "login":
			return login
		case "id":
			return "O_" + login
		}
		return nil
	}
}

func (m *Mock) gqlRepo(repo *Repo, perm Permission, base string, errs *[]any) gqlObject {
	return func(field string, args map[string]any) any {
		switch field {
		case "__typename":
			return "Repository"
		case "id":
			return fmt.Sprintf("R_%d", repo.ID)
		case "databaseId":
			return repo.ID
		case "name":
			return repo.Name
		case "nameWithOwner":
			return repo.FullName()
		case "owner":
			return gqlOwner(repo.Owner)
		case "url":
			return base + "/" + repo.FullName()
		case "sshUrl":
			return "git@" + strings.TrimPrefix(strings.TrimPrefix(base, "https://"), "http://") + ":" + repo.FullName() + ".git"
		case "description":
			return ""
		case "isPrivate":
			return repo.Private
		case "visibility":
			if repo.Private {
				return "PRIVATE"
			}
			return "PUBLIC"
		case "hasIssuesEnabled", "mergeCommitAllowed", "rebaseMergeAllowed", "squashMergeAllowed":
			return true
		case "hasWikiEnabled", "isFork", "isArchived", "isEmpty", "isTemplate", "isMirror", "isLocked":
			return false
		case "viewerPermission":
			return map[Permission]string{PermRead: "READ", PermWrite: "WRITE", PermAdmin: "ADMIN"}[perm]
		case "defaultBranchRef":
			return m.gqlRef(repo, repo.DefaultBranch)
		case "pullRequest", "issue", "issueOrPullRequest":
			n := argInt(args, "number")
			m.mu.Lock()
			issue := repo.Issues[n]
			var copied Issue
			if issue != nil {
				copied = *issue
			}
			m.mu.Unlock()
			if issue == nil || (field == "pullRequest" && copied.Pull == nil) || (field == "issue" && copied.Pull != nil) {
				kind := map[string]string{"pullRequest": "PullRequest", "issue": "Issue", "issueOrPullRequest": "issue or pull request"}[field]
				*errs = append(*errs, map[string]any{"type": "NOT_FOUND", "path": []string{"repository", field},
					"message": fmt.Sprintf("Could not resolve to a %s with the number of %d.", kind, n)})
				return nil
			}
			return m.gqlIssue(repo, &copied, base)
		case "pullRequests":
			head := argString(args, "headRefName")
			m.mu.Lock()
			var nodes []gqlObject
			for _, issue := range repo.Issues {
				if issue.Pull != nil && (head == "" || issue.Pull.Head == head) && issue.State == "open" {
					copied := *issue
					nodes = append(nodes, m.gqlIssue(repo, &copied, base))
				}
			}
			m.mu.Unlock()
			return gqlConnection(nodes)
		}
		return nil
	}
}

func gqlConnection(nodes []gqlObject) gqlObject {
	if nodes == nil {
		nodes = []gqlObject{}
	}
	return func(field string, _ map[string]any) any {
		switch field {
		case "nodes":
			return nodes
		case "totalCount":
			return len(nodes)
		case "pageInfo":
			return gqlObject(func(f string, _ map[string]any) any {
				if f == "hasNextPage" {
					return false
				}
				return nil
			})
		case "edges":
			edges := make([]gqlObject, len(nodes))
			for i, n := range nodes {
				edges[i] = func(f string, _ map[string]any) any {
					if f == "node" {
						return n
					}
					return nil
				}
			}
			return edges
		}
		return nil
	}
}

func (m *Mock) gqlRef(repo *Repo, branch string) gqlObject {
	return func(field string, _ map[string]any) any {
		switch field {
		case "__typename":
			return "Ref"
		case "name":
			return branch
		case "target":
			sha := m.branchSHA(repo, branch)
			return gqlObject(func(f string, _ map[string]any) any {
				switch f {
				case "__typename":
					return "Commit"
				case "oid":
					return sha
				}
				return nil
			})
		}
		return nil
	}
}

func (m *Mock) gqlIssue(repo *Repo, issue *Issue, base string) gqlObject {
	pull := issue.Pull
	headRepo := repo.FullName()
	if pull != nil && pull.HeadRepository != "" {
		headRepo = pull.HeadRepository
	}
	return func(field string, _ map[string]any) any {
		switch field {
		case "__typename":
			if pull != nil {
				return "PullRequest"
			}
			return "Issue"
		case "id":
			return fmt.Sprintf("I_%d", issue.ID)
		case "databaseId", "fullDatabaseId":
			return issue.ID
		case "number":
			return issue.Number
		case "title":
			return issue.Title
		case "body":
			return issue.Body
		case "state":
			return strings.ToUpper(issue.State)
		case "closed":
			return issue.State == "closed"
		case "url":
			kind := "issues"
			if pull != nil {
				kind = "pull"
			}
			return fmt.Sprintf("%s/%s/%s/%d", base, repo.FullName(), kind, issue.Number)
		case "author":
			return gqlObject(func(f string, _ map[string]any) any {
				switch f {
				case "__typename":
					return "User"
				case "login":
					return issue.Author
				}
				return nil
			})
		case "repository":
			return m.gqlRepo(repo, PermRead, base, new([]any))
		case "labels", "assignees", "comments", "reviewRequests", "reviews", "projectCards", "projectItems":
			return gqlConnection(nil)
		}
		if pull == nil {
			return nil
		}
		switch field {
		case "headRefName":
			return pull.Head
		case "headRefOid":
			return m.branchSHA(repo, pull.Head)
		case "baseRefName":
			if pull.Base == "" {
				return repo.DefaultBranch
			}
			return pull.Base
		case "isCrossRepository":
			return headRepo != repo.FullName()
		case "maintainerCanModify", "isDraft", "merged":
			return false
		case "headRepositoryOwner":
			owner, _, _ := strings.Cut(headRepo, "/")
			return gqlOwner(owner)
		case "headRepository":
			owner, name, _ := strings.Cut(headRepo, "/")
			return gqlObject(func(f string, _ map[string]any) any {
				switch f {
				case "__typename":
					return "Repository"
				case "name":
					return name
				case "nameWithOwner":
					return headRepo
				case "owner":
					return gqlOwner(owner)
				case "url":
					return base + "/" + headRepo
				}
				return nil
			})
		}
		return nil
	}
}
