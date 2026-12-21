#!/usr/bin/env bash
# Perf baseline for the image build store (#472 PR 07) on the repository's
# pinned SQLite driver: idle file sizes after open, then five runs of one
# sequential batch of builds plus a log flood at 16x the log cap. Fails on
# more than one active job or live spool per key, any lost claim, or
# retained log bytes past the cap.
#
# Usage: internal/imagebuild/store/testdata/perf.sh [N] [LOG]
set -euo pipefail

repo=$(cd "$(dirname "$0")/../../../.." && pwd)
n=${1:-500}
log=${2:-/dev/stdout}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
(cd "$repo" && go build -o "$work/driver" ./internal/imagebuild/store/testdata/driver)

fail() { echo "FAIL: $*" | tee -a "$log" >&2; exit 1; }
sizes() { stat -c '%n=%s' "$1" "$1-wal" "$1-shm" 2>/dev/null | sed "s|$work/||" | tr '\n' ' '; }

{
	echo "# perf $(date -u +%FT%TZ) head=$(git -C "$repo" rev-parse --short HEAD)"
	echo "# $(cd "$repo" && go list -m -f '{{.Path}} {{.Version}}' modernc.org/sqlite), $(nproc) cpus, $(uname -m), $(df -T "$work" | awk 'NR==2{print $2}') temp fs"
} >>"$log"

# Idle: a database that has only been opened and migrated, then closed.
"$work/driver" submit "$work/idle.db" probe >/dev/null
sqlite3 "$work/idle.db" "DELETE FROM requests; DELETE FROM subscriptions; DELETE FROM job_events; DELETE FROM jobs; DELETE FROM spools; DELETE FROM scopes; VACUUM;"
echo "idle after migrate (sqlite3-vacuumed): $(sizes "$work/idle.db")" >>"$log"

for run in 1 2 3 4 5; do
	db=$work/run$run.db
	out=$("$work/driver" perf "$db" "$n")
	echo "run $run: $out | $(sizes "$db")" >>"$log"
	q() { sqlite3 -batch -noheader "$db" "$1"; }
	[[ $(q "SELECT COUNT(*) FROM (SELECT 1 FROM jobs WHERE state NOT IN ('ready','failed','cancelled') GROUP BY scope_id, build_key HAVING COUNT(*) > 1)") == 0 ]] || fail "two active jobs for one key"
	[[ $(q "SELECT COUNT(*) FROM (SELECT 1 FROM spools WHERE released_at IS NULL GROUP BY scope_id, build_key HAVING COUNT(*) > 1)") == 0 ]] || fail "two live spools for one key"
	[[ $(q "SELECT COUNT(*) FROM jobs WHERE state='ready'") == "$n" ]] || fail "lost claim: $(q "SELECT COUNT(*) FROM jobs WHERE state='ready'") of $n ready"
	[[ $(q "SELECT COUNT(*) FROM versions") == "$n" ]] || fail "versions != $n"
	retained=$(q "SELECT COALESCE(SUM(length(CAST(line AS BLOB))), 0) FROM job_logs l JOIN jobs j ON j.id = l.job_id WHERE j.state = 'building'")
	(( retained <= 65536 )) || fail "retained log bytes $retained > cap 65536"
	echo "  ok one active job and spool per key, $n/$n ready, flood log retained=$retained <= 65536" >>"$log"
done
echo "PASS perf" | tee -a "$log"
