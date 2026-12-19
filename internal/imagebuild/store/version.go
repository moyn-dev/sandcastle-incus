package store

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"time"
)

// ImageVersion is an immutable record of one verified image. A refresh
// makes a new version with a higher generation; it never edits an old one.
type ImageVersion struct {
	ID                       string
	Scope                    Scope
	Key                      BuildKey
	Generation               int64
	Fingerprint              string
	RecipeSHA256             string
	ContextDigest            string
	ResolvedSources          string // opaque canonical encoding from the planner
	Architecture             string
	ContractVersion          int
	BuiltFromCommit          string
	BuildID                  string
	CreatedAt                time.Time
	VerifiedAt               time.Time
	VerificationReportDigest string
}

// Verified is what the verifier proved about the candidate. Promote fills
// in the scope, key, generation, build ID and times from the job.
type Verified struct {
	Fingerprint              string
	RecipeSHA256             string
	ContextDigest            string
	ResolvedSources          string
	Architecture             string
	ContractVersion          int
	BuiltFromCommit          string
	VerificationReportDigest string
}

func (v Verified) validate() error {
	for name, val := range map[string]string{
		"fingerprint": v.Fingerprint, "recipe digest": v.RecipeSHA256, "context digest": v.ContextDigest,
		"architecture": v.Architecture, "commit": v.BuiltFromCommit, "report digest": v.VerificationReportDigest,
	} {
		if err := validText(name, val); err != nil {
			return err
		}
	}
	if v.ContractVersion <= 0 {
		return fmt.Errorf("%w: contract version", ErrInvalid)
	}
	return nil
}

const versionColumns = `v.id, s.install, s.tenant, s.launch_project, s.github_host, s.repository_id, v.build_key, v.generation,
	v.fingerprint, v.recipe_sha256, v.context_digest, v.resolved_sources, v.architecture, v.contract_version,
	v.built_from_commit, v.job_id, v.created_at, v.verified_at, v.verification_report_digest
	FROM versions v JOIN scopes s ON s.id = v.scope_id `

func scanVersion(r rowScanner) (*ImageVersion, error) {
	var v ImageVersion
	var created, verified int64
	err := r.Scan(&v.ID, &v.Scope.Install, &v.Scope.Tenant, &v.Scope.LaunchProject, &v.Scope.GitHubHost, &v.Scope.RepositoryID,
		&v.Key, &v.Generation, &v.Fingerprint, &v.RecipeSHA256, &v.ContextDigest, &v.ResolvedSources, &v.Architecture,
		&v.ContractVersion, &v.BuiltFromCommit, &v.BuildID, &created, &verified, &v.VerificationReportDigest)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	v.CreatedAt, v.VerifiedAt = msTime(created), msTime(verified)
	return &v, nil
}

func loadVersion(q querier, id string) (*ImageVersion, error) {
	return scanVersion(q.QueryRow(`SELECT `+versionColumns+`WHERE v.id = ?`, id))
}

// lastGood returns the available version the key's pointer names.
func lastGood(q querier, sid int64, key BuildKey) (*ImageVersion, error) {
	return scanVersion(q.QueryRow(`SELECT `+versionColumns+`
		JOIN last_good lg ON lg.version_id = v.id
		JOIN version_status vs ON vs.version_id = v.id AND vs.availability = 'available'
		WHERE lg.scope_id = ? AND lg.build_key = ?`, sid, key))
}

// LastGood returns the key's last-good version, or ErrNotFound.
func (s *Store) LastGood(ctx context.Context, scope Scope, key BuildKey) (*ImageVersion, error) {
	q := s.reader(ctx)
	sid, err := lookupScope(q, scope)
	if err != nil {
		return nil, err
	}
	return lastGood(q, sid, key)
}

// Promote turns a verified candidate into an immutable version in one
// transaction: the version row, the forward move of the last-good pointer,
// the job's ready state and every pending subscriber's delivery. It runs
// only for the current owner of a job in verifying whose recorded
// candidate is the verified fingerprint. A stale owner or a job that a
// cancellation reached first changes nothing.
func (s *Store) Promote(ctx context.Context, f Fence, v Verified) (*ImageVersion, error) {
	if err := v.validate(); err != nil {
		return nil, err
	}
	var out *ImageVersion
	err := s.write(ctx, func(tx *sql.Tx) error {
		j, err := s.owned(tx, f)
		if err != nil {
			return err
		}
		if err := checkTransition(j.State, Ready); err != nil {
			return err
		}
		if j.Candidate != v.Fingerprint {
			return fmt.Errorf("%w: verified fingerprint is not the recorded candidate", ErrInvalid)
		}
		var sid int64
		if err := tx.QueryRow(`SELECT scope_id FROM jobs WHERE id = ?`, j.ID).Scan(&sid); err != nil {
			return err
		}
		now := s.nowMilli()
		id := newID("ver_")
		if _, err := tx.Exec(`INSERT INTO versions(id, scope_id, build_key, generation, fingerprint, recipe_sha256, context_digest,
			resolved_sources, architecture, contract_version, built_from_commit, job_id, created_at, verified_at, verification_report_digest)
			VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`,
			id, sid, j.Key, j.Generation, v.Fingerprint, v.RecipeSHA256, v.ContextDigest, v.ResolvedSources, v.Architecture,
			v.ContractVersion, v.BuiltFromCommit, j.ID, j.CreatedAt.UnixMilli(), now, v.VerificationReportDigest); err != nil {
			return err
		}
		if _, err := tx.Exec(`INSERT INTO version_status(version_id, availability, updated_at) VALUES (?, 'available', ?)`, id, now); err != nil {
			return err
		}
		if _, err := tx.Exec(`INSERT INTO last_good(scope_id, build_key, version_id, generation, updated_at) VALUES (?,?,?,?,?)
			ON CONFLICT(scope_id, build_key) DO UPDATE SET version_id = excluded.version_id, generation = excluded.generation,
			updated_at = excluded.updated_at`, sid, j.Key, id, j.Generation, now); err != nil {
			return err
		}
		if err := s.finish(tx, j, Ready, "", id); err != nil {
			return err
		}
		out, err = loadVersion(tx, id)
		return err
	})
	if err != nil {
		return nil, err
	}
	return out, nil
}

// InvalidateVersion records that a version's private image is missing.
// The version stays as history, the key's pointer stops naming it, and the
// next request for the key builds again.
func (s *Store) InvalidateVersion(ctx context.Context, scope Scope, versionID string) error {
	return s.write(ctx, func(tx *sql.Tx) error {
		sid, err := scopeID(tx, scope, false)
		if err != nil {
			return err
		}
		var owner int64
		if err := tx.QueryRow(`SELECT scope_id FROM versions WHERE id = ?`, versionID).Scan(&owner); errors.Is(err, sql.ErrNoRows) || owner != sid {
			return ErrNotFound
		} else if err != nil {
			return err
		}
		if _, err := tx.Exec(`UPDATE version_status SET availability = 'missing', updated_at = ? WHERE version_id = ?`, s.nowMilli(), versionID); err != nil {
			return err
		}
		_, err = tx.Exec(`DELETE FROM last_good WHERE version_id = ?`, versionID)
		return err
	})
}
