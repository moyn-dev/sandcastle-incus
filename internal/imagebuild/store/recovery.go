package store

import (
	"context"
	"database/sql"
	"fmt"
	"time"
)

// CleanupKind names the side effect a cleanup task asks the controller for.
type CleanupKind string

const (
	// CleanupSpool: delete the private input file at Target.
	CleanupSpool CleanupKind = "spool"
	// CleanupAttempt: remove every worker resource and unpromoted candidate
	// of the attempt Ref ("<job>@<epoch>"); Target is the job ID.
	CleanupAttempt CleanupKind = "attempt"
)

// CleanupTask is durable work that outlives the job that caused it. The
// controller performs it idempotently, then calls CompleteCleanup.
type CleanupTask struct {
	ID        int64
	Kind      CleanupKind
	JobID     string
	Ref       string
	Target    string
	CreatedAt time.Time
}

func (s *Store) queueCleanup(tx *sql.Tx, kind CleanupKind, jobID, ref, target string) error {
	_, err := tx.Exec(`INSERT INTO cleanup(kind, job_id, ref, target, created_at) VALUES (?, NULLIF(?, ''), ?, ?, ?)
		ON CONFLICT(kind, ref) DO NOTHING`, kind, jobID, ref, target, s.nowMilli())
	return err
}

func (s *Store) queueAttemptCleanup(tx *sql.Tx, j *Job) error {
	return s.queueCleanup(tx, CleanupAttempt, j.ID, fmt.Sprintf("%s@%d", j.ID, j.OwnerEpoch), j.ID)
}

// releaseSpools marks the matching live spools released and queues the
// deletion of their files.
func (s *Store) releaseSpools(tx *sql.Tx, where string, args ...any) error {
	rows, err := tx.Query(`UPDATE spools SET released_at = ? WHERE `+where+` RETURNING id, path`, append([]any{s.nowMilli()}, args...)...)
	if err != nil {
		return err
	}
	type spool struct{ id, path string }
	var released []spool
	for rows.Next() {
		var sp spool
		if err := rows.Scan(&sp.id, &sp.path); err != nil {
			rows.Close()
			return err
		}
		released = append(released, sp)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return err
	}
	for _, sp := range released {
		if err := s.queueCleanup(tx, CleanupSpool, "", sp.id, sp.path); err != nil {
			return err
		}
	}
	return nil
}

// RecoveryReport lists what Recover changed, by job ID.
type RecoveryReport struct {
	Requeued  []string
	Failed    []string
	Cancelled []string
	Released  int // expired input spools
}

// Recover reconciles the database with the clock, and is safe to run at
// any time from any process: after a restart, and periodically.
//
//   - A job past its deadline fails with code "deadline" in its phase
//     (a cancelling one finishes cancelling).
//   - An owned job whose lease lapsed is fenced off: a cancelling job
//     finishes cancelling, any other goes back to queued from its pinned
//     input, or fails with "recovery_exhausted" after MaxRequeues.
//     The lapsed attempt's resources are queued for cleanup either way.
//   - Retained inputs past their retention are released for deletion.
func (s *Store) Recover(ctx context.Context) (*RecoveryReport, error) {
	rep := &RecoveryReport{}
	err := s.write(ctx, func(tx *sql.Tx) error {
		now := s.nowMilli()
		rows, err := tx.Query(`SELECT `+jobColumns+jobFrom+`WHERE j.state NOT IN ('ready', 'failed', 'cancelled')
			AND (j.deadline <= ? OR (j.state <> 'queued' AND j.heartbeat_until < ?)) ORDER BY j.created_at`, now, now)
		if err != nil {
			return err
		}
		var jobs []*Job
		for rows.Next() {
			j, err := scanJob(rows)
			if err != nil {
				rows.Close()
				return err
			}
			jobs = append(jobs, j)
		}
		rows.Close()
		if err := rows.Err(); err != nil {
			return err
		}
		for _, j := range jobs {
			if err := s.recoverJob(tx, j, now, rep); err != nil {
				return err
			}
		}
		var expired []string
		erows, err := tx.Query(`SELECT id FROM spools WHERE released_at IS NULL AND expires_at <= ?`, now)
		if err != nil {
			return err
		}
		for erows.Next() {
			var id string
			if err := erows.Scan(&id); err != nil {
				erows.Close()
				return err
			}
			expired = append(expired, id)
		}
		erows.Close()
		for _, id := range expired {
			if err := s.releaseSpools(tx, `id = ? AND released_at IS NULL`, id); err != nil {
				return err
			}
		}
		rep.Released = len(expired)
		return nil
	})
	if err != nil {
		return nil, err
	}
	return rep, nil
}

func (s *Store) recoverJob(tx *sql.Tx, j *Job, now int64, rep *RecoveryReport) error {
	switch {
	case j.State == Cancelling:
		rep.Cancelled = append(rep.Cancelled, j.ID)
		return s.finish(tx, j, Cancelled, "owner_lost", "")
	case j.Deadline.UnixMilli() <= now:
		rep.Failed = append(rep.Failed, j.ID)
		return s.finish(tx, j, Failed, "deadline", "")
	case j.Requeues >= s.limits.MaxRequeues:
		rep.Failed = append(rep.Failed, j.ID)
		return s.finish(tx, j, Failed, "recovery_exhausted", "")
	}
	if err := s.queueAttemptCleanup(tx, j); err != nil {
		return err
	}
	if _, err := tx.Exec(`UPDATE jobs SET owner = NULL, heartbeat_until = NULL, candidate = NULL, requeues = requeues + 1
		WHERE id = ?`, j.ID); err != nil {
		return err
	}
	rep.Requeued = append(rep.Requeued, j.ID)
	return s.move(tx, j, Queued, "owner_lost")
}

// PendingCleanup returns up to limit unfinished cleanup tasks, oldest first.
func (s *Store) PendingCleanup(ctx context.Context, limit int) ([]CleanupTask, error) {
	rows, err := s.db.QueryContext(ctx, `SELECT id, kind, COALESCE(job_id, ''), ref, target, created_at FROM cleanup
		WHERE done_at IS NULL ORDER BY id LIMIT ?`, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []CleanupTask
	for rows.Next() {
		var t CleanupTask
		var created int64
		if err := rows.Scan(&t.ID, &t.Kind, &t.JobID, &t.Ref, &t.Target, &created); err != nil {
			return nil, err
		}
		t.CreatedAt = msTime(created)
		out = append(out, t)
	}
	return out, rows.Err()
}

// CompleteCleanup marks a task done. Completing it again is a no-op.
func (s *Store) CompleteCleanup(ctx context.Context, id int64) error {
	return s.write(ctx, func(tx *sql.Tx) error {
		_, err := tx.Exec(`UPDATE cleanup SET done_at = ? WHERE id = ? AND done_at IS NULL`, s.nowMilli(), id)
		return err
	})
}
