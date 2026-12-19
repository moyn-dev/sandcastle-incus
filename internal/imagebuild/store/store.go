// Package store persists scoped image build attempts for the image build
// controller (issue #472): jobs and their state machine, request replay,
// subscriptions, immutable image versions, per-key last-good pointers,
// input spool references, bounded logs and durable cleanup work.
//
// The store is deliberately ignorant of the recipe parser and of Incus. A
// BuildKey and a pinned plan are opaque here; the controller computes them,
// and it performs the side effects the cleanup queue asks for.
package store

import (
	"context"
	"crypto/rand"
	"database/sql"
	"encoding/hex"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"time"

	_ "modernc.org/sqlite"
)

// Scope isolates every record. Two scopes never share a job, a request ID,
// a version or a pointer, even for the same BuildKey.
type Scope struct {
	Install       string
	Tenant        string
	LaunchProject string
	GitHubHost    string
	RepositoryID  int64
}

func (s Scope) validate() error {
	if s.Install == "" || s.Tenant == "" || s.LaunchProject == "" || s.GitHubHost == "" || s.RepositoryID <= 0 {
		return fmt.Errorf("%w: incomplete scope", ErrInvalid)
	}
	return nil
}

// BuildKey is the lowercase hex SHA-256 the controller derives from the
// pinned build inputs.
type BuildKey string

var buildKeyPattern = regexp.MustCompile(`^[0-9a-f]{64}$`)

func (k BuildKey) validate() error {
	if !buildKeyPattern.MatchString(string(k)) {
		return fmt.Errorf("%w: build key must be 64 lowercase hex digits", ErrInvalid)
	}
	return nil
}

// Limits bound what one scope can hold and how long work may run.
type Limits struct {
	MaxActiveJobsPerScope int
	MaxSpoolBytes         int64 // one input spool
	MaxScopeSpoolBytes    int64 // all live spools of one scope
	LogCapBytes           int64 // retained log bytes per job
	MaxRequeues           int   // recoveries of one job before it fails
	OwnerLease            time.Duration
	SpoolTTL              time.Duration // retention of a pinned input after its job ends
	JobTimeout            time.Duration
}

// DefaultLimits are conservative starting values for one controller.
var DefaultLimits = Limits{
	MaxActiveJobsPerScope: 2,
	MaxSpoolBytes:         256 << 20,
	MaxScopeSpoolBytes:    1 << 30,
	LogCapBytes:           1 << 20,
	MaxRequeues:           3,
	OwnerLease:            2 * time.Minute,
	SpoolTTL:              24 * time.Hour,
	JobTimeout:            time.Hour,
}

var (
	ErrInvalid           = errors.New("imagebuild store: invalid argument")
	ErrNotFound          = errors.New("imagebuild store: not found")
	ErrIllegalTransition = errors.New("imagebuild store: illegal transition")
	ErrStaleOwner        = errors.New("imagebuild store: stale owner")
	ErrRequestConflict   = errors.New("imagebuild store: request ID reused for a different request")
	ErrQuota             = errors.New("imagebuild store: quota exceeded")
	ErrInputExpired      = errors.New("imagebuild store: pinned input expired; take a fresh snapshot")
	ErrNotRetryable      = errors.New("imagebuild store: job is not retryable")
	// ErrKeyCancelling refuses a request while the key's job is stopping.
	// Nothing is recorded, so the client retries later with the same ID.
	ErrKeyCancelling = errors.New("imagebuild store: the key's build is being cancelled; retry shortly")
)

// QuotaError names the limit a request hit. errors.Is(err, ErrQuota) holds.
type QuotaError struct{ Limit string }

func (e *QuotaError) Error() string { return ErrQuota.Error() + ": " + e.Limit }
func (e *QuotaError) Unwrap() error { return ErrQuota }

// Options configure Open. Zero Limits means DefaultLimits; nil Now means
// time.Now.
type Options struct {
	Limits Limits
	Now    func() time.Time
}

// Store is safe for concurrent use by goroutines and by several processes
// sharing one database file. Every write runs in a BEGIN IMMEDIATE
// transaction, so a read-check-write sequence never interleaves.
type Store struct {
	db     *sql.DB
	limits Limits
	now    func() time.Time
}

// Open opens or creates the database at path and migrates its schema.
func Open(ctx context.Context, path string, opts Options) (*Store, error) {
	db, err := sql.Open("sqlite", path+
		"?_txlock=immediate&_pragma=busy_timeout(10000)&_pragma=journal_mode(WAL)&_pragma=foreign_keys(1)&_pragma=synchronous(NORMAL)")
	if err != nil {
		return nil, err
	}
	s := &Store{db: db, limits: opts.Limits, now: opts.Now}
	if s.limits == (Limits{}) {
		s.limits = DefaultLimits
	}
	if s.now == nil {
		s.now = time.Now
	}
	if err := migrate(ctx, db); err != nil {
		db.Close()
		return nil, err
	}
	return s, nil
}

func (s *Store) Close() error { return s.db.Close() }

// DB exposes the handle for tests and inspection tools.
func (s *Store) DB() *sql.DB { return s.db }

func (s *Store) nowMilli() int64 { return s.now().UnixMilli() }

// write runs fn in one immediate transaction.
func (s *Store) write(ctx context.Context, fn func(*sql.Tx) error) error {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	if err := fn(tx); err != nil {
		tx.Rollback()
		return err
	}
	return tx.Commit()
}

func newID(prefix string) string {
	var b [12]byte
	if _, err := rand.Read(b[:]); err != nil {
		panic(err)
	}
	return prefix + hex.EncodeToString(b[:])
}

// querier is what read helpers need; *sql.Tx and ctxDB satisfy it.
type querier interface {
	QueryRow(string, ...any) *sql.Row
}

type ctxDB struct {
	ctx context.Context
	db  *sql.DB
}

func (q ctxDB) QueryRow(query string, args ...any) *sql.Row {
	return q.db.QueryRowContext(q.ctx, query, args...)
}

func (s *Store) reader(ctx context.Context) ctxDB { return ctxDB{ctx, s.db} }

// lookupScope returns the row ID of scope, or ErrNotFound.
func lookupScope(q querier, s Scope) (int64, error) {
	if err := s.validate(); err != nil {
		return 0, err
	}
	var id int64
	err := q.QueryRow(`SELECT id FROM scopes WHERE install=? AND tenant=? AND launch_project=? AND github_host=? AND repository_id=?`,
		s.Install, s.Tenant, s.LaunchProject, s.GitHubHost, s.RepositoryID).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		return 0, ErrNotFound
	}
	return id, err
}

// scopeID returns the row ID of scope, creating it when create is set.
func scopeID(tx *sql.Tx, s Scope, create bool) (int64, error) {
	id, err := lookupScope(tx, s)
	if !create || !errors.Is(err, ErrNotFound) {
		return id, err
	}
	res, err := tx.Exec(`INSERT INTO scopes(install, tenant, launch_project, github_host, repository_id) VALUES (?,?,?,?,?)`,
		s.Install, s.Tenant, s.LaunchProject, s.GitHubHost, s.RepositoryID)
	if err != nil {
		return 0, err
	}
	return res.LastInsertId()
}

func validText(name, v string) error {
	if v == "" || len(v) > 256 || strings.ContainsFunc(v, func(r rune) bool { return r < 0x20 || r == 0x7f }) {
		return fmt.Errorf("%w: %s", ErrInvalid, name)
	}
	return nil
}
