package authapp

import (
	"context"
	"errors"
	"fmt"
	"html/template"
	"net/http"
	"slices"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

var timeNow = time.Now

func (h handler) requireAdmin(r *http.Request) (User, error) {
	cookie, err := h.readCookie(r, sessionCookie)
	if err != nil {
		return User{}, fmt.Errorf("web session is required")
	}
	user, err := UserForSession(r.Context(), h.db, cookie.Value, timeNow())
	if err != nil {
		return User{}, err
	}
	if !user.SandcastleAdmin {
		return User{}, fmt.Errorf("Sandcastle Admin access is required")
	}
	svclog.SetUser(r.Context(), user.UserKey)
	return user, nil
}

func (h handler) adminAllowlist(w http.ResponseWriter, r *http.Request) {
	if _, err := h.requireAdmin(r); err != nil {
		http.Error(w, err.Error(), http.StatusForbidden)
		return
	}
	switch r.Method {
	case http.MethodGet:
		entries, err := listAllowlistEntries(r.Context(), h.db)
		if err != nil {
			http.Error(w, err.Error(), http.StatusInternalServerError)
			return
		}
		page := allowlistPage{Entries: entries}
		if h.oidcLogin != nil {
			page.OIDCName = h.oidcLogin.DisplayName()
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_ = allowlistTemplate.Execute(w, page)
	case http.MethodPost:
		username := strings.TrimSpace(r.FormValue("github_username"))
		if err := ValidateGitHubUsername(username); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		profile, err := h.githubClient.VerifyUsername(r.Context(), username)
		if err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		user, err := AllowlistGitHubUser(r.Context(), h.db, profile)
		if err != nil {
			http.Error(w, err.Error(), http.StatusInternalServerError)
			return
		}
		h.resumeUserKeys(r.Context(), user.UserKey)
		http.Redirect(w, r, "/admin/allowlist", http.StatusSeeOther)
	default:
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
	}
}

// adminAllowlistOIDC adds or links a user for OIDC login. The user key
// becomes the Personal Tenant name, so it follows GitHub username rules.
func (h handler) adminAllowlistOIDC(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	if _, err := h.requireAdmin(r); err != nil {
		http.Error(w, err.Error(), http.StatusForbidden)
		return
	}
	user, err := AllowlistOIDCUser(r.Context(), h.db, h.oidcLogin.config.Issuer, r.FormValue("user_key"), r.FormValue("email"), false)
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	h.resumeUserKeys(r.Context(), user.UserKey)
	http.Redirect(w, r, "/admin/allowlist", http.StatusSeeOther)
}

// adminAllowlistRemove takes a user off the Login Allowlist. The order makes
// a retry work: the user's keys are suspended and their certificate deleted
// before the allowlist row is cleared. A failure before that leaves the user
// listed, so the admin sees the removal did not happen and repeats it; every
// step can be repeated.
//
// The user's keys leave the Shared Tenants that list the user as a member.
// The Machines of the user's own Personal Tenant keep them.
func (h handler) adminAllowlistRemove(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	if _, err := h.requireAdmin(r); err != nil {
		http.Error(w, err.Error(), http.StatusForbidden)
		return
	}
	user, err := FindUser(r.Context(), h.db, strings.TrimSpace(r.FormValue("github_username")))
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	// The tenants come back with an error as well: they are the ones whose
	// keys were, or may have been, tombstoned, and they are stripped whatever
	// fails later.
	var suspendedIn []string
	var unrendered []string
	suspend := func() error {
		suspension, err := h.suspendUserKeys(r.Context(), user.UserKey)
		for _, tenantName := range suspension.Tenants {
			if !slices.Contains(suspendedIn, tenantName) {
				suspendedIn = append(suspendedIn, tenantName)
			}
		}
		if suspension.Unrendered != nil {
			unrendered = append(unrendered, strings.ReplaceAll(suspension.Unrendered.Error(), "\n", "; "))
		}
		return err
	}
	if err := suspend(); err != nil {
		h.stripRevokedKeys(r.Context(), suspendedIn...)
		http.Error(w, "the user is still allowlisted; repeat the removal: "+err.Error(), http.StatusBadGateway)
		return
	}
	if h.restricted != nil {
		plan, err := usertrust.PlanDeleteUser(user.UserKey)
		if err != nil {
			h.stripRevokedKeys(r.Context(), suspendedIn...)
			http.Error(w, err.Error(), http.StatusInternalServerError)
			return
		}
		if err := h.restricted.Delete(r.Context(), plan); err != nil {
			h.stripRevokedKeys(r.Context(), suspendedIn...)
			http.Error(w, "the user is still allowlisted; repeat the removal: "+err.Error(), http.StatusBadGateway)
			return
		}
	}
	if _, err := RemoveAllowlistedUser(r.Context(), h.db, user.GitHubUsernameNormalized); err != nil {
		h.stripRevokedKeys(r.Context(), suspendedIn...)
		http.Error(w, err.Error(), http.StatusInternalServerError)
		return
	}
	// Until the row was cleared the user could log in, and a login ends a
	// suspension. Suspending again now that no login resumes them closes
	// that window.
	err = suspend()
	h.stripRevokedKeys(r.Context(), suspendedIn...)
	if err != nil {
		http.Error(w, "the user is off the allowlist, but their keys may be back in a Shared Tenant; repeat the removal: "+err.Error(), http.StatusBadGateway)
		return
	}
	if len(unrendered) > 0 {
		// The removal is complete. What failed belongs to a Shared Tenant,
		// not to this user, and must not keep them on the list.
		detail := strings.Join(unrendered, "; ")
		svclog.Logf(r.Context(), "%s is off the Login Allowlist; a Shared Tenant did not render afterwards: %s", user.UserKey, detail)
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		fmt.Fprintf(w, "%s is off the Login Allowlist, their certificate is deleted and their keys are suspended and being removed from the Machines.\n\n"+
			"A Shared Tenant stored that and then failed to render its profiles, so a Machine created there now may still get the key until the tenant renders "+
			"(repair: sc-adm tenant rerender <tenant>, then sc-adm tenant keys-migrate <tenant>):\n%s\n", user.UserKey, detail)
		return
	}
	http.Redirect(w, r, "/admin/allowlist", http.StatusSeeOther)
}

func (h handler) suspendUserKeys(ctx context.Context, userKey string) (tenant.Suspension, error) {
	if h.tenantMembers == nil {
		return tenant.Suspension{}, nil
	}
	return h.tenantMembers.SuspendUserV2(ctx, h.admin.IncusProjectPrefix, userKey, h.userLoginKeys(ctx, userKey)...)
}

// resumeUserKeys ends the key suspension of a user who is allowlisted again.
// A failure does not undo the allowlisting: the user's next login runs this
// again and renders every Shared Tenant they are a member of.
//
// The allowlist row is read after the resume. A removal that ran between the
// caller's read of the row and this resume has suspended the user, cleared
// the row and suspended them a second time, and the resume then gave the
// keys back to a user who is off the list. Nothing would take them away
// again, so this does, also when the row cannot be read.
func (h handler) resumeUserKeys(ctx context.Context, userKey string) {
	if h.tenantMembers == nil {
		return
	}
	userKey = NormalizeGitHubUsername(userKey)
	if _, err := h.tenantMembers.ResumeUserV2(ctx, h.admin.IncusProjectPrefix, userKey); err != nil {
		svclog.Logf(ctx, "keys of %s are not restored in every Shared Tenant (the user's next sc login, or sc-adm tenant keys-sync, publishes them): %v", userKey, err)
	}
	if h.db == nil {
		return
	}
	user, err := FindUser(ctx, h.db, userKey)
	if err == nil && user.Allowlisted {
		return
	}
	// A row that cannot be read counts as off the list: keys given back by
	// mistake are access, and the user's next login resumes them.
	why := "left the Login Allowlist while their keys were restored"
	if err != nil {
		why = "has a Login Allowlist entry that could not be read after their keys were restored (" + err.Error() + ")"
	}
	suspension, err := h.suspendUserKeys(ctx, userKey)
	svclog.Logf(ctx, "%s %s; they are suspended again in %s", userKey, why, orNoTenants(suspension.Tenants))
	if err = errors.Join(err, suspension.Unrendered); err != nil {
		svclog.Logf(ctx, "keys of %s may still be granted in a Shared Tenant; remove the user from the Login Allowlist again: %s", userKey, strings.ReplaceAll(err.Error(), "\n", "; "))
	}
	h.stripRevokedKeys(ctx, suspension.Tenants...)
}

func orNoTenants(tenants []string) string {
	if len(tenants) == 0 {
		return "no Shared Tenant"
	}
	return strings.Join(tenants, ", ")
}

type allowlistPage struct {
	Entries  []allowlistEntry
	OIDCName string // "" when OIDC login is not configured
}

var allowlistTemplate = template.Must(template.New("allowlist").Parse(`<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <link rel="stylesheet" href="/style.css">
  <title>Sandcastle Login Allowlist</title>
</head>
<body>
  <main>
    <h1>Login Allowlist</h1>
    <p><a href="/">Home</a> · <a href="/logs">Activity log</a> · <a href="/admin/access">Tenant Access</a></p>
    <form method="post" action="/admin/allowlist">
      <label>GitHub Username <input name="github_username"></label>
      <button type="submit">Add</button>
    </form>
    {{if .OIDCName}}
    <h2>Add {{.OIDCName}} user</h2>
    <form method="post" action="/admin/allowlist/oidc">
      <label>User key <input name="user_key"></label>
      <label>Email <input name="email" type="email"></label>
      <button type="submit">Add</button>
    </form>
    <p>The user key is the Personal Tenant name. An existing user key keeps its GitHub login and gains {{.OIDCName}} login.</p>
    {{end}}
    <table>
      <thead><tr><th>User</th><th>GitHub ID</th><th>Email</th>{{if .OIDCName}}<th>GitHub login</th><th>{{.OIDCName}} email</th>{{end}}<th>Admin</th><th>Allowlisted</th></tr></thead>
      <tbody>
        {{range .Entries}}
        <tr>
          <td>{{.GitHubUsernameNormalized}}</td>
          <td>{{.GitHubAccountID}}</td>
          <td>{{.GitHubEmail}}</td>
          {{if $.OIDCName}}<td>{{.GitHubLogin}}</td><td>{{.OIDCEmail}}{{if .OIDCEmail}}{{if .OIDCBound}} (bound){{else}} (not yet signed in){{end}}{{end}}</td>{{end}}
          <td>{{.SandcastleAdmin}}</td>
          <td>{{.Allowlisted}}</td>
        </tr>
        {{end}}
      </tbody>
    </table>
  </main>
</body>
</html>
`))
