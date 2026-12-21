package store

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"strings"
	"time"
)

// Job is one build attempt for one scoped key and generation.
type Job struct {
	ID             string
	Scope          Scope
	Key            BuildKey
	Generation     int64
	Refresh        bool
	Attempt        int
	RetryOf        string
	PinnedPlan     []byte
	SpoolID        string
	SpoolPath      string
	Resources      string
	State          State
	Owner          string
	OwnerEpoch     int64
	HeartbeatUntil time.Time
	Deadline       time.Time
	Requeues       int
	Candidate      string
	ErrorCode      string
	ErrorPhase     State
	LogCursor      int64
	CreatedAt      time.Time
	UpdatedAt      time.Time
	FinishedAt     time.Time
}

// SpoolInput names a private input file the controller staged before
// submission. The store keeps a reference to it only when the outcome is
// OutcomeQueued; otherwise the caller deletes the file.
type SpoolInput struct {
	Path   string
	SHA256 string
	Size   int64
}

// Request asks for an image for one scoped key. Refresh asks for a new
// generation with a clean solve even when a last-good version exists.
type Request struct {
	RequestID  string
	Key        BuildKey
	Refresh    bool
	PinnedPlan []byte
	Input      SpoolInput
	Resources  string // opaque resource request, recorded with the job
}

// Outcome is what a request resolved to the first time it was seen.
type Outcome string

const (
	OutcomeHit    Outcome = "hit"
	OutcomeJoined Outcome = "joined"
	OutcomeQueued Outcome = "queued"
)

// SubmitResult is the durable answer to a request. Replaying the same
// request ID returns the same result with Replayed set.
type SubmitResult struct {
	Outcome        Outcome
	JobID          string
	SubscriptionID string
	Version        *ImageVersion // set for OutcomeHit
	Replayed       bool
}

// Fence proves a worker's claim. Every worker write names it, and a write
// with an older epoch or a lapsed lease fails with ErrStaleOwner.
type Fence struct {
	JobID string
	Owner string
	Epoch int64
}

const jobColumns = `j.id, s.install, s.tenant, s.launch_project, s.github_host, s.repository_id,
	j.build_key, j.generation, j.refresh, j.attempt, COALESCE(j.retry_of, ''), j.pinned_plan, j.spool_id, sp.path,
	j.resources, j.state, COALESCE(j.owner, ''), j.owner_epoch, COALESCE(j.heartbeat_until, 0), j.deadline, j.requeues,
	COALESCE(j.candidate, ''), COALESCE(j.error_code, ''), COALESCE(j.error_phase, ''), j.log_cursor,
	j.created_at, j.updated_at, COALESCE(j.finished_at, 0)`

const jobFrom = ` FROM jobs j JOIN scopes s ON s.id = j.scope_id JOIN spools sp ON sp.id = j.spool_id `

type rowScanner interface{ Scan(...any) error }

func scanJob(r rowScanner) (*Job, error) {
	var j Job
	var hb, deadline, created, updated, finished int64
	var refresh int
	err := r.Scan(&j.ID, &j.Scope.Install, &j.Scope.Tenant, &j.Scope.LaunchProject, &j.Scope.GitHubHost, &j.Scope.RepositoryID,
		&j.Key, &j.Generation, &refresh, &j.Attempt, &j.RetryOf, &j.PinnedPlan, &j.SpoolID, &j.SpoolPath,
		&j.Resources, &j.State, &j.Owner, &j.OwnerEpoch, &hb, &deadline, &j.Requeues,
		&j.Candidate, &j.ErrorCode, &j.ErrorPhase, &j.LogCursor, &created, &updated, &finished)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	j.Refresh = refresh != 0
	j.HeartbeatUntil = msTime(hb)
	j.Deadline = msTime(deadline)
	j.CreatedAt, j.UpdatedAt, j.FinishedAt = msTime(created), msTime(updated), msTime(finished)
	return &j, nil
}

func msTime(ms int64) time.Time {
	if ms == 0 {
		return time.Time{}
	}
	return time.UnixMilli(ms)
}

func loadJob(q querier, id string) (*Job, error) {
	return scanJob(q.QueryRow(`SELECT `+jobColumns+jobFrom+`WHERE j.id = ?`, id))
}

// Job returns a job within scope. A job of another scope is ErrNotFound,
// so a caller learns nothing about other scopes.
func (s *Store) Job(ctx context.Context, scope Scope, id string) (*Job, error) {
	j, err := loadJob(s.reader(ctx), id)
	if err != nil {
		return nil, err
	}
	if j.Scope != scope {
		return nil, ErrNotFound
	}
	return j, nil
}

// Submit resolves a request in one transaction: replay a known request ID,
// join the active job for the key, answer from the last-good version, or
// queue a new generation. Joins and hits are admitted before quota is
// charged; only a queued job counts against quota.
func (s *Store) Submit(ctx context.Context, scope Scope, req Request) (*SubmitResult, error) {
	if err := validText("request ID", req.RequestID); err != nil {
		return nil, err
	}
	if err := req.Key.validate(); err != nil {
		return nil, err
	}
	kind := "submit"
	if req.Refresh {
		kind = "refresh"
	}
	var out *SubmitResult
	err := s.write(ctx, func(tx *sql.Tx) error {
		sid, err := scopeID(tx, scope, true)
		if err != nil {
			return err
		}
		if out, err = replay(tx, sid, req.RequestID, kind, req.Key, ""); out != nil || err != nil {
			return err
		}
		if out, err = s.joinActive(tx, sid, req.Key); out != nil || err != nil {
			return s.recordRequest(tx, sid, req.RequestID, kind, req.Key, "", out, err)
		}
		if !req.Refresh {
			v, err := lastGood(tx, sid, req.Key)
			if err != nil && !errors.Is(err, ErrNotFound) {
				return err
			}
			if v != nil {
				out = &SubmitResult{Outcome: OutcomeHit, Version: v}
				return s.recordRequest(tx, sid, req.RequestID, kind, req.Key, "", out, nil)
			}
		}
		out, err = s.enqueue(tx, sid, req, 1, "")
		return s.recordRequest(tx, sid, req.RequestID, kind, req.Key, "", out, err)
	})
	if err != nil {
		return nil, err
	}
	return out, nil
}

// Retry queues a linked attempt of a failed or cancelled job, reusing its
// retained pinned plan and input. An expired or replaced input needs a
// fresh snapshot (ErrInputExpired). An active job for the key is joined.
func (s *Store) Retry(ctx context.Context, scope Scope, requestID, jobID string) (*SubmitResult, error) {
	if err := validText("request ID", requestID); err != nil {
		return nil, err
	}
	var out *SubmitResult
	err := s.write(ctx, func(tx *sql.Tx) error {
		sid, err := scopeID(tx, scope, false)
		if err != nil {
			return err
		}
		prev, err := loadJob(tx, jobID)
		if err != nil {
			return err
		}
		if prev.Scope != scope {
			return ErrNotFound
		}
		if out, err = replay(tx, sid, requestID, "retry", prev.Key, prev.ID); out != nil || err != nil {
			return err
		}
		if prev.State != Failed && prev.State != Cancelled {
			return fmt.Errorf("%w: job is %s", ErrNotRetryable, prev.State)
		}
		if out, err = s.joinActive(tx, sid, prev.Key); out != nil || err != nil {
			return s.recordRequest(tx, sid, requestID, "retry", prev.Key, prev.ID, out, err)
		}
		var released sql.NullInt64
		var expires sql.NullInt64
		if err := tx.QueryRow(`SELECT released_at, expires_at FROM spools WHERE id = ?`, prev.SpoolID).Scan(&released, &expires); err != nil {
			return err
		}
		if released.Valid || (expires.Valid && expires.Int64 <= s.nowMilli()) {
			return ErrInputExpired
		}
		if err := s.checkActiveQuota(tx, sid); err != nil {
			return err
		}
		out, err = s.insertJob(tx, sid, prev.Key, false, prev.Attempt+1, prev.ID, prev.PinnedPlan, prev.SpoolID, prev.Resources)
		if err != nil {
			return err
		}
		if _, err := tx.Exec(`UPDATE spools SET expires_at = NULL WHERE id = ?`, prev.SpoolID); err != nil {
			return err
		}
		return s.recordRequest(tx, sid, requestID, "retry", prev.Key, prev.ID, out, nil)
	})
	if err != nil {
		return nil, err
	}
	return out, nil
}

// replay returns the stored result of a known request, or nil when the
// request ID is new. The same ID for a different request is a conflict.
func replay(tx *sql.Tx, sid int64, requestID, kind string, key BuildKey, retryOf string) (*SubmitResult, error) {
	var gotKind, gotKey, gotRetry, outcome string
	var jobID, subID, versionID sql.NullString
	err := tx.QueryRow(`SELECT kind, build_key, COALESCE(retry_of, ''), outcome, job_id, subscription_id, version_id
		FROM requests WHERE scope_id = ? AND request_id = ?`, sid, requestID).
		Scan(&gotKind, &gotKey, &gotRetry, &outcome, &jobID, &subID, &versionID)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	if gotKind != kind || gotKey != string(key) || gotRetry != retryOf {
		return nil, ErrRequestConflict
	}
	out := &SubmitResult{Outcome: Outcome(outcome), JobID: jobID.String, SubscriptionID: subID.String, Replayed: true}
	if versionID.Valid {
		if out.Version, err = loadVersion(tx, versionID.String); err != nil {
			return nil, err
		}
	}
	return out, nil
}

// recordRequest stores the first answer to a request. A refused request
// (err != nil) records nothing, so the caller may retry with the same ID.
func (s *Store) recordRequest(tx *sql.Tx, sid int64, requestID, kind string, key BuildKey, retryOf string, out *SubmitResult, err error) error {
	if err != nil {
		return err
	}
	var versionID any
	if out.Version != nil {
		versionID = out.Version.ID
	}
	_, err = tx.Exec(`INSERT INTO requests(scope_id, request_id, kind, build_key, retry_of, outcome, job_id, subscription_id, version_id, created_at)
		VALUES (?,?,?,?,NULLIF(?, ''),?,NULLIF(?, ''),NULLIF(?, ''),?,?)`,
		sid, requestID, kind, key, retryOf, out.Outcome, out.JobID, out.SubscriptionID, versionID, s.nowMilli())
	return err
}

func (s *Store) joinActive(tx *sql.Tx, sid int64, key BuildKey) (*SubmitResult, error) {
	var jobID string
	var state State
	err := tx.QueryRow(`SELECT id, state FROM jobs WHERE scope_id = ? AND build_key = ? AND state NOT IN ('ready', 'failed', 'cancelled')`, sid, key).Scan(&jobID, &state)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	if state == Cancelling {
		return nil, ErrKeyCancelling
	}
	subID, err := s.subscribe(tx, sid, jobID)
	if err != nil {
		return nil, err
	}
	return &SubmitResult{Outcome: OutcomeJoined, JobID: jobID, SubscriptionID: subID}, nil
}

func (s *Store) checkActiveQuota(tx *sql.Tx, sid int64) error {
	var active int
	if err := tx.QueryRow(`SELECT COUNT(*) FROM jobs WHERE scope_id = ? AND state NOT IN ('ready', 'failed', 'cancelled')`, sid).Scan(&active); err != nil {
		return err
	}
	if active >= s.limits.MaxActiveJobsPerScope {
		return &QuotaError{Limit: "active jobs per scope"}
	}
	return nil
}

// enqueue admits a new job after quota checks. The new input replaces any
// retained input for the key, so a key never holds two live spools.
func (s *Store) enqueue(tx *sql.Tx, sid int64, req Request, attempt int, retryOf string) (*SubmitResult, error) {
	in := req.Input
	if err := validText("spool path", in.Path); err != nil {
		return nil, err
	}
	if err := validText("spool digest", in.SHA256); err != nil {
		return nil, err
	}
	if in.Size < 0 {
		return nil, fmt.Errorf("%w: negative spool size", ErrInvalid)
	}
	if len(req.PinnedPlan) == 0 {
		return nil, fmt.Errorf("%w: empty pinned plan", ErrInvalid)
	}
	if in.Size > s.limits.MaxSpoolBytes {
		return nil, &QuotaError{Limit: "spool bytes"}
	}
	if err := s.checkActiveQuota(tx, sid); err != nil {
		return nil, err
	}
	var liveOther int64
	if err := tx.QueryRow(`SELECT COALESCE(SUM(size), 0) FROM spools WHERE scope_id = ? AND released_at IS NULL AND build_key <> ?`, sid, req.Key).Scan(&liveOther); err != nil {
		return nil, err
	}
	if liveOther+in.Size > s.limits.MaxScopeSpoolBytes {
		return nil, &QuotaError{Limit: "spool bytes per scope"}
	}
	if err := s.releaseSpools(tx, `scope_id = ? AND build_key = ? AND released_at IS NULL`, sid, req.Key); err != nil {
		return nil, err
	}
	spoolID := newID("spl_")
	if _, err := tx.Exec(`INSERT INTO spools(id, scope_id, build_key, path, sha256, size, created_at) VALUES (?,?,?,?,?,?,?)`,
		spoolID, sid, req.Key, in.Path, in.SHA256, in.Size, s.nowMilli()); err != nil {
		return nil, err
	}
	return s.insertJob(tx, sid, req.Key, req.Refresh, attempt, retryOf, req.PinnedPlan, spoolID, req.Resources)
}

func (s *Store) insertJob(tx *sql.Tx, sid int64, key BuildKey, refresh bool, attempt int, retryOf string, plan []byte, spoolID, resources string) (*SubmitResult, error) {
	var gen int64
	if err := tx.QueryRow(`SELECT COALESCE(MAX(generation), 0) + 1 FROM jobs WHERE scope_id = ? AND build_key = ?`, sid, key).Scan(&gen); err != nil {
		return nil, err
	}
	now := s.nowMilli()
	jobID := newID("job_")
	if _, err := tx.Exec(`INSERT INTO jobs(id, scope_id, build_key, generation, refresh, attempt, retry_of, pinned_plan, spool_id, resources,
		state, deadline, created_at, updated_at) VALUES (?,?,?,?,?,?,NULLIF(?, ''),?,?,?,'queued',?,?,?)`,
		jobID, sid, key, gen, refresh, attempt, retryOf, plan, spoolID, resources,
		now+s.limits.JobTimeout.Milliseconds(), now, now); err != nil {
		return nil, err
	}
	if err := s.event(tx, jobID, "", Queued, 0, ""); err != nil {
		return nil, err
	}
	subID, err := s.subscribe(tx, sid, jobID)
	if err != nil {
		return nil, err
	}
	return &SubmitResult{Outcome: OutcomeQueued, JobID: jobID, SubscriptionID: subID}, nil
}

func (s *Store) event(tx *sql.Tx, jobID string, from, to State, epoch int64, code string) error {
	_, err := tx.Exec(`INSERT INTO job_events(job_id, seq, from_state, to_state, owner_epoch, at, code)
		VALUES (?, (SELECT COALESCE(MAX(seq), 0) + 1 FROM job_events WHERE job_id = ?), NULLIF(?, ''), ?, ?, ?, NULLIF(?, ''))`,
		jobID, jobID, from, to, epoch, s.nowMilli(), code)
	return err
}

// move changes a job's state through the transition table and records the
// event. Terminal states go through finish instead.
func (s *Store) move(tx *sql.Tx, j *Job, to State, code string) error {
	if err := checkTransition(j.State, to); err != nil {
		return err
	}
	if _, err := tx.Exec(`UPDATE jobs SET state = ?, updated_at = ? WHERE id = ?`, to, s.nowMilli(), j.ID); err != nil {
		return err
	}
	if err := s.event(tx, j.ID, j.State, to, j.OwnerEpoch, code); err != nil {
		return err
	}
	j.State = to
	return nil
}

// finish makes the one terminal decision for a job: it resolves every
// active subscriber, frees the owner, queues the attempt's cleanup and
// starts the input's retention clock (or releases it after success).
func (s *Store) finish(tx *sql.Tx, j *Job, to State, code string, versionID string) error {
	if !to.Terminal() {
		return fmt.Errorf("%w: %s is not terminal", ErrIllegalTransition, to)
	}
	if err := checkTransition(j.State, to); err != nil {
		return err
	}
	now := s.nowMilli()
	phase := ""
	if to == Failed {
		phase = string(j.State)
	}
	if _, err := tx.Exec(`UPDATE jobs SET state = ?, owner = NULL, heartbeat_until = NULL, error_code = NULLIF(?, ''),
		error_phase = NULLIF(?, ''), updated_at = ?, finished_at = ? WHERE id = ?`, to, code, phase, now, now, j.ID); err != nil {
		return err
	}
	if err := s.event(tx, j.ID, j.State, to, j.OwnerEpoch, code); err != nil {
		return err
	}
	if _, err := tx.Exec(`UPDATE subscriptions SET state = ?, version_id = NULLIF(?, ''), resolved_at = ? WHERE job_id = ? AND state = 'active'`,
		subscriptionOutcome[to], versionID, now, j.ID); err != nil {
		return err
	}
	if j.OwnerEpoch > 0 {
		if err := s.queueAttemptCleanup(tx, j); err != nil {
			return err
		}
	}
	if to == Ready {
		if err := s.releaseSpools(tx, `id = ? AND released_at IS NULL`, j.SpoolID); err != nil {
			return err
		}
	} else if _, err := tx.Exec(`UPDATE spools SET expires_at = ? WHERE id = ? AND released_at IS NULL`,
		now+s.limits.SpoolTTL.Milliseconds(), j.SpoolID); err != nil {
		return err
	}
	j.State = to
	return nil
}

// ClaimNext gives the oldest queued job to owner and returns its fence.
// It returns ErrNotFound when nothing is queued.
func (s *Store) ClaimNext(ctx context.Context, owner string) (*Job, Fence, error) {
	if err := validText("owner", owner); err != nil {
		return nil, Fence{}, err
	}
	var j *Job
	err := s.write(ctx, func(tx *sql.Tx) error {
		var id string
		err := tx.QueryRow(`SELECT id FROM jobs WHERE state = 'queued' ORDER BY created_at, rowid LIMIT 1`).Scan(&id)
		if errors.Is(err, sql.ErrNoRows) {
			return ErrNotFound
		}
		if err != nil {
			return err
		}
		if j, err = loadJob(tx, id); err != nil {
			return err
		}
		now := s.nowMilli()
		if _, err := tx.Exec(`UPDATE jobs SET owner = ?, owner_epoch = owner_epoch + 1, heartbeat_until = ? WHERE id = ?`,
			owner, now+s.limits.OwnerLease.Milliseconds(), id); err != nil {
			return err
		}
		j.Owner, j.OwnerEpoch = owner, j.OwnerEpoch+1
		j.HeartbeatUntil = time.UnixMilli(now + s.limits.OwnerLease.Milliseconds())
		return s.move(tx, j, Building, "")
	})
	if err != nil {
		return nil, Fence{}, err
	}
	return j, Fence{JobID: j.ID, Owner: owner, Epoch: j.OwnerEpoch}, nil
}

// owned loads the fenced job and checks the claim is current and live.
func (s *Store) owned(tx *sql.Tx, f Fence) (*Job, error) {
	j, err := loadJob(tx, f.JobID)
	if err != nil {
		return nil, err
	}
	if j.Owner != f.Owner || j.OwnerEpoch != f.Epoch || !j.State.Owned() || j.HeartbeatUntil.UnixMilli() < s.nowMilli() {
		return nil, fmt.Errorf("%w: job %s", ErrStaleOwner, f.JobID)
	}
	return j, nil
}

func (s *Store) renew(tx *sql.Tx, j *Job) error {
	until := s.nowMilli() + s.limits.OwnerLease.Milliseconds()
	_, err := tx.Exec(`UPDATE jobs SET heartbeat_until = ?, updated_at = ? WHERE id = ?`, until, s.nowMilli(), j.ID)
	j.HeartbeatUntil = time.UnixMilli(until)
	return err
}

var forwardPhase = map[State]bool{Exporting: true, Importing: true, Verifying: true}

// Advance moves an owned job to the next build phase and renews its lease.
// Ready, failure and cancellation have their own operations.
func (s *Store) Advance(ctx context.Context, f Fence, to State) error {
	if !forwardPhase[to] {
		return fmt.Errorf("%w: Advance cannot enter %s", ErrIllegalTransition, to)
	}
	return s.write(ctx, func(tx *sql.Tx) error {
		j, err := s.owned(tx, f)
		if err != nil {
			return err
		}
		if err := s.move(tx, j, to, ""); err != nil {
			return err
		}
		return s.renew(tx, j)
	})
}

// Heartbeat renews the owner's lease and reports the job's state, which is
// how a worker learns that its job is cancelling.
func (s *Store) Heartbeat(ctx context.Context, f Fence) (State, error) {
	var state State
	err := s.write(ctx, func(tx *sql.Tx) error {
		j, err := s.owned(tx, f)
		if err != nil {
			return err
		}
		state = j.State
		return s.renew(tx, j)
	})
	return state, err
}

// RecordCandidate stores the full fingerprint of the privately imported
// candidate. Promotion accepts only this fingerprint.
func (s *Store) RecordCandidate(ctx context.Context, f Fence, fingerprint string) error {
	if err := validText("fingerprint", fingerprint); err != nil {
		return err
	}
	return s.write(ctx, func(tx *sql.Tx) error {
		j, err := s.owned(tx, f)
		if err != nil {
			return err
		}
		if j.State != Importing && j.State != Verifying {
			return fmt.Errorf("%w: candidate recorded in %s", ErrIllegalTransition, j.State)
		}
		_, err = tx.Exec(`UPDATE jobs SET candidate = ?, updated_at = ? WHERE id = ?`, fingerprint, s.nowMilli(), j.ID)
		return err
	})
}

// Fail ends an owned job with an error code; the failed phase is recorded.
func (s *Store) Fail(ctx context.Context, f Fence, code string) error {
	if err := validText("error code", code); err != nil {
		return err
	}
	return s.write(ctx, func(tx *sql.Tx) error {
		j, err := s.owned(tx, f)
		if err != nil {
			return err
		}
		return s.finish(tx, j, Failed, code, "")
	})
}

// FinishCancel ends a cancelling job once its worker has stopped.
func (s *Store) FinishCancel(ctx context.Context, f Fence) error {
	return s.write(ctx, func(tx *sql.Tx) error {
		j, err := s.owned(tx, f)
		if err != nil {
			return err
		}
		return s.finish(tx, j, Cancelled, "", "")
	})
}

// CancelJob is an authorized whole-job cancellation: every subscriber is
// detached and the job stops. A queued job cancels at once; an owned job
// goes to cancelling until its worker confirms. Cancelling a finished job
// changes nothing and reports its state.
func (s *Store) CancelJob(ctx context.Context, scope Scope, jobID string) (State, error) {
	var state State
	err := s.write(ctx, func(tx *sql.Tx) error {
		j, err := loadJob(tx, jobID)
		if err != nil {
			return err
		}
		if j.Scope != scope {
			return ErrNotFound
		}
		if _, err := tx.Exec(`UPDATE subscriptions SET state = 'cancelled', resolved_at = ? WHERE job_id = ? AND state = 'active'`, s.nowMilli(), j.ID); err != nil {
			return err
		}
		if err := s.stop(tx, j); err != nil {
			return err
		}
		state = j.State
		return nil
	})
	return state, err
}

// stop starts cancellation of a job nobody follows any more.
func (s *Store) stop(tx *sql.Tx, j *Job) error {
	switch {
	case j.State.Terminal() || j.State == Cancelling:
		return nil
	case j.State == Queued:
		return s.finish(tx, j, Cancelled, "", "")
	default:
		return s.move(tx, j, Cancelling, "")
	}
}

// LogLine is one retained line of a job's redacted log.
type LogLine struct {
	Seq   int64
	Phase State
	Line  string
}

// AppendLog adds already redacted lines under the job's current phase.
// The job keeps at most LogCapBytes of lines; the oldest go first, and a
// single longer line is cut to the cap.
func (s *Store) AppendLog(ctx context.Context, f Fence, lines []string) error {
	return s.write(ctx, func(tx *sql.Tx) error {
		j, err := s.owned(tx, f)
		if err != nil {
			return err
		}
		capBytes := s.limits.LogCapBytes
		seq, total := j.LogCursor, int64(0)
		for _, line := range lines {
			if int64(len(line)) > capBytes {
				line = strings.ToValidUTF8(line[:capBytes], "")
			}
			seq++
			total += int64(len(line))
			if _, err := tx.Exec(`INSERT INTO job_logs(job_id, seq, phase, line) VALUES (?,?,?,?)`, j.ID, seq, j.State, line); err != nil {
				return err
			}
		}
		var bytes int64
		if err := tx.QueryRow(`UPDATE jobs SET log_cursor = ?, log_bytes = log_bytes + ? WHERE id = ? RETURNING log_bytes`,
			seq, total, j.ID).Scan(&bytes); err != nil {
			return err
		}
		if bytes <= capBytes {
			return nil
		}
		return trimLog(tx, j.ID, bytes-capBytes)
	})
}

func trimLog(tx *sql.Tx, jobID string, excess int64) error {
	rows, err := tx.Query(`SELECT seq, length(CAST(line AS BLOB)) FROM job_logs WHERE job_id = ? ORDER BY seq`, jobID)
	if err != nil {
		return err
	}
	var upTo, freed int64
	for freed < excess && rows.Next() {
		var seq, n int64
		if err := rows.Scan(&seq, &n); err != nil {
			rows.Close()
			return err
		}
		upTo, freed = seq, freed+n
	}
	rows.Close()
	if _, err := tx.Exec(`DELETE FROM job_logs WHERE job_id = ? AND seq <= ?`, jobID, upTo); err != nil {
		return err
	}
	_, err = tx.Exec(`UPDATE jobs SET log_bytes = log_bytes - ? WHERE id = ?`, freed, jobID)
	return err
}

// Logs returns up to limit retained lines after seq. When the first line
// returned is not after+1, older lines were dropped to respect the cap.
func (s *Store) Logs(ctx context.Context, scope Scope, jobID string, after int64, limit int) ([]LogLine, error) {
	if _, err := s.Job(ctx, scope, jobID); err != nil {
		return nil, err
	}
	rows, err := s.db.QueryContext(ctx, `SELECT seq, phase, line FROM job_logs WHERE job_id = ? AND seq > ? ORDER BY seq LIMIT ?`, jobID, after, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []LogLine
	for rows.Next() {
		var l LogLine
		if err := rows.Scan(&l.Seq, &l.Phase, &l.Line); err != nil {
			return nil, err
		}
		out = append(out, l)
	}
	return out, rows.Err()
}

// Replayed returns the stored answer to a submit or refresh request ID within scope, or nil when the ID is new.
// The controller asks before it plans, so a lost reply is answered from the record even when a mutable tag has
// moved since. A retry's ID is not looked up here; Retry replays it.
func (s *Store) Replayed(ctx context.Context, scope Scope, requestID string, refresh bool) (*SubmitResult, error) {
	if err := validText("request ID", requestID); err != nil {
		return nil, err
	}
	kind := "submit"
	if refresh {
		kind = "refresh"
	}
	var out *SubmitResult
	err := s.write(ctx, func(tx *sql.Tx) error {
		sid, err := scopeID(tx, scope, false)
		if errors.Is(err, ErrNotFound) {
			return nil
		}
		if err != nil {
			return err
		}
		var gotKind, key string
		err = tx.QueryRow(`SELECT kind, build_key FROM requests WHERE scope_id = ? AND request_id = ?`, sid, requestID).Scan(&gotKind, &key)
		if errors.Is(err, sql.ErrNoRows) {
			return nil
		}
		if err != nil {
			return err
		}
		if gotKind != kind {
			return ErrRequestConflict
		}
		out, err = replay(tx, sid, requestID, kind, BuildKey(key), "")
		return err
	})
	return out, err
}
