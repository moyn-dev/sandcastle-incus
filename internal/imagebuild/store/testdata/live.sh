#!/usr/bin/env bash
# Live check of the image build store on a real on-disk database (#472 PR 07).
#
# For each durable step of a claimant (claim, exporting, importing,
# candidate, verifying, ready): seed a previous good version, race 32
# refresh submitters and 4 claimants as separate processes, SIGKILL the
# claimant that won right after that step committed, inspect the rows with
# sqlite3, restart (recover + finish), and inspect again.
#
# Usage: internal/imagebuild/store/testdata/live.sh [LOG]
set -euo pipefail

repo=$(cd "$(dirname "$0")/../../../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
log=${1:-/dev/stdout}
driver=$work/driver
(cd "$repo" && go build -o "$driver" ./internal/imagebuild/store/testdata/driver)

fail() { echo "FAIL: $*" | tee -a "$log" >&2; exit 1; }
q() { sqlite3 -batch -noheader "$db" "$1"; }
expect() { # expect NAME SQL WANT
	local got
	got=$(q "$2")
	[[ $got == "$3" ]] || fail "step $step: $1 = '$got', want '$3'"
	echo "  ok $1 = $got" >>"$log"
}

for step in 1 2 3 4 5 6; do
	db=$work/step$step.db
	echo "== kill after durable step $step ($(date -u +%FT%TZ))" >>"$log"
	"$driver" seed "$db" >/dev/null

	pids=()
	for i in $(seq 1 32); do
		"$driver" submit "$db" "req-$i" >"$work/submit-$step-$i.json" &
		pids+=($!)
	done
	for p in "${pids[@]}"; do wait "$p" || fail "a submitter failed"; done
	expect "queued outcomes" "SELECT COUNT(*) FROM requests WHERE kind='refresh' AND outcome='queued'" 1
	expect "joined outcomes" "SELECT COUNT(*) FROM requests WHERE kind='refresh' AND outcome='joined'" 31

	# Four claimants race; the winner hangs after $step, the rest find nothing.
	cpids=()
	for c in 1 2 3 4; do
		"$driver" claim "$db" "claimant-$c" "$step" >"$work/claim-$step-$c.out" 2>&1 &
		cpids+=($!)
	done
	winner=
	for _ in $(seq 1 200); do
		for c in 1 2 3 4; do
			if grep -q "^durable $step " "$work/claim-$step-$c.out"; then winner=$c; fi
		done
		[[ -n $winner ]] && break
		sleep 0.05
	done
	[[ -n $winner ]] || fail "no claimant reached step $step"
	kill -9 "${cpids[$((winner - 1))]}"
	for c in 1 2 3 4; do
		[[ $c == "$winner" ]] && continue
		wait "${cpids[$((c - 1))]}" || fail "loser claimant $c errored: $(cat "$work/claim-$step-$c.out")"
		grep -q "nothing to claim" "$work/claim-$step-$c.out" || fail "claimant $c also claimed"
	done
	wait "${cpids[$((winner - 1))]}" 2>/dev/null || true
	echo "  claimant-$winner killed after: $(tail -1 "$work/claim-$step-$winner.out")" >>"$log"

	# After the kill, before restart.
	expect "active jobs for key" "SELECT COUNT(*) FROM jobs WHERE state NOT IN ('ready','failed','cancelled')" "$([[ $step == 6 ]] && echo 0 || echo 1)"
	expect "owned jobs" "SELECT COUNT(*) FROM jobs WHERE owner IS NOT NULL" "$([[ $step == 6 ]] && echo 0 || echo 1)"
	expect "live spools for key" "SELECT COUNT(*) FROM spools WHERE released_at IS NULL" "$([[ $step == 6 ]] && echo 0 || echo 1)"
	expect "previous fingerprint intact" "SELECT fingerprint FROM versions WHERE generation=1" fp-prev
	expect "last good" "SELECT v.fingerprint FROM last_good lg JOIN versions v ON v.id=lg.version_id" "$([[ $step == 6 ]] && echo fp-new || echo fp-prev)"

	# Restart: a new process recovers the lapsed claim and finishes.
	"$driver" recover "$db" >"$work/recover-$step.out" 2>&1 || fail "recover: $(cat "$work/recover-$step.out")"
	echo "  restart: $(tr '\n' ' ' <"$work/recover-$step.out")" >>"$log"

	expect "active jobs" "SELECT COUNT(*) FROM jobs WHERE state NOT IN ('ready','failed','cancelled')" 0
	expect "owners left" "SELECT COUNT(*) FROM jobs WHERE owner IS NOT NULL" 0
	expect "orphaned subscribers" "SELECT COUNT(*) FROM subscriptions s JOIN jobs j ON j.id=s.job_id WHERE s.state='active'" 0
	expect "delivered refresh subscribers" "SELECT COUNT(*) FROM subscriptions s JOIN requests r ON r.subscription_id=s.id WHERE r.kind='refresh' AND s.state='delivered'" 32
	expect "terminal decisions per job" "SELECT group_concat(n) FROM (SELECT COUNT(*) n FROM job_events WHERE to_state IN ('ready','failed','cancelled') GROUP BY job_id)" "1,1"
	expect "versions" "SELECT group_concat(generation || ':' || fingerprint, ' ') FROM (SELECT * FROM versions ORDER BY generation)" "1:fp-prev 2:fp-new"
	expect "last good" "SELECT v.fingerprint FROM last_good lg JOIN versions v ON v.id=lg.version_id" fp-new
	expect "attempt epochs cleaned" "SELECT COUNT(*) FROM cleanup WHERE kind='attempt'" "$([[ $step == 6 ]] && echo 2 || echo 3)"
	expect "integrity" "PRAGMA integrity_check" ok
	echo "  events: $(q "SELECT group_concat(COALESCE(from_state,'-') || '>' || to_state || '@' || e.owner_epoch, ' ') FROM job_events e JOIN jobs j ON j.id=e.job_id WHERE j.generation=2")" >>"$log"
done
echo "PASS live: 6 kill points, 32 submitters and 4 claimants each" | tee -a "$log"
