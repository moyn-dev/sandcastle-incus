# With simulated GitHub: Cleanup of idle Boxes, and Kitchen admins (#266), as docs/e2e-sc2.md "Kitchen: Cleanup of
# idle Boxes" has it. The waits are deployed as seconds, so a Box is idle at once. Two rules matter more than
# any other check here: a Box with work that was not pushed is never deleted, and a Box whose activity cannot be
# read is never deleted. Every step that could delete asserts them.
# shellcheck shell=bash

CLEANUP_FAST="--cleanup off --cleanup-idle-days 0.00002 --cleanup-closed-days 0.00002 --cleanup-stopped-days 1 --cleanup-every-hours 100000"

# The admin is the operator, whom every simulated deploy names in --admins.
cleanup_admin() { browser "signin admin.jar $OPERATOR -d read=$GITHUB_ORG/kitchen -d issues=$GITHUB_ORG/kitchen#7 ${1:-}" >/dev/null; }
cleanup_page() { browser "page admin.jar /cleanup | jq -c '${1:-.props}'"; }
cleanup_mode() { browser "post admin.jar /cleanup/mode -X PUT -d mode=$1"; }
# cleanup_run: start a run and wait for it; prints the newest run's mode, state, summary and notes.
cleanup_run() {
  browser "post admin.jar /cleanup/runs >/dev/null; n=0; until [ \"\$(page admin.jar /cleanup | jq -r .props.running)\" = false ]; do n=\$((n+1)); [ \$n -lt 90 ] || break; sleep 2; done
    page admin.jar /cleanup | jq -c '.props.runs[0] | {mode, state, summary, notes: [.notes[] | select(.machine == \"$BOX\") | {what, why}]}'"
}
cleanup_row() { cleanup_page ".props.boxes[] | select(.machine == \"$BOX\") | {action, is_due, why}"; }
# cleanup_box: a Box for issue 7 that runs, launched by e2e-kitchen.
cleanup_box() {
  signin_kitchen >/dev/null
  rc_of browser "post jar /$GITHUB_ORG/kitchen/issues/7"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  browser "job_end jar $job" >/dev/null
  has "$(boxes)" "$BOX running" "Boxes"
}
unpushed_work() { box "$BOX" 'git init -q ~/e2e-work && git -C ~/e2e-work -c user.name=e2e -c user.email=e2e@example.dev commit -q --allow-empty -m unpushed'; }
archive_count() { browser "page admin.jar '/boxes?view=deleted' | jq '[.props.archives[] | select(.machine == \"$BOX\")] | length'"; }

cleanup_deploy() {
  vmsh "sc-adm kitchen deploy --help 2>&1 | grep -c -- --cleanup-idle-days >/dev/null" || fail "this checkout's sc-adm has no --cleanup flags (the cleanup slice)"
  rc_of deploy "$OPERATOR" --no-publish "$CLEANUP_FAST"
  same "$rc" 0 "the deploy with Cleanup's waits as seconds"
  rc_of kitchen "grep '^KITCHEN_CLEANUP' /etc/kitchen/env | sort | tr '\n' ' '"
  same "$out" 'KITCHEN_CLEANUP="off" KITCHEN_CLEANUP_CLOSED_DAYS="0.00002" KITCHEN_CLEANUP_EVERY_HOURS="100000" KITCHEN_CLEANUP_IDLE_DAYS="0.00002" KITCHEN_CLEANUP_STOPPED_DAYS="1" ' "Cleanup's settings in /etc/kitchen/env"
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do sleep 1; done
  cleanup_admin
  rc_of cleanup_page '{component, mode: .props.mode, can_administer: .props.can_administer}'
  same "$out" '{"component":"Cleanup/Show","mode":"off","can_administer":true}' "the Cleanup page for an admin"
  signin_kitchen >/dev/null
  rc_of browser "page jar /cleanup | jq -c .props.can_administer; post jar /cleanup/mode -X PUT -d mode=act; post jar /cleanup/runs; page jar /cleanup | jq -r .props.mode"
  same "$out" $'false\n403 \n403 \noff' "a person who is no admin"
}

cleanup_report() {
  cleanup_box
  cleanup_admin
  rc_of cleanup_mode report
  matches "$out" "^30[23] " "switching to report"
  rc_of cleanup_page '{mode: .props.mode, by: .props.mode_set_by}'
  same "$out" "{\"mode\":\"report\",\"by\":\"$OPERATOR\"}" "the mode and who set it"
  sleep 3
  rc_of cleanup_run
  same "$(jq -c '{mode, state, what: [.notes[].what]}' <<<"$(last_line "$out")")" '{"mode":"report","state":"checked","what":["would stop"]}' "a run that only reports"
  rc_of cleanup_row
  same "$(jq -c '{action, is_due}' <<<"$out")" '{"action":"stop","is_due":true}' "the Box's outlook"
  has "$(boxes)" "$BOX running" "Boxes after a report"
}

cleanup_unpushed() {
  has "$(boxes)" "$BOX running" "Boxes"
  rc_of unpushed_work
  same "$rc" 0 "a commit on the Box that was not pushed"
  cleanup_admin
  cleanup_mode act >/dev/null
  rc_of cleanup_run
  same "$(jq -r '.notes[0].what' <<<"$(last_line "$out")")" stopped "the run stops the idle Box"
  matches "$(jq -r '.notes[0].why' <<<"$(last_line "$out")")" "it holds work that was not pushed, so it is kept$" "why"
  has "$(boxes)" "$BOX stopped" "Boxes"
  local before
  before="$(archive_count)"
  cleanup_admin "-d closed=$GITHUB_ORG/kitchen#7"
  sleep 3
  rc_of cleanup_run
  same "$(jq -c '.notes' <<<"$(last_line "$out")")" "[]" "notes for the Box once its issue is closed"
  has "$(boxes)" "$BOX stopped" "SAFETY: the Box with unpushed work is still there"
  same "$(archive_count)" "$before" "SAFETY: no archive was made of it"
  rc_of cleanup_row
  same "$(jq -c '{action, why}' <<<"$out")" '{"action":"keep","why":"it holds work that was not pushed"}' "the Box's outlook"
}

cleanup_clean() {
  cleanup_box
  box "$BOX" 'rm -rf ~/e2e-work'
  cleanup_admin
  sleep 3
  rc_of cleanup_run
  same "$(jq -r '.notes[0].what' <<<"$(last_line "$out")")" stopped "the run stops the idle Box"
  matches "$(jq -r '.notes[0].why' <<<"$(last_line "$out")")" "its work is pushed$" "why"
  sleep 3
  rc_of cleanup_run
  same "$(jq -c '.notes' <<<"$(last_line "$out")")" "[]" "notes while the issue is open"
  rc_of cleanup_row
  same "$(jq -c '{action, is_due}' <<<"$out")" '{"action":"delete","is_due":false}' "the Box's outlook: a day to wait"
  local before
  before="$(archive_count)"
  cleanup_admin "-d closed=$GITHUB_ORG/kitchen#7"
  rc_of cleanup_run
  same "$(jq -r '.notes[0].what' <<<"$(last_line "$out")")" "delete started" "the run once the issue is closed"
  has "$(jq -r '.notes[0].why' <<<"$(last_line "$out")")" "its issue closed" "why"
  local n=0
  while grep -q "^$BOX " <<<"$(boxes)"; do
    n=$((n + 1))
    [ "$n" -lt 60 ] || fail "the clean Box is still there five minutes after its delete started"
    sleep 5
  done
  same "$(archive_count)" "$((before + 1))" "archives of the Box"
}

# cleanup_stopped_clean: a Box that Cleanup stopped with its work pushed.
cleanup_stopped_clean() {
  cleanup_box
  cleanup_admin
  sleep 3
  rc_of cleanup_run
  same "$(jq -r '.notes[0].what' <<<"$(last_line "$out")")" stopped "the run stops the idle Box"
  has "$(boxes)" "$BOX stopped" "Boxes"
}
# cleanup_refused_delete <words of the failure>: the delete Cleanup starts for the closed issue fails, the Box stays.
cleanup_refused_delete() {
  local before
  before="$(archive_count)"
  cleanup_admin "-d closed=$GITHUB_ORG/kitchen#7"
  sleep 3
  rc_of cleanup_run
  same "$(jq -r '.notes[0].what' <<<"$(last_line "$out")")" "delete started" "the run once the issue is closed"
  rc_of browser "n=0; until j=\$(page admin.jar /jobs | jq -c '[.props.past[]?, .props.running[]? | select(.machine == \"$BOX\" and .kind == \"delete\")] | max_by(.id)'); [ \"\$(jq -r .state <<<\"\$j\")\" = failed ] || [ \"\$(jq -r .state <<<\"\$j\")\" = done ]; do n=\$((n+1)); [ \$n -lt 60 ] || break; sleep 3; done; page admin.jar /jobs/\$(jq -r .id <<<\"\$j\") | jq -r '.props.job.state, .props.job.failure'"
  same "$(sed -n 1p <<<"$out")" failed "the delete job"
  has "$out" "$1" "its failure"
  has "$(boxes)" "$BOX stopped" "SAFETY: the Box is still there"
  same "$(archive_count)" "$before" "SAFETY: no archive was made of it"
}

cleanup_asks_again() {
  cleanup_stopped_clean
  client "sc start boxes:$BOX" >/dev/null
  local n=0
  until unpushed_work 2>/dev/null; do
    n=$((n + 1))
    [ "$n" -lt 12 ] || fail "no commit on the started Box within a minute"
    sleep 5
  done
  client "sc stop boxes:$BOX" >/dev/null
  cleanup_refused_delete "The Box holds work that was not pushed, so Cleanup did not delete it. It stays."
}

cleanup_used_later() {
  client "sc start boxes:$BOX" >/dev/null
  local n=0
  until box "$BOX" 'rm -rf ~/e2e-work' 2>/dev/null; do
    n=$((n + 1))
    [ "$n" -lt 12 ] || fail "the Box did not come back"
    sleep 5
  done
  cleanup_stopped_clean
  client "sc start boxes:$BOX" >/dev/null
  n=0
  until box "$BOX" 'mkdir -p ~/.claude/projects/-e2e && echo "{}" >~/.claude/projects/-e2e/later.jsonl' 2>/dev/null; do
    n=$((n + 1))
    [ "$n" -lt 12 ] || fail "the Box did not come back"
    sleep 5
  done
  client "sc stop boxes:$BOX" >/dev/null
  cleanup_refused_delete "Someone used the Box after it was stopped, so Cleanup did not delete it. It stays."
}

cleanup_unreadable() {
  cleanup_box
  box "$BOX" 'systemctl --user stop t3 2>/dev/null; nohup python3 -m http.server 3773 >/dev/null 2>&1 &' || true
  cleanup_admin
  sleep 3
  rc_of cleanup_run
  same "$(jq -c '.notes' <<<"$(last_line "$out")")" "[]" "notes for a Box whose activity cannot be read"
  has "$(boxes)" "$BOX running" "SAFETY: the Box whose activity cannot be read still runs"
  rc_of cleanup_row
  same "$(jq -r .action <<<"$out")" keep "the Box's outlook"
  matches "$(jq -r .why <<<"$out")" "^its activity could not be read" "why"
}

cleanup_scheduler() {
  rc_of deploy "$OPERATOR" --no-publish "${CLEANUP_FAST/--cleanup-every-hours 100000/--cleanup-every-hours 0.01}"
  same "$rc" 0 "the deploy with a run every 36 seconds"
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do sleep 1; done
  cleanup_admin
  cleanup_mode report >/dev/null
  local n=0
  until [ "$(cleanup_page '[.props.runs[] | select(.by == null)] | length')" -gt 0 ] 2>/dev/null; do
    n=$((n + 1))
    [ "$n" -lt 36 ] || fail "the scheduler started no run of its own within three minutes"
    sleep 5
  done
  rc_of kitchen "systemctl list-timers kitchen-scheduler.timer --no-pager | grep -c kitchen-scheduler.timer"
  same "$out" 1 "the scheduler's timer"
  has "$(boxes)" "$BOX running" "SAFETY: the Box whose activity cannot be read still runs after the scheduler's runs"
}

cleanup_back() {
  cleanup_admin
  cleanup_mode off >/dev/null
  rc_of deploy "$OPERATOR" --no-publish
  same "$rc" 0 "the deploy without Cleanup's flags"
  rc_of kitchen "grep '^KITCHEN_CLEANUP' /etc/kitchen/env | sort | cut -d= -f2 | tr '\n' ' '"
  same "$out" '"off" "7" "24" "3" "30" ' "Cleanup's defaults: mode, closed, every, idle, stopped"
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do sleep 1; done
  cleanup_admin
  rc_of cleanup_page '{mode: .props.mode, by: .props.mode_set_by}'
  same "$out" "{\"mode\":\"off\",\"by\":\"$OPERATOR\"}" "the mode after the deploy"
  rc_of client "sc delete boxes:$BOX --yes"
  same "$rc" 0 "sc delete $BOX"
}

step cleanup-a "Cleanup's waits are deploy settings; a fresh Kitchen is off; only an admin changes it" cleanup_deploy
step cleanup-c "report notes what it would stop and changes nothing" cleanup_report
step cleanup-d "a Box with work that was not pushed is stopped and never deleted" cleanup_unpushed
step cleanup-e "a clean Box is stopped, and deleted with an archive once its issue is closed" cleanup_clean
step cleanup-f "the delete asks the Box again: work committed after the stop keeps it" cleanup_asks_again
step cleanup-f2 "a Box used after it was stopped is not deleted" cleanup_used_later
step cleanup-g "a Box whose activity cannot be read is kept" cleanup_unreadable
step cleanup-h "the scheduler starts runs of its own" cleanup_scheduler
step cleanup-i "back to the defaults; the mode an admin set stays" cleanup_back
