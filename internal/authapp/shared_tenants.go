package authapp

import (
	"context"
	"fmt"
	"net/http"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

// TenantHeader carries the CLI's Current Tenant on every tenant-plane request
// (docs/spec/shared-tenants.md). Absent, a request acts on the caller's
// Personal Tenant — exactly the pre-Shared-Tenant behaviour — so a client
// that never sends it is unaffected.
const TenantHeader = "X-Sandcastle-Tenant"

// requestTenantHint returns the request's Current Tenant, or fallback when
// the client sent none. It does NOT authorize; requestTenant does.
func (h handler) requestTenantHint(r *http.Request, fallback string) string {
	if v := strings.TrimSpace(r.Header.Get(TenantHeader)); v != "" {
		return v
	}
	return fallback
}

// requestTenant resolves and authorizes the tenant a tenant-plane request
// acts on: the X-Sandcastle-Tenant header when present (a Shared Tenant the
// caller is a member of, or their own), else the caller's Personal Tenant.
func (h handler) requestTenant(r *http.Request, user User) (string, error) {
	tenantName := h.requestTenantHint(r, "")
	if tenantName == "" {
		return user.UserKey, nil
	}
	if err := h.authorizeWorkloadTenant(r.Context(), user.UserKey, tenantName); err != nil {
		return "", err
	}
	return tenantName, nil
}

// tenantGrantPlan is the certificate grant for one user on one tenant,
// covering the tenant's infra project and EVERY app project it has today
// (not just "default": a tenant's initial project may carry another name,
// and later projects exist beside it).
func (h handler) tenantGrantPlan(summary tenant.Summary, userKey string) (usertrust.UserPlan, error) {
	// GitHub-username tenants may start with a digit, which the strict tenant
	// reference rejects; the Personal (GitHub username) naming accepts them
	// and yields the same <prefix>-<tenant> project name.
	personal := summary.Personal || naming.ValidateTenantName(summary.Tenant) != nil
	return usertrust.PlanTenantGrant(h.admin, usertrust.TenantAccessRequest{
		Tenant:      summary.Tenant,
		User:        userKey,
		Personal:    personal,
		AppProjects: summary.ProjectShortNames(),
	})
}

// grantCertificate extends the user's restricted certificate with the plan's
// projects, fingerprint-first: the client certificate a device login recorded
// is the one live identity, so extend exactly that entry when it is known and
// fall back to the name-based grant otherwise (a login predating the record).
func (h handler) grantCertificate(ctx context.Context, plan usertrust.UserPlan, userKey string) error {
	if h.db != nil {
		if pem, _ := GetUserClientCertificate(ctx, h.db, userKey); strings.TrimSpace(pem) != "" {
			if ensurer, ok := h.tenantAccess.(interface {
				EnsureClientCertificate(context.Context, string, usertrust.UserPlan) (bool, error)
			}); ok {
				if found, err := ensurer.EnsureClientCertificate(ctx, pem, plan); err != nil {
					return err
				} else if found {
					return nil
				}
			}
		}
	}
	return usertrust.GrantMember(ctx, h.tenantAccess, h.admin, plan, userKey)
}

// grantTenantMembership is the whole "add a Tenant Member" transition:
// certificate scope, membership metadata (which re-renders the profiles), and
// the member's login key on every running machine. It is idempotent.
func (h handler) grantTenantMembership(r *http.Request, summary tenant.Summary, userKey string) error {
	ctx := r.Context()
	userKey = NormalizeGitHubUsername(userKey)
	if summary.Tenant == userKey {
		return fmt.Errorf("user %s owns tenant %s; nothing to grant", userKey, summary.Tenant)
	}
	plan, err := h.tenantGrantPlan(summary, userKey)
	if err != nil {
		return err
	}
	if err := h.grantCertificate(ctx, plan, userKey); err != nil {
		return err
	}
	if h.tenantMembers != nil {
		if _, err := h.tenantMembers.AddTenantMemberV2(ctx, h.admin.IncusProjectPrefix, summary.Tenant, userKey); err != nil {
			return err
		}
	}
	return h.reconcileMemberKeyOnMachines(ctx, summary, userKey)
}

// revokeTenantMembership reverses grantTenantMembership: certificate scope,
// then membership metadata, which tombstones the member's keys and publishes
// the key file without them. The keys are then removed from the tenant's
// running Machines in the background.
func (h handler) revokeTenantMembership(r *http.Request, summary tenant.Summary, userKey string) error {
	ctx := r.Context()
	userKey = NormalizeGitHubUsername(userKey)
	plan, err := h.tenantGrantPlan(summary, userKey)
	if err != nil {
		return err
	}
	if err := usertrust.RevokeMember(ctx, h.tenantAccess, h.admin, plan, userKey); err != nil {
		return err
	}
	if h.tenantMembers == nil {
		return nil
	}
	if _, err := h.tenantMembers.RemoveTenantMemberV2(ctx, h.admin.IncusProjectPrefix, summary.Tenant, userKey, h.userLoginKeys(ctx, userKey)...); err != nil {
		return err
	}
	h.stripRevokedKeys(ctx, summary.Tenant)
	return nil
}

// userLoginKeys is the user's key in the users table, the one the
// per-Machine key write puts on Machines. A removal tombstones it beside the
// keys of the user's Personal Tenant.
func (h handler) userLoginKeys(ctx context.Context, userKey string) []string {
	if h.db == nil {
		return nil
	}
	key, err := GetUserSSHKey(ctx, h.db, userKey)
	if err != nil || strings.TrimSpace(key.PublicKey) == "" {
		return nil
	}
	return []string{key.PublicKey}
}

// memberKeyGranted reports whether the per-Machine key write may put the
// user's key on the Machines of a Shared Tenant now. That write is older than
// the Tenant Authorized Keys and asks nobody whether a key is granted, so
// without this it writes the key of a user who was taken off the Login
// Allowlist, or revoked from the tenant, back into ~/.ssh behind the strip.
// The user must be on the Login Allowlist (a user without a Personal Tenant
// has no suspension to read), not suspended, and a member of the tenant in a
// fresh read. An answer that cannot be read counts as not granted and comes
// back as the error: a key written by mistake is access, one left out is a
// warning.
func (h handler) memberKeyGranted(ctx context.Context, tenantName string, userKey string) (bool, error) {
	unread := func(what string, err error) (bool, error) {
		return false, fmt.Errorf("the key of %s was not written to Shared Tenant %s, because %s could not be read: %w", userKey, tenantName, what, err)
	}
	if h.db != nil {
		user, err := FindUser(ctx, h.db, userKey)
		if err != nil {
			return unread("their Login Allowlist entry", err)
		}
		if !user.Allowlisted {
			return false, nil
		}
	}
	if h.tenantMembers != nil {
		suspended, err := h.tenantMembers.UserSuspendedV2(ctx, h.admin.IncusProjectPrefix, userKey)
		if err != nil {
			return unread("their suspension", err)
		}
		if suspended {
			return false, nil
		}
	}
	if h.tenants == nil {
		return true, nil
	}
	summaries, err := tenant.ListForPrefix(ctx, h.tenants, h.admin.IncusProjectPrefix)
	if err != nil {
		return unread("its members", err)
	}
	for _, summary := range summaries {
		if summary.Tenant == tenantName {
			return summary.IsMember(userKey), nil
		}
	}
	return false, nil
}

// stripKeysWithdrawnMeanwhile runs after a per-Machine key write. A removal
// or revoke that landed while the write ran has stripped Machines the write
// reached afterwards, and nothing strips them again. It asks once more for
// each tenant written to and starts a strip of those that no longer grant
// the key.
func (h handler) stripKeysWithdrawnMeanwhile(ctx context.Context, userKey string, written []string) {
	var withdrawn []string
	for _, tenantName := range written {
		if granted, _ := h.memberKeyGranted(ctx, tenantName, userKey); !granted {
			withdrawn = append(withdrawn, tenantName)
		}
	}
	if len(withdrawn) == 0 {
		return
	}
	svclog.Logf(ctx, "the keys of %s were withdrawn while their key was written to %s; the revoked keys are removed there again", userKey, strings.Join(withdrawn, ", "))
	h.stripRevokedKeys(ctx, withdrawn...)
}

// reconcileMemberKeyOnMachines enrols the member's recorded login key on the
// tenant's running machines (new machines get it from the re-rendered
// profile). No recorded key — a login predating key upload — is not an error.
func (h handler) reconcileMemberKeyOnMachines(ctx context.Context, summary tenant.Summary, userKey string) error {
	if h.machineSSHKeys == nil || h.db == nil {
		return nil
	}
	key, err := GetUserSSHKey(ctx, h.db, userKey)
	if err != nil || strings.TrimSpace(key.PublicKey) == "" {
		return nil
	}
	if granted, err := h.memberKeyGranted(ctx, summary.Tenant, userKey); !granted {
		if err == nil {
			svclog.Logf(ctx, "the key of %s is written to no Machine of %s: the user is off the Login Allowlist, suspended or not a member", userKey, summary.Tenant)
		}
		return err
	}
	err = h.machineSSHKeys.ReconcileUserSSHKey(ctx, summary, userKey, key.PublicKey)
	h.stripKeysWithdrawnMeanwhile(ctx, userKey, []string{summary.Tenant})
	if err != nil {
		return fmt.Errorf("reconcile User SSH Public Key of %s on tenant %s: %w", userKey, summary.Tenant, err)
	}
	return nil
}

// reconcileMemberSSHKeys runs at device login, after the user's key was
// stored: every Shared Tenant the user is a member of re-renders its profiles
// (the member's Personal Tenant now carries the rotated key) and enrols the
// key on its running machines. Best effort per tenant; the first failure is
// returned after the others were attempted.
//
// The walk took more than 100 s on a real install, so whether the key is
// still granted is asked before every tenant and once more at the end.
func (h handler) reconcileMemberSSHKeys(ctx context.Context, userKey string, publicKey string) error {
	if h.tenants == nil || strings.TrimSpace(publicKey) == "" {
		return nil
	}
	summaries, err := tenant.ListForPrefix(ctx, h.tenants, h.admin.IncusProjectPrefix)
	if err != nil {
		return fmt.Errorf("list tenants for member SSH key reconciliation: %w", err)
	}
	userKey = NormalizeGitHubUsername(userKey)
	var firstErr error
	var written []string
	for _, summary := range summaries {
		if summary.Tenant == userKey || !summary.IsMember(userKey) {
			continue
		}
		if granted, err := h.memberKeyGranted(ctx, summary.Tenant, userKey); !granted {
			if firstErr == nil {
				firstErr = err
			}
			continue
		}
		written = append(written, summary.Tenant)
		if h.tenantMembers != nil {
			if err := h.tenantMembers.RenderTenantProfilesV2(ctx, h.admin.IncusProjectPrefix, summary.Tenant); err != nil && firstErr == nil {
				firstErr = fmt.Errorf("re-render profiles of shared tenant %s: %w", summary.Tenant, err)
			}
		}
		if h.machineSSHKeys != nil {
			if err := h.machineSSHKeys.ReconcileUserSSHKey(ctx, summary, userKey, publicKey); err != nil && firstErr == nil {
				firstErr = fmt.Errorf("reconcile User SSH Public Key on shared tenant %s: %w", summary.Tenant, err)
			}
		}
	}
	h.stripKeysWithdrawnMeanwhile(ctx, userKey, written)
	return firstErr
}

// extendMemberCertificates grants a freshly created project to every OTHER
// Tenant Member's recorded certificate, so `sc project create` by one member
// is usable by all. Failures are logged, not fatal: the project exists, and a
// member without a recorded certificate is covered by their next login.
func (h handler) extendMemberCertificates(r *http.Request, tenantName string, actor string, incusProject string) {
	if h.tenantAccess == nil || h.tenants == nil || strings.TrimSpace(incusProject) == "" {
		return
	}
	summary, err := h.findTenantSummary(r, tenantName)
	if err != nil || len(summary.Members) == 0 {
		return
	}
	actor = NormalizeGitHubUsername(actor)
	for _, member := range append([]string{summary.Tenant}, summary.Members...) {
		if member == actor {
			continue
		}
		plan := usertrust.UserPlan{
			User:            member,
			CertificateName: usertrust.RestrictedInstallName(h.admin.IncusProjectPrefix, member),
			RemoteName:      usertrust.RemoteInstallName(h.admin.IncusProjectPrefix, member),
			Restricted:      true,
			Projects:        []string{incusProject},
			Description:     "Sandcastle v2 tenant " + summary.Tenant,
		}
		if err := h.grantCertificate(r.Context(), plan, member); err != nil {
			svclog.Logf(r.Context(), "shared tenant %s: could not extend %s's certificate with %s: %v", summary.Tenant, member, incusProject, err)
		}
	}
}
