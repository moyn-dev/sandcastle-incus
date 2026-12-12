package authapp

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// suffixClaimReconcileInterval is deliberately slow — DNS-suffix claims only
// churn on tenant create/delete, which is rare, and the claim's own UNIQUE
// constraint already guarantees correctness; this loop just garbage-collects
// claims orphaned by a tenant deleted out-of-band (e.g. `sc-adm tenant delete`,
// which runs against Incus and cannot reach the auth database).
const suffixClaimReconcileInterval = 5 * time.Minute

// pruneOrphanSuffixClaims releases every claim whose tenant is absent from live,
// with one guard: an EMPTY live set is never trusted. A genuinely empty install
// has no claims worth pruning, and refusing to prune here means a transient
// tenant-listing hiccup can never wipe the whole registry. Returns the count
// pruned.
func pruneOrphanSuffixClaims(ctx context.Context, db *sql.DB, live []string) (int, error) {
	if db == nil {
		return 0, nil
	}
	if len(live) == 0 {
		return 0, nil
	}
	return ReconcileDNSSuffixClaims(ctx, db, live)
}

// reconcileSuffixClaimsOnce lists the install's live tenants and prunes orphaned
// claims. A listing error aborts WITHOUT pruning (the guard above only covers an
// empty result; a hard error must not be read as "no tenants").
func (r HTTPRunner) reconcileSuffixClaimsOnce(ctx context.Context, db *sql.DB) (int, error) {
	if db == nil || r.Tenants == nil {
		return 0, nil
	}
	summaries, err := tenant.ListForPrefix(ctx, r.Tenants, r.Admin.IncusProjectPrefix)
	if err != nil {
		return 0, fmt.Errorf("list tenants for DNS suffix reconcile: %w", err)
	}
	live := make([]string, 0, len(summaries))
	for _, s := range summaries {
		if name := strings.TrimSpace(s.Tenant); name != "" {
			live = append(live, name)
		}
	}
	return pruneOrphanSuffixClaims(ctx, db, live)
}

// projectDomainClaimGC is the Project Domain half of the slow loop (ADR-0027
// §4.6): claims whose <tenant>/<project> is no longer a live app project are
// dropped (with the slice-6 release hook), and live projects carrying
// KeyV2Domain without a claim row are reported — once per project+domain —
// and never auto-claimed. The live set comes from the same tenant listing.
type projectDomainClaimGC struct {
	logged map[string]struct{}
	// droppedHostnames collects the Machine Public Hostnames the last pass
	// pruned (ADR-0028), for the loop to log.
	droppedHostnames []MachineHostname
}

// liveMachines lists every live machine of the install as
// "<tenant>/<project>/<machine>" for the hostname GC; nil when the runner
// has no machine store or the listing fails (then only vanished projects
// are pruned — a listing hiccup must never wipe live reservations).
func (r HTTPRunner) liveMachines(ctx context.Context, summaries []tenant.Summary) map[string]struct{} {
	if r.Machines == nil {
		return nil
	}
	live := map[string]struct{}{}
	for _, summary := range summaries {
		machines, err := r.Machines.ListMachines(ctx, summary)
		if err != nil {
			return nil
		}
		for _, m := range machines {
			live[summary.Tenant+"/"+m.Project+"/"+m.Name] = struct{}{}
		}
	}
	return live
}

// reconcileProjectDomainClaimsOnce returns the dropped claims and the newly
// seen unclaimed Incus keys. A listing error aborts without pruning.
func (r HTTPRunner) reconcileProjectDomainClaimsOnce(ctx context.Context, db *sql.DB, gc *projectDomainClaimGC) ([]ProjectDomainClaim, []string, error) {
	if db == nil || r.Tenants == nil {
		return nil, nil, nil
	}
	summaries, err := tenant.ListForPrefix(ctx, r.Tenants, r.Admin.IncusProjectPrefix)
	if err != nil {
		return nil, nil, fmt.Errorf("list tenants for project domain reconcile: %w", err)
	}
	liveProjects, liveDomains := liveProjectDomains(summaries)
	var releaseErrs []error
	dropped, err := ReconcileProjectDomainClaims(ctx, db, liveProjects, func(ctx context.Context, claim ProjectDomainClaim) {
		if rerr := onProjectDomainReleased(ctx, db, claim); rerr != nil {
			releaseErrs = append(releaseErrs, fmt.Errorf("release %s: %w", claim.Domain, rerr))
		}
	})
	if err != nil {
		return dropped, nil, err
	}
	if len(releaseErrs) > 0 {
		return dropped, nil, errors.Join(releaseErrs...)
	}
	// Machine Public Hostnames (ADR-0028): rows whose machine no longer
	// exists go too. The machine listing is best-effort — without one only
	// hostnames of vanished projects are pruned.
	liveMachines := r.liveMachines(ctx, summaries)
	droppedHostnames, err := ReconcileMachineHostnames(ctx, db, liveProjects, liveMachines, func(ctx context.Context, hostname MachineHostname) {
		if rerr := onMachineHostnameReleased(ctx, db, hostname); rerr != nil {
			releaseErrs = append(releaseErrs, fmt.Errorf("release hostname %s: %w", hostname.Hostname, rerr))
		}
	})
	if err != nil {
		return dropped, nil, err
	}
	for _, h := range droppedHostnames {
		gc.droppedHostnames = append(gc.droppedHostnames, h)
	}
	if len(releaseErrs) > 0 {
		return dropped, nil, errors.Join(releaseErrs...)
	}
	unclaimed, err := UnclaimedProjectDomains(ctx, db, liveDomains)
	if err != nil {
		return dropped, nil, err
	}
	var fresh []string
	for _, entry := range unclaimed {
		if _, seen := gc.logged[entry]; seen {
			continue
		}
		gc.logged[entry] = struct{}{}
		fresh = append(fresh, entry)
	}
	return dropped, fresh, nil
}

// liveProjectDomains derives the GC inputs from tenant summaries: every live
// project per tenant, and the Incus KeyV2Domain value per "<tenant>/<project>".
func liveProjectDomains(summaries []tenant.Summary) (map[string][]string, map[string]string) {
	liveProjects := map[string][]string{}
	liveDomains := map[string]string{}
	for _, s := range summaries {
		tenantName := strings.TrimSpace(s.Tenant)
		if tenantName == "" {
			continue
		}
		for _, p := range s.Projects {
			name := strings.TrimSpace(p.Name)
			if name == "" {
				continue
			}
			liveProjects[tenantName] = append(liveProjects[tenantName], name)
			if d := strings.TrimSpace(p.Domain); d != "" {
				liveDomains[tenantName+"/"+name] = d
			}
		}
	}
	return liveProjects, liveDomains
}

// backfillDefaultProjectDomainsOnce claims the Default Project Domain of
// Projects that have none (ADR-0036 decision 3), within the install's
// weekly budget. A listing error claims nothing.
func (r HTTPRunner) backfillDefaultProjectDomainsOnce(ctx context.Context, defaults defaultDomainClaimer) ([]ProjectDomainClaim, bool, error) {
	if r.Tenants == nil {
		return nil, false, nil
	}
	summaries, err := tenant.ListForPrefix(ctx, r.Tenants, r.Admin.IncusProjectPrefix)
	if err != nil {
		return nil, false, fmt.Errorf("list tenants for default project domain backfill: %w", err)
	}
	return defaults.backfill(ctx, summaries)
}

// runSuffixClaimReconcileLoop prunes orphaned DNS-suffix claims (and Project
// Domain claims, ADR-0027 §4.6) once at startup and then every
// suffixClaimReconcileInterval, until ctx is cancelled. With defaults set it
// also backfills Default Project Domains and kicks the zone reconciler when
// it claimed one. Errors are logged and the loop continues.
func (r HTTPRunner) runSuffixClaimReconcileLoop(ctx context.Context, db *sql.DB, logger *svclog.Logger, defaults *defaultDomainClaimer, kickZones func()) {
	gc := &projectDomainClaimGC{logged: map[string]struct{}{}}
	noZoneLogged := false
	run := func() {
		pruned, err := r.reconcileSuffixClaimsOnce(ctx, db)
		if err != nil {
			logger.Message(ctx, "ERROR", "auth-app DNS suffix claim reconcile: %v", err)
			return
		}
		if pruned > 0 {
			logger.Message(ctx, "INFO", "auth-app pruned %d orphaned DNS suffix claim(s)", pruned)
		}
		dropped, unclaimed, err := r.reconcileProjectDomainClaimsOnce(ctx, db, gc)
		if err != nil {
			logger.Message(ctx, "ERROR", "auth-app project domain claim reconcile: %v", err)
		}
		for _, claim := range dropped {
			logger.Message(ctx, "INFO", "auth-app pruned orphaned project domain claim %s (%s/%s)", claim.Domain, claim.Tenant, claim.Project)
		}
		for _, h := range gc.droppedHostnames {
			logger.Message(ctx, "INFO", "auth-app pruned orphaned machine hostname %s (%s/%s:%s)", h.Hostname, h.Tenant, h.Project, h.Machine)
		}
		gc.droppedHostnames = nil
		for _, entry := range unclaimed {
			logger.Message(ctx, "WARN", "auth-app project %s carries user.sandcastle.v2.domain without a claim; ignored (sc project set-domain claims it, unset-domain clears it)", entry)
		}
		if defaults == nil {
			return
		}
		claimed, blocked, err := r.backfillDefaultProjectDomainsOnce(ctx, *defaults)
		if blocked {
			logger.Message(ctx, "WARN", "auth-app default project domains: %v; Projects without a domain wait for a later pass", errDefaultDomainBudget)
		}
		switch {
		case errors.Is(err, errNoZoneForAuthHostname):
			if !noZoneLogged {
				logger.Message(ctx, "WARN", "auth-app default project domains: no Public DNS Zone covers the Auth Hostname %s; nothing claimed (sc-adm public-dns-zone add registers one)", defaults.authHostname)
				noZoneLogged = true
			}
		case err != nil:
			logger.Message(ctx, "ERROR", "auth-app default project domain backfill: %v", err)
		}
		if !errors.Is(err, errNoZoneForAuthHostname) {
			noZoneLogged = false
		}
		for _, claim := range claimed {
			logger.Message(ctx, "INFO", "auth-app claimed default project domain %s for %s/%s", claim.Domain, claim.Tenant, claim.Project)
		}
		if len(claimed) > 0 && kickZones != nil {
			kickZones()
		}
	}
	run()
	ticker := time.NewTicker(suffixClaimReconcileInterval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			run()
		}
	}
}
