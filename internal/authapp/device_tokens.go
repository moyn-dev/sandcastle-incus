package authapp

import (
	"context"
	"database/sql"
	"fmt"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
)

// A device login's enrollment token (#133). Each provision run of a login
// used to mint a new Incus token, and a login waiting for its sidecar to join
// the tailnet provisions on every poll, so tokens piled up and none was ever
// removed. Now a login records its token's Incus operation, later polls reuse
// it, and the token is removed once the login has ended without using it.

// deviceTokenReapGrace is how long a login whose expiry has passed must go
// unpolled before its token counts as unused. An approved login stays usable
// past its expiry: a client waiting for the tailnet polls every few seconds
// for up to ~25 minutes, and enrollment may prompt the person afterwards.
const deviceTokenReapGrace = 15 * time.Minute

// deviceTokenReapInterval is how often the Auth App looks for ended logins.
const deviceTokenReapInterval = time.Minute

func deviceTokenOperation(ctx context.Context, db *sql.DB, deviceCode string) (string, error) {
	var operation string
	err := db.QueryRowContext(ctx, "SELECT token_operation FROM device_logins WHERE device_code = ?", strings.TrimSpace(deviceCode)).Scan(&operation)
	if err != nil {
		return "", fmt.Errorf("read device login token: %w", err)
	}
	return operation, nil
}

func recordDeviceTokenOperation(ctx context.Context, db *sql.DB, deviceCode string, operation string) error {
	if _, err := db.ExecContext(ctx, "UPDATE device_logins SET token_operation = ? WHERE device_code = ?", operation, strings.TrimSpace(deviceCode)); err != nil {
		return fmt.Errorf("record device login token: %w", err)
	}
	return nil
}

// tokenRemover is the remover behind the handler's provisioner, if any.
func (h handler) tokenRemover() (TokenRemover, bool) {
	return provisionerTokenRemover(h.provisioner)
}

func provisionerTokenRemover(provisioner PersonalTenantProvisioner) (TokenRemover, bool) {
	if remover, ok := provisioner.(TokenRemover); ok {
		return remover, true
	}
	if typed, ok := provisioner.(Provisioner); ok {
		remover, ok := typed.Trust.(TokenRemover)
		return remover, ok
	}
	return nil, false
}

// ReapDeviceLoginTokens removes the enrollment tokens of device logins that
// have ended: their expiry has passed and nothing polled them for
// deviceTokenReapGrace. A redeemed token is already gone, so removing it is a
// no-op. It returns how many tokens it cleared. Only tokens this install
// recorded are touched, never an admin's or another install's.
func ReapDeviceLoginTokens(ctx context.Context, db *sql.DB, remover TokenRemover, now time.Time) (int, error) {
	nowText := now.UTC().Format(time.RFC3339)
	idleSince := now.Add(-deviceTokenReapGrace).UTC().Format(time.RFC3339)
	rows, err := db.QueryContext(ctx, `
SELECT device_code, token_operation FROM device_logins
WHERE token_operation != '' AND expires_at < ? AND (last_poll_at = '' OR last_poll_at < ?)
`, nowText, idleSince)
	if err != nil {
		return 0, fmt.Errorf("list ended device logins: %w", err)
	}
	type ended struct{ deviceCode, operation string }
	var logins []ended
	for rows.Next() {
		var login ended
		if err := rows.Scan(&login.deviceCode, &login.operation); err != nil {
			rows.Close()
			return 0, err
		}
		logins = append(logins, login)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return 0, err
	}
	cleared := 0
	var firstErr error
	for _, login := range logins {
		// Clear first, and only while the login is still ended and still
		// names this token: a poll that lands meanwhile keeps its token, and
		// a provision that recorded a new token keeps that one.
		result, err := db.ExecContext(ctx, `
UPDATE device_logins SET token_operation = ''
WHERE device_code = ? AND token_operation = ? AND (last_poll_at = '' OR last_poll_at < ?)
`, login.deviceCode, login.operation, idleSince)
		if err != nil {
			if firstErr == nil {
				firstErr = err
			}
			continue
		}
		if n, _ := result.RowsAffected(); n == 0 {
			continue
		}
		if err := remover.DeleteToken(ctx, login.operation); err != nil {
			// Put the record back so the next pass retries, unless a
			// provision recorded another token meanwhile.
			_, _ = db.ExecContext(ctx, "UPDATE device_logins SET token_operation = ? WHERE device_code = ? AND token_operation = ''", login.operation, login.deviceCode)
			if firstErr == nil {
				firstErr = err
			}
			continue
		}
		cleared++
	}
	return cleared, firstErr
}

func runDeviceTokenReapLoop(ctx context.Context, db *sql.DB, logger *svclog.Logger, remover TokenRemover) {
	reap := func() {
		cleared, err := ReapDeviceLoginTokens(ctx, db, remover, timeNow())
		if err != nil {
			logger.Message(ctx, "ERROR", "auth-app device token reap: %v", err)
		}
		if cleared > 0 {
			logger.Message(ctx, "INFO", "auth-app device token reap: removed %d unused enrollment token(s)", cleared)
		}
	}
	ticker := time.NewTicker(deviceTokenReapInterval)
	defer ticker.Stop()
	reap()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			reap()
		}
	}
}
