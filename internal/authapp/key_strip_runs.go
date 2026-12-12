package authapp

import (
	"context"
	"strings"
	"sync"

	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
)

// keyStripRuns holds the strips that revokes start after their fact is
// stored and published. Runs are not queued behind each other: a strip is
// idempotent and locks ~/.ssh in the Machine, so two for one tenant are safe.
type keyStripRuns struct {
	wg sync.WaitGroup
}

// wait returns once every started run has ended.
func (r *keyStripRuns) wait() { r.wg.Wait() }

// keyStripTenantTimeout bounds the strip of one tenant. A strip is one exec
// per running Machine, like the key write of a login, which gets the same
// time. Each tenant has its own: an allowlist removal strips every Shared
// Tenant of the user, and one with hung Machines must not use up the time of
// the ones after it.
var keyStripTenantTimeout = loginKeyRunTimeout

// stripRevokedKeys starts the strip of the tenants' revoked keys and returns
// at once. A revoke has already cut the key off where sshd reads the
// published file; the strip removes it from ~/.ssh/authorized_keys, which
// takes an exec per Machine and must not hold the admin's request open. Each
// Machine's result goes to the activity log. A tenant whose time ran out
// leaves one line that counts the Machines not asked. A run the Auth App
// does not finish is completed by `sc-adm tenant keys-migrate`.
func (h handler) stripRevokedKeys(requestCtx context.Context, tenants ...string) {
	if h.tenantMembers == nil || len(tenants) == 0 {
		return
	}
	logCtx := svclog.WithRecord(requestCtx, context.Background())
	h.keyStrips.wg.Add(1)
	go func() {
		defer h.keyStrips.wg.Done()
		for _, tenantName := range tenants {
			ctx, cancel := context.WithTimeout(logCtx, keyStripTenantTimeout)
			_ = svclog.Span(ctx, "revoke.strip_keys", func() error {
				rows, err := h.tenantMembers.StripRevokedKeys(ctx, h.admin.IncusProjectPrefix, tenantName)
				for _, row := range rows {
					svclog.Logf(ctx, "revoked keys of tenant %s: %s", tenantName, row.Text())
				}
				if err != nil {
					svclog.Logf(ctx, "revoked keys of tenant %s are not removed everywhere: %s (complete with: sc-adm tenant keys-migrate %s)", tenantName, strings.ReplaceAll(err.Error(), "\n", "; "), tenantName)
				}
				return err
			})
			cancel()
		}
	}()
}
