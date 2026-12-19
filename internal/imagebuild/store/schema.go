package store

import (
	"context"
	"database/sql"
	"fmt"
	"strings"
)

// schemaVersion is stored in PRAGMA user_version. Migrations only move
// forward; a newer database than this binary knows is refused.
const schemaVersion = 1

// Times are unix milliseconds. Identity columns of versions are immutable,
// and the state column of jobs only moves along the transition table.
const schemaV1 = `
CREATE TABLE scopes (
	id             INTEGER PRIMARY KEY,
	install        TEXT NOT NULL,
	tenant         TEXT NOT NULL,
	launch_project TEXT NOT NULL,
	github_host    TEXT NOT NULL,
	repository_id  INTEGER NOT NULL,
	UNIQUE (install, tenant, launch_project, github_host, repository_id)
);

CREATE TABLE spools (
	id          TEXT PRIMARY KEY,
	scope_id    INTEGER NOT NULL REFERENCES scopes(id),
	build_key   TEXT NOT NULL,
	path        TEXT NOT NULL,
	sha256      TEXT NOT NULL,
	size        INTEGER NOT NULL CHECK (size >= 0),
	created_at  INTEGER NOT NULL,
	expires_at  INTEGER,
	released_at INTEGER
);
CREATE UNIQUE INDEX spools_one_live_per_key ON spools(scope_id, build_key) WHERE released_at IS NULL;

CREATE TABLE jobs (
	id              TEXT PRIMARY KEY,
	scope_id        INTEGER NOT NULL REFERENCES scopes(id),
	build_key       TEXT NOT NULL,
	generation      INTEGER NOT NULL CHECK (generation > 0),
	refresh         INTEGER NOT NULL,
	attempt         INTEGER NOT NULL CHECK (attempt > 0),
	retry_of        TEXT REFERENCES jobs(id),
	pinned_plan     BLOB NOT NULL,
	spool_id        TEXT NOT NULL REFERENCES spools(id),
	resources       TEXT NOT NULL,
	state           TEXT NOT NULL CHECK (state IN (%[1]s)),
	owner           TEXT,
	owner_epoch     INTEGER NOT NULL DEFAULT 0,
	heartbeat_until INTEGER,
	deadline        INTEGER NOT NULL,
	requeues        INTEGER NOT NULL DEFAULT 0,
	candidate       TEXT,
	error_code      TEXT,
	error_phase     TEXT,
	log_cursor      INTEGER NOT NULL DEFAULT 0,
	log_bytes       INTEGER NOT NULL DEFAULT 0,
	created_at      INTEGER NOT NULL,
	updated_at      INTEGER NOT NULL,
	finished_at     INTEGER,
	UNIQUE (scope_id, build_key, generation)
);
CREATE UNIQUE INDEX jobs_one_active_per_key ON jobs(scope_id, build_key) WHERE state NOT IN ('ready', 'failed', 'cancelled');
CREATE INDEX jobs_by_state ON jobs(state, created_at);

CREATE TRIGGER jobs_insert_queued BEFORE INSERT ON jobs WHEN NEW.state <> 'queued'
BEGIN SELECT RAISE(ABORT, 'jobs start queued'); END;

CREATE TRIGGER jobs_state_transition BEFORE UPDATE OF state ON jobs
WHEN OLD.state <> NEW.state AND (OLD.state || '>' || NEW.state) NOT IN (%[2]s)
BEGIN SELECT RAISE(ABORT, 'illegal job transition'); END;

CREATE TRIGGER jobs_terminal_frozen BEFORE UPDATE ON jobs WHEN OLD.state IN ('ready', 'failed', 'cancelled')
BEGIN SELECT RAISE(ABORT, 'terminal job is immutable'); END;

CREATE TABLE job_events (
	job_id      TEXT NOT NULL REFERENCES jobs(id),
	seq         INTEGER NOT NULL,
	from_state  TEXT,
	to_state    TEXT NOT NULL,
	owner_epoch INTEGER NOT NULL,
	at          INTEGER NOT NULL,
	code        TEXT,
	PRIMARY KEY (job_id, seq)
);

CREATE TABLE job_logs (
	job_id TEXT NOT NULL REFERENCES jobs(id),
	seq    INTEGER NOT NULL,
	phase  TEXT NOT NULL,
	line   TEXT NOT NULL,
	PRIMARY KEY (job_id, seq)
);

CREATE TABLE subscriptions (
	id          TEXT PRIMARY KEY,
	scope_id    INTEGER NOT NULL REFERENCES scopes(id),
	job_id      TEXT NOT NULL REFERENCES jobs(id),
	state       TEXT NOT NULL CHECK (state IN ('active', 'delivered', 'failed', 'cancelled')),
	version_id  TEXT REFERENCES versions(id),
	created_at  INTEGER NOT NULL,
	resolved_at INTEGER,
	CHECK ((state = 'delivered') = (version_id IS NOT NULL))
);
CREATE INDEX subscriptions_by_job ON subscriptions(job_id, state);

CREATE TRIGGER subscriptions_resolved_frozen BEFORE UPDATE ON subscriptions WHEN OLD.state <> 'active'
BEGIN SELECT RAISE(ABORT, 'resolved subscription is immutable'); END;

CREATE TABLE requests (
	scope_id        INTEGER NOT NULL REFERENCES scopes(id),
	request_id      TEXT NOT NULL,
	kind            TEXT NOT NULL CHECK (kind IN ('submit', 'refresh', 'retry')),
	build_key       TEXT NOT NULL,
	retry_of        TEXT,
	outcome         TEXT NOT NULL CHECK (outcome IN ('hit', 'joined', 'queued')),
	job_id          TEXT REFERENCES jobs(id),
	subscription_id TEXT REFERENCES subscriptions(id),
	version_id      TEXT REFERENCES versions(id),
	created_at      INTEGER NOT NULL,
	PRIMARY KEY (scope_id, request_id)
);

CREATE TRIGGER requests_immutable BEFORE UPDATE ON requests
BEGIN SELECT RAISE(ABORT, 'request results are immutable'); END;

CREATE TABLE versions (
	id                         TEXT PRIMARY KEY,
	scope_id                   INTEGER NOT NULL REFERENCES scopes(id),
	build_key                  TEXT NOT NULL,
	generation                 INTEGER NOT NULL,
	fingerprint                TEXT NOT NULL,
	recipe_sha256              TEXT NOT NULL,
	context_digest             TEXT NOT NULL,
	resolved_sources           TEXT NOT NULL,
	architecture               TEXT NOT NULL,
	contract_version           INTEGER NOT NULL,
	built_from_commit          TEXT NOT NULL,
	job_id                     TEXT NOT NULL UNIQUE REFERENCES jobs(id),
	created_at                 INTEGER NOT NULL,
	verified_at                INTEGER NOT NULL,
	verification_report_digest TEXT NOT NULL,
	UNIQUE (scope_id, build_key, generation)
);

CREATE TRIGGER versions_immutable BEFORE UPDATE ON versions
BEGIN SELECT RAISE(ABORT, 'image versions are immutable'); END;

CREATE TABLE version_status (
	version_id   TEXT PRIMARY KEY REFERENCES versions(id),
	availability TEXT NOT NULL CHECK (availability IN ('available', 'missing')),
	updated_at   INTEGER NOT NULL
);

CREATE TABLE last_good (
	scope_id   INTEGER NOT NULL REFERENCES scopes(id),
	build_key  TEXT NOT NULL,
	version_id TEXT NOT NULL REFERENCES versions(id),
	generation INTEGER NOT NULL,
	updated_at INTEGER NOT NULL,
	PRIMARY KEY (scope_id, build_key)
);

CREATE TRIGGER last_good_forward_only BEFORE UPDATE ON last_good WHEN NEW.generation <= OLD.generation
BEGIN SELECT RAISE(ABORT, 'last-good pointer only moves forward'); END;

CREATE TABLE cleanup (
	id         INTEGER PRIMARY KEY,
	kind       TEXT NOT NULL CHECK (kind IN ('spool', 'attempt')),
	job_id     TEXT REFERENCES jobs(id),
	ref        TEXT NOT NULL,
	target     TEXT NOT NULL,
	created_at INTEGER NOT NULL,
	done_at    INTEGER,
	UNIQUE (kind, ref)
);
CREATE INDEX cleanup_pending ON cleanup(done_at, id);
`

func sqlList(items []string) string {
	quoted := make([]string, len(items))
	for i, s := range items {
		quoted[i] = "'" + strings.ReplaceAll(s, "'", "''") + "'"
	}
	return strings.Join(quoted, ", ")
}

func schemaSQL() string {
	states := make([]string, len(AllStates))
	for i, s := range AllStates {
		states[i] = string(s)
	}
	return fmt.Sprintf(schemaV1, sqlList(states), sqlList(transitionPairs()))
}

func migrate(ctx context.Context, db *sql.DB) error {
	tx, err := db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	var v int
	if err := tx.QueryRowContext(ctx, "PRAGMA user_version").Scan(&v); err != nil {
		return err
	}
	switch {
	case v == schemaVersion:
		return nil
	case v > schemaVersion:
		return fmt.Errorf("imagebuild store: database schema %d is newer than this binary (%d)", v, schemaVersion)
	}
	if _, err := tx.ExecContext(ctx, schemaSQL()); err != nil {
		return fmt.Errorf("imagebuild store: create schema: %w", err)
	}
	if _, err := tx.ExecContext(ctx, fmt.Sprintf("PRAGMA user_version = %d", schemaVersion)); err != nil {
		return err
	}
	return tx.Commit()
}
