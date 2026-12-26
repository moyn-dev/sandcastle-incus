# With simulated GitHub, after the terminal steps: stop and delete a Box and keep its archive (#265), as
# docs/e2e-sc2.md "Kitchen: delete a Box and keep its archive" has it. BOX is the Box of launch-c.
# shellcheck shell=bash

delete_people() {
  signin_kitchen >/dev/null
  browser "signin reader.jar e2e-reader -d read=$GITHUB_ORG/kitchen; signin stranger.jar e2e-stranger" >/dev/null
}
# act <jar> <method> <path>: the status and where it redirects.
act() { browser "post $1 $3 -X $2"; }
archives() { browser "page $1 '/?view=deleted' | jq -c '[.props.archives[]? | select(.machine == \"$BOX\") | .id]'"; }

delete_stop() {
  delete_people
  has "$(boxes)" "$BOX running" "Boxes"
  rc_of box "$BOX" 'mkdir -p ~/.claude/projects/-e2e && printf "%s\n" "{\"type\":\"user\",\"timestamp\":\"2026-12-05T10:00:00Z\",\"message\":{\"content\":\"e2e archive prompt with ghp_e2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2E from 10.11.12.13\"}}" > ~/.claude/projects/-e2e/e2e-session.jsonl'
  same "$rc" 0 "a session file on the Box"
  rc_of act jar POST "/boxes/$BOX/stop"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the stop did not redirect to a job page"
  rc_of browser "job_end jar $job | jq -r '.props.job.state, (.props.phases | map(.name) | join(\" \")), (.props.phases[-1].lines[-1])'"
  same "$(sed -n 1p <<<"$out")" "done" "the stop job"
  same "$(sed -n 2p <<<"$out")" stop "its phases"
  matches "$(sed -n 3p <<<"$out")" "^Work: (clean|not pushed, or the Box did not say)\. Stopped\.$" "its last line"
  has "$(boxes)" "$BOX stopped" "Boxes"
  # The Dashboard without a view lists running Boxes only: the stopped Box is in the view mine, where /boxes, the
  # Box list before #428, sends a browser.
  rc_of browser "page jar '/?view=mine' | jq -r '.props.boxes[] | select(.machine == \"$BOX\") | .work'"
  matches "$out" "^(clean|not_pushed)$" "the Box's work on the Dashboard"
  rc_of browser "answer jar /boxes"
  same "$out" "302 $K/?view=mine" "the Box list's old address"
}

delete_launcher_only() {
  delete_people
  rc_of act reader.jar DELETE "/boxes/$BOX"
  same "$out" "403 " "a reader's delete"
  rc_of act stranger.jar DELETE "/boxes/$BOX"
  same "$out" "404 " "a stranger's delete"
  rc_of act stranger.jar POST "/boxes/$BOX/stop"
  same "$out" "404 " "a stranger's stop"
  has "$(boxes)" "$BOX " "Boxes"
}

# delete_job <job path>: the delete job's page once it ended, as "state / phases".
delete_job() { browser "job_end jar $1 240 | jq -r '\"\\(.props.job.kind) \\(.props.job.state): \" + ([.props.phases[] | \"\\(.name) \\(.outcome)\"] | join(\", \"))'"; }

delete_box() {
  delete_people
  rc_of act jar DELETE "/boxes/$BOX"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the delete did not redirect to a job page"
  rc_of delete_job "$job"
  matches "$out" "^delete done: machine (done|already), pack (done|already), fetch (done|already), verify (done|already), keep (done|already), delete (done|already)$" "the delete job"
  hasnt "$(boxes)" "$BOX " "Boxes"
}

delete_archive() {
  delete_people
  browser "signin writer.jar e2e-writer -d write=$GITHUB_ORG/kitchen" >/dev/null
  local id
  id="$(archives jar | jq -r '.[0] // empty')"
  [ -n "$id" ] || fail "the Dashboard's view deleted lists no archive of $BOX"
  echo "$id" >"$E2E_STATE/archive"
  local who
  for who in jar reader.jar writer.jar; do
    rc_of browser "page $who /archives/$id | jq -c '{component, session: ([.. | objects | select(.id? == \"e2e-session\")] | length > 0)}'"
    same "$out" '{"component":"Archives/Show","session":true}' "the archive's page for $who"
    rc_of browser "page $who /archives/$id/sessions/e2e-session | jq -r '.component, (tostring | contains(\"e2e archive prompt\")), (tostring | contains(\"[secret]\") and contains(\"[private address]\")), (tostring | contains(\"ghp_e2e\") or contains(\"10.11.12.13\"))'"
    same "$out" $'Archives/Session\ntrue\ntrue\nfalse' "the session's page for $who: the prompt, redacted"
    # The download is not redacted: with read access alone there is none (#296).
    if [ "$who" = reader.jar ]; then
      rc_of browser "code $who /archives/$id/download; page $who /archives/$id | jq -c .props.archive.download"
      same "$out" $'404\nfalse' "the download with read access"
      continue
    fi
    rc_of browser "command -v zstd >/dev/null || { export DEBIAN_FRONTEND=noninteractive; apt-get install -y -q zstd >/dev/null; }
      curl -sS -b $who -D headers -o a.tar.zst $K/archives/$id/download && grep -i -e '^content-type' -e '^content-disposition' headers | tr -d '\r' && zstd -t -q a.tar.zst && tar --zstd -tf a.tar.zst | grep -e '\.claude/projects/-e2e/e2e-session.jsonl' -e '\.t3/\$'"
    same "$rc" 0 "the download for $who"
    has "$out" "content-type: application/zstd" "the download's headers"
    matches "$out" "content-disposition: attachment; filename=\"$BOX-[0-9TZ:-]+\.tar\.zst\"" "the download's headers"
    has "$out" ".claude/projects/-e2e/e2e-session.jsonl" "the archive's files"
    has "$out" ".t3/" "the archive's files"
    rc_of browser "zstd -dc a.tar.zst | grep -ac ghp_e2e || true"
    differs "$out" 0 "the token in the download, which is the Box's own files"
  done
  same "$(archives stranger.jar)" "[]" "archives a stranger sees"
  # Each run of these steps deletes the Box again and keeps one more archive of it: this run's is $id.
  rc_of browser "for who in jar reader.jar stranger.jar; do page \$who '/?view=deleted' | jq -c '{component, view: .props.view, archives: [.props.archives[] | select(.machine == \"$BOX\" and .id == $id) | .id]}'; done"
  same "$out" "{\"component\":\"Dashboard\",\"view\":\"deleted\",\"archives\":[$id]}"$'\n'"{\"component\":\"Dashboard\",\"view\":\"deleted\",\"archives\":[$id]}"$'\n''{"component":"Dashboard","view":"deleted","archives":[]}' "the Deleted view of the Dashboard"
  rc_of browser "code stranger.jar /archives/$id; code stranger.jar /archives/$id/download; code stranger.jar /archives/$id/sessions/e2e-session"
  same "$out" $'404\n404\n404' "the archive for a stranger"
}

# delete_under_way: a Box for issue 7 again, with sessions that take seconds to pack and fetch, and its delete
# started and seen in pack or fetch. Leaves the job's path in $job and the archives before it in $before.
delete_under_way() {
  before="$(archives jar | jq length)"
  signin_kitchen >/dev/null
  rc_of browser "post jar /$GITHUB_ORG/kitchen/issues/7"
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  browser "job_end jar $job" >/dev/null
  has "$(boxes)" "$BOX running" "Boxes"
  rc_of box "$BOX" 'mkdir -p ~/.claude/projects/-e2e && head -c 400000000 /dev/urandom >~/.claude/projects/-e2e/big.jsonl'
  same "$rc" 0 "a large session file on the Box"
  delete_people
  rc_of act jar DELETE "/boxes/$BOX"
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the delete did not redirect to a job page"
  local n=0 state
  while :; do
    state="$(job_now "$job" 2>/dev/null)"
    case "$state" in "running pack" | "running fetch") break ;; done* | failed*) fail "the delete ended before it could be interrupted: $state" ;; esac
    n=$((n + 1))
    [ "$n" -lt 300 ] || fail "the delete never reached pack or fetch: $state"
  done
  echo "   the delete is under way: $state"
}
# job_now <job path>: the job's state and the phases that have not ended, as "running pack,fetch".
job_now() { browser "page jar $1 | jq -r '.props.job.state + \" \" + ([.props.phases[] | select(.outcome == null) | .name] | join(\",\"))'"; }
# said_interrupted <job path>: how often the job's log says that it runs again after an interruption.
said_interrupted() { browser "page jar $1 | jq -r '[.props.notes[]?, .props.phases[].lines[]?] | join(\"\n\")' | grep -c 'The Kitchen was interrupted during this delete' || true"; }
# delete_ended <job path> <archives before>: the job ended as an uninterrupted delete does, and nothing less.
# An attempt that was cut leaves its phases on the job's page before those of the attempt that ran again.
# One cut in its delete phase leaves that phase without an outcome (the page shows it interrupted), and the
# attempt that runs again finds the Box gone and ends after its first phase.
delete_ended() {
  rc_of delete_job "$1"
  matches "$out" "^delete done: (.*, )?machine (done|already), pack (done|already), fetch (done|already), verify (done|already), keep (done|already), delete ((done|already)|null, machine (done|already))$" "the delete job"
  hasnt "$(boxes)" "$BOX " "Boxes"
  same "$(archives jar | jq length)" "$(($2 + 1))" "archives of the Box"
}

# A restart is what `sc-adm kitchen deploy` and `sc-adm update` do. The unit's stop signals the worker alone
# (KillMode=mixed), which finishes its job within the stop timeout of 30 seconds: so the restart returns when the
# job has ended, and the job was not interrupted. A delete that needs longer is cut and runs again.
delete_restarted() {
  local before job state
  delete_under_way
  kitchen "systemctl restart kitchen-queue"
  state="$(job_now "$job")"
  echo "   right after the restart of kitchen-queue: $state"
  case "$state" in
    done*) same "$(said_interrupted "$job")" 0 "the job's log says it was interrupted" ;;
    running* | queued*) echo "   the delete did not end within the stop timeout and was cut; it runs again" ;;
    *) fail "the job right after the restart: $state" ;;
  esac
  delete_ended "$job" "$before"
}

# The worker and the sc it runs are killed, as by a crash or a stop that ran out of time. The queue gives the job
# to the next worker about a minute later, and that attempt starts over.
delete_killed() {
  local before job state
  delete_under_way
  kitchen "systemctl kill --signal=KILL kitchen-queue"
  state="$(job_now "$job")"
  matches "$state" "^running" "the job right after the kill: it had not ended"
  has "$(boxes)" "$BOX running" "Boxes right after the kill"
  delete_ended "$job" "$before"
  differs "$(said_interrupted "$job")" 0 "the job's log says it was interrupted"
}

delete_keep_time() {
  rc_of kitchen "grep '^KITCHEN_ARCHIVE_DAYS=' /etc/kitchen/env; systemctl list-timers kitchen-scheduler.timer --no-pager | grep -c kitchen-scheduler.timer"
  same "$out" $'KITCHEN_ARCHIVE_DAYS="0"\n1' "archives kept for good by default (#436), and the scheduler's timer"
}

step delete-b "stop notes the work and stops the Box" delete_stop
step delete-c "only the launcher deletes" delete_launcher_only
step delete-d "delete: six phases, the Box is gone" delete_box
step delete-e "the archive is listed and read by who can read the repository, and downloaded by who can write to it" delete_archive
step delete-h "a restart of the queue worker lets a delete finish" delete_restarted
step delete-j "a delete whose worker is killed runs again and finishes" delete_killed
step delete-i "the keep time is deployed and the scheduler runs" delete_keep_time
