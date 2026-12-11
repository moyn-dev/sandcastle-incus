package authapp

import (
	"context"
	"net/http"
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

// keyStripRunTimeout bounds one detached run over all its tenants. A strip is
// one exec per running Machine, like the key write of a login, which gets the
// same time.
const keyStripRunTimeout = loginKeyRunTimeout

// stripRevokedKeys starts the strip of the tenants' revoked keys and returns
// at once. A revoke has already cut the key off where sshd reads the
// published file; the strip removes it from ~/.ssh/authorized_keys, which
// takes an exec per Machine and must not hold the admin's request open. Each
// Machine's result goes to the activity log. A run the Auth App does not
// finish is completed by `sc-adm tenant keys-migrate`.
func (h handler) stripRevokedKeys(r *http.Request, tenants ...string) {
	if h.tenantMembers == nil || len(tenants) == 0 {
		return
	}
	logCtx := svclog.WithRecord(r.Context(), context.Background())
	h.keyStrips.wg.Add(1)
	go func() {
		defer h.keyStrips.wg.Done()
		ctx, cancel := context.WithTimeout(logCtx, keyStripRunTimeout)
		defer cancel()
		for _, tenantName := range tenants {
			_ = svclog.Span(ctx, "revoke.strip_keys", func() error {
				rows, err := h.tenantMembers.StripRevokedKeys(ctx, h.admin.IncusProjectPrefix, tenantName)
				for _, row := range rows {
					svclog.Logf(ctx, "revoked keys of tenant %s: %s", tenantName, row.Text())
				}
				if err != nil {
					svclog.Logf(ctx, "revoked keys of tenant %s are not removed everywhere: %v (complete with: sc-adm tenant keys-migrate %s)", tenantName, err, tenantName)
				}
				return err
			})
		}
	}()
}
