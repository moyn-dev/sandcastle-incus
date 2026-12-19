package store

import (
	"context"
	"database/sql"
	"errors"
	"time"
)

// Subscription is one requester following one job. It resolves exactly
// once: delivered with the promoted version, failed or cancelled.
type Subscription struct {
	ID         string
	JobID      string
	State      SubscriptionState
	VersionID  string
	CreatedAt  time.Time
	ResolvedAt time.Time
}

func (s *Store) subscribe(tx *sql.Tx, sid int64, jobID string) (string, error) {
	id := newID("sub_")
	_, err := tx.Exec(`INSERT INTO subscriptions(id, scope_id, job_id, state, created_at) VALUES (?,?,?, 'active', ?)`,
		id, sid, jobID, s.nowMilli())
	return id, err
}

func loadSubscription(q querier, sid int64, id string) (*Subscription, error) {
	var sub Subscription
	var created, resolved int64
	err := q.QueryRow(`SELECT id, job_id, state, COALESCE(version_id, ''), created_at, COALESCE(resolved_at, 0)
		FROM subscriptions WHERE id = ? AND scope_id = ?`, id, sid).
		Scan(&sub.ID, &sub.JobID, &sub.State, &sub.VersionID, &created, &resolved)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	sub.CreatedAt, sub.ResolvedAt = msTime(created), msTime(resolved)
	return &sub, nil
}

// Subscription returns a subscription within scope.
func (s *Store) Subscription(ctx context.Context, scope Scope, id string) (*Subscription, error) {
	q := s.reader(ctx)
	sid, err := lookupScope(q, scope)
	if err != nil {
		return nil, err
	}
	return loadSubscription(q, sid, id)
}

// CancelSubscription detaches one subscriber. The job keeps running for
// the others; when the last active subscriber leaves, the job stops.
// Cancelling a resolved subscription changes nothing and returns it as is,
// so a cancel that loses a race with promotion still sees the delivery.
func (s *Store) CancelSubscription(ctx context.Context, scope Scope, id string) (*Subscription, error) {
	var sub *Subscription
	err := s.write(ctx, func(tx *sql.Tx) error {
		sid, err := scopeID(tx, scope, false)
		if err != nil {
			return err
		}
		if sub, err = loadSubscription(tx, sid, id); err != nil || sub.State != SubActive {
			return err
		}
		if _, err := tx.Exec(`UPDATE subscriptions SET state = 'cancelled', resolved_at = ? WHERE id = ?`, s.nowMilli(), id); err != nil {
			return err
		}
		var remaining int
		if err := tx.QueryRow(`SELECT COUNT(*) FROM subscriptions WHERE job_id = ? AND state = 'active'`, sub.JobID).Scan(&remaining); err != nil {
			return err
		}
		if remaining == 0 {
			j, err := loadJob(tx, sub.JobID)
			if err != nil {
				return err
			}
			if err := s.stop(tx, j); err != nil {
				return err
			}
		}
		sub, err = loadSubscription(tx, sid, id)
		return err
	})
	return sub, err
}
