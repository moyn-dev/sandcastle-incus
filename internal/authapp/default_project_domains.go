package authapp

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/domain"
	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// Default Project Domains (ADR-0036 decisions 3 and 4) are an install-level
// opt-in (`auth-app serve --default-project-domains`). When on, a Project
// without an explicit Project Domain claims
// `<project>.<Tenant DNS Suffix>.<Auth Hostname>` through the same claim and
// Incus write as set-domain.

// defaultDomainWeeklyBudget caps the new default claims the install makes in
// any 7 days, across project creation, first login and the backfill. Each
// new claim orders one Project Certificate, and every install under the same
// registered domain shares Let's Encrypt's 50 new certificates per week.
const defaultDomainWeeklyBudget = 10

const defaultDomainBudgetWindow = 7 * 24 * time.Hour

// errDefaultDomainBudget reports that the weekly budget is spent; the
// backfill claims the Project once older claims leave the window.
var errDefaultDomainBudget = fmt.Errorf("the weekly budget of %d new default project domains is spent", defaultDomainWeeklyBudget)

// errNoDefaultProjectDomain reports that a Project has no derivable Default
// Project Domain (an invalid label, or a name over the DNS length limit).
var errNoDefaultProjectDomain = errors.New("no default project domain can be derived")

// DefaultProjectDomain derives `<project>.<suffix>.<authHostname>`, lower
// case. It reports false when any label is invalid or the name exceeds 253
// characters.
func DefaultProjectDomain(project, suffix, authHostname string) (string, bool) {
	parts := []string{project, suffix, authHostname}
	for i, part := range parts {
		parts[i] = strings.Trim(strings.ToLower(strings.TrimSpace(part)), ".")
		if parts[i] == "" {
			return "", false
		}
	}
	name, err := domain.NormalizeProjectDomain(strings.Join(parts, "."))
	if err != nil || len(name) > 253 {
		return "", false
	}
	for _, label := range strings.Split(name, ".") {
		if len(label) > 63 {
			return "", false
		}
	}
	return name, true
}

// defaultDomainClaimer claims Default Project Domains for the handler (project
// creation, first login, unset-domain) and for the backfill in the slow loop.
type defaultDomainClaimer struct {
	db              *sql.DB
	projects        TenantProjectDomainManager
	authHostname    string
	routeBaseDomain string
	// routing picks the routing of a fresh default claim (#376).
	routing newClaimRouting
}

// claim reserves tenant/project's Default Project Domain and stamps it on the
// Incus project, like set-domain: DB first, Incus second. A project that
// already holds its default has the key re-stamped, which heals a key lost
// to a failed write; one with an explicit domain is refused with
// ErrProjectHasExplicitDomain. Callers reach it only for a project whose
// Incus key does not already name a domain.
// created reports a new claim (one more Project Certificate to order).
func (c defaultDomainClaimer) claim(ctx context.Context, tenantName, project, suffix, userKey string) (claim ProjectDomainClaim, created bool, err error) {
	claim, previous, created, err := c.reserve(ctx, tenantName, project, suffix, userKey)
	if err != nil {
		return ProjectDomainClaim{}, false, err
	}
	if !created {
		return claim, false, c.projects.SetProjectDomain(ctx, tenantName, project, claim.Domain)
	}
	if err := c.stamp(ctx, claim, previous); err != nil {
		return claim, true, err
	}
	return claim, true, logDefaultDomainClaim(ctx, c.db, claim)
}

// migrateDefaultDomainClaimLog creates the append-only record of default
// claims the weekly budget counts. A Project's claim row goes with the
// Project, but the certificate it ordered stays ordered. A database from
// before the log seeds it from the default claims it holds.
func migrateDefaultDomainClaimLog(ctx context.Context, db *sql.DB) error {
	if _, err := db.ExecContext(ctx, `
CREATE TABLE IF NOT EXISTS default_domain_claim_log (
    tenant     TEXT NOT NULL,
    project    TEXT NOT NULL,
    domain     TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS default_domain_claim_log_created_at ON default_domain_claim_log(created_at);
INSERT INTO default_domain_claim_log (tenant, project, domain, created_at)
SELECT tenant, project, domain, created_at FROM project_domain_claims
WHERE is_default = 1 AND NOT EXISTS (SELECT 1 FROM default_domain_claim_log);
`); err != nil {
		return fmt.Errorf("migrate default domain claim log: %w", err)
	}
	return nil
}

// logDefaultDomainClaim records a new default claim once its Incus write
// succeeded, the point from which its certificate is ordered. A claim
// rolled back after a failed write orders nothing and is not counted.
func logDefaultDomainClaim(ctx context.Context, db *sql.DB, claim ProjectDomainClaim) error {
	if _, err := db.ExecContext(ctx, `INSERT INTO default_domain_claim_log (tenant, project, domain, created_at) VALUES (?, ?, ?, ?)`,
		claim.Tenant, claim.Project, claim.Domain, timeNow().UTC().Format(time.RFC3339)); err != nil {
		return fmt.Errorf("log default project domain claim: %w", err)
	}
	return nil
}

// reserve writes the default claim row. created is false when the project
// already held it.
func (c defaultDomainClaimer) reserve(ctx context.Context, tenantName, project, suffix, userKey string) (claim ProjectDomainClaim, previous *ProjectDomainClaim, created bool, err error) {
	if c.db == nil || c.projects == nil {
		return ProjectDomainClaim{}, nil, false, errors.New(projectDomainsUnavailableMessage)
	}
	name, ok := DefaultProjectDomain(project, suffix, c.authHostname)
	if !ok {
		return ProjectDomainClaim{}, nil, false, errNoDefaultProjectDomain
	}
	if err := c.checkBudget(ctx, tenantName, project, name); err != nil {
		return ProjectDomainClaim{}, nil, false, err
	}
	routing, _ := c.routing.pick(ctx, tenantName, project)
	claim, previous, err = ClaimProjectDomain(ctx, c.db, ClaimProjectDomainRequest{
		Routing:         routing,
		Domain:          name,
		Tenant:          tenantName,
		Project:         project,
		UserKey:         userKey,
		AuthHostname:    c.authHostname,
		RouteBaseDomain: c.routeBaseDomain,
		AdminView:       true,
		Default:         true,
	})
	var already *ProjectDomainAlreadyClaimedError
	if errors.As(err, &already) {
		return claim, nil, false, nil
	}
	if err != nil {
		return ProjectDomainClaim{}, nil, false, err
	}
	return claim, previous, true, nil
}

// checkBudget refuses a new default claim once defaultDomainWeeklyBudget of
// them were logged in the window, released ones included. A project already
// holding name orders nothing and passes. Two claimers racing the last slot can both pass; the
// budget sits far enough below Let's Encrypt's limit to absorb that.
func (c defaultDomainClaimer) checkBudget(ctx context.Context, tenantName, project, name string) error {
	since := timeNow().UTC().Add(-defaultDomainBudgetWindow).Format(time.RFC3339)
	var recent int
	if err := c.db.QueryRowContext(ctx, `SELECT COUNT(*) FROM default_domain_claim_log WHERE created_at > ?`, since).Scan(&recent); err != nil {
		return fmt.Errorf("count recent default project domains: %w", err)
	}
	if recent < defaultDomainWeeklyBudget {
		return nil
	}
	held, found, err := GetProjectDomainClaim(ctx, c.db, tenantName, project)
	if err != nil {
		return err
	}
	if found && held.Default && held.Domain == name {
		return nil
	}
	return errDefaultDomainBudget
}

// errDefaultDomainSuperseded reports that a set-domain replaced the default
// claim between its reservation and its Incus write; the explicit domain wins.
var errDefaultDomainSuperseded = errors.New("default project domain claim was superseded by set-domain")

// stamp writes a freshly reserved default claim to the Incus project. It
// re-reads the claim first, so a set-domain that landed after the
// reservation is never overwritten in Incus, and on an Incus failure it
// releases the claim only while it is still this default (restoring a
// replaced default then).
func (c defaultDomainClaimer) stamp(ctx context.Context, claim ProjectDomainClaim, previous *ProjectDomainClaim) error {
	current, found, err := GetProjectDomainClaim(ctx, c.db, claim.Tenant, claim.Project)
	if err != nil {
		return err
	}
	if !found || current.Domain != claim.Domain || !current.Default {
		return errDefaultDomainSuperseded
	}
	if err := c.projects.SetProjectDomain(ctx, claim.Tenant, claim.Project, claim.Domain); err != nil {
		released, releaseErr := releaseDefaultProjectDomainClaim(ctx, c.db, claim)
		if releaseErr != nil {
			return fmt.Errorf("%w (and could not release the default project domain claim: %v)", err, releaseErr)
		}
		if released && previous != nil {
			if restoreErr := restoreProjectDomainClaim(ctx, c.db, *previous); restoreErr != nil {
				return fmt.Errorf("%w (and could not restore the previous claim %s: %v)", err, previous.Domain, restoreErr)
			}
		}
		return err
	}
	if previous != nil && previous.Domain != claim.Domain {
		if err := onProjectDomainReleased(ctx, c.db, *previous); err != nil {
			svclog.Logf(ctx, "default project domain %s replaced %s with cleanup errors: %v", claim.Domain, previous.Domain, err)
		}
	}
	return nil
}

// releaseDefaultProjectDomainClaim deletes claim's row only while the project
// still holds exactly that default, so a concurrent set-domain survives a
// default's rollback.
func releaseDefaultProjectDomainClaim(ctx context.Context, db *sql.DB, claim ProjectDomainClaim) (bool, error) {
	result, err := db.ExecContext(ctx, `DELETE FROM project_domain_claims WHERE tenant = ? AND project = ? AND domain = ? AND is_default = 1`, claim.Tenant, claim.Project, claim.Domain)
	if err != nil {
		return false, fmt.Errorf("release default project domain claim: %w", err)
	}
	n, err := result.RowsAffected()
	return n > 0, err
}

// backfill claims the Default Project Domain of live Projects that carry no
// Incus domain key and hold no claim, or hold a default claim whose key went
// missing. It is idempotent: a pass over a converged install claims nothing.
// blocked reports that the weekly budget stopped it. Without a Public DNS
// Zone covering the Auth Hostname it claims nothing and returns
// errNoZoneForAuthHostname.
func (c defaultDomainClaimer) backfill(ctx context.Context, summaries []tenant.Summary) (made []ProjectDomainClaim, blocked bool, err error) {
	zones, err := listPublicDNSZoneNames(ctx, c.db)
	if err != nil {
		return nil, false, err
	}
	if !zoneCovers(zones, c.authHostname) {
		return nil, false, errNoZoneForAuthHostname
	}
	claims, err := listProjectDomainClaims(ctx, c.db)
	if err != nil {
		return nil, false, err
	}
	explicit := make(map[string]struct{}, len(claims))
	for _, claim := range claims {
		if !claim.Default {
			explicit[claim.Tenant+"/"+claim.Project] = struct{}{}
		}
	}
	var errs []error
	for _, s := range summaries {
		tenantName := strings.TrimSpace(s.Tenant)
		for _, p := range s.Projects {
			project := strings.TrimSpace(p.Name)
			if tenantName == "" || project == "" || strings.TrimSpace(p.Domain) != "" {
				continue
			}
			if _, ok := explicit[tenantName+"/"+project]; ok {
				continue
			}
			claim, created, err := c.claim(ctx, tenantName, project, s.DNSSuffix, "")
			if errors.Is(err, errDefaultDomainBudget) {
				blocked = true
				continue
			}
			if err != nil {
				if !errors.Is(err, errNoDefaultProjectDomain) && !errors.Is(err, errDefaultDomainSuperseded) {
					errs = append(errs, fmt.Errorf("%s/%s: %w", tenantName, project, err))
				}
				continue
			}
			if created {
				made = append(made, claim)
			}
		}
	}
	return made, blocked, errors.Join(errs...)
}

var errNoZoneForAuthHostname = errors.New("no Public DNS Zone covers the Auth Hostname")

func zoneCovers(zones []string, name string) bool {
	name = strings.Trim(strings.ToLower(strings.TrimSpace(name)), ".")
	for _, zone := range zones {
		if name != "" && (name == zone || strings.HasSuffix(name, "."+zone)) {
			return true
		}
	}
	return false
}

// defaultDomains returns the handler's claimer, or false when the install has
// Default Project Domains off or no Incus seam for them.
func (h handler) defaultDomains() (defaultDomainClaimer, bool) {
	if !h.defaultProjectDomains || h.projectDomains == nil {
		return defaultDomainClaimer{}, false
	}
	return defaultDomainClaimer{db: h.db, projects: h.projectDomains, authHostname: h.authHostname, routeBaseDomain: h.routeBase(), routing: h.claimRouting()}, true
}

// tenantDNSSuffix reads the tenant's Tenant DNS Suffix from Incus, the source
// every Machine's private name is built from, and the Incus domain key of
// project ("" when it carries none).
func (h handler) tenantDNSSuffix(ctx context.Context, tenantName, project string) (suffix string, incusDomain string, err error) {
	if h.tenants == nil {
		return "", "", errors.New("tenant listing is not available on this deployment")
	}
	summaries, err := tenant.ListForPrefix(ctx, h.tenants, h.admin.IncusProjectPrefix)
	if err != nil {
		return "", "", err
	}
	for _, s := range summaries {
		if s.Tenant != tenantName {
			continue
		}
		for _, p := range s.Projects {
			if p.Name == project {
				incusDomain = strings.TrimSpace(p.Domain)
			}
		}
		return s.DNSSuffix, incusDomain, nil
	}
	return "", "", fmt.Errorf("tenant %q not found", tenantName)
}

// claimDefaultProjectDomain claims the Default Project Domain of a Project
// that holds no domain, when the install has them on. A Project whose Incus
// key already names a domain is left alone. A failure is logged, never
// returned: the backfill retries on its next pass.
func (h handler) claimDefaultProjectDomain(ctx context.Context, tenantName, project, userKey string) (ProjectDomainClaim, bool) {
	claimer, ok := h.defaultDomains()
	if !ok {
		return ProjectDomainClaim{}, false
	}
	suffix, incusDomain, err := h.tenantDNSSuffix(ctx, tenantName, project)
	if err == nil && incusDomain != "" {
		return ProjectDomainClaim{}, false
	}
	if err == nil {
		var claim ProjectDomainClaim
		if claim, _, err = claimer.claim(ctx, tenantName, project, suffix, userKey); err == nil {
			h.kickZoneReconcile()
			return claim, true
		}
	}
	if errors.Is(err, errDefaultDomainBudget) {
		svclog.Logf(ctx, "default project domain for %s/%s deferred: %v; the backfill claims it later", tenantName, project, err)
		return ProjectDomainClaim{}, false
	}
	svclog.Logf(ctx, "default project domain for %s/%s not claimed: %v", tenantName, project, err)
	return ProjectDomainClaim{}, false
}
