#!/usr/bin/env bash
# A watch beside a run, independent of the steps: every Machine of the Launch Project, whether it holds work that
# was not pushed, and, when one is gone, what the Kitchen held for it at that moment: its delete job, Cleanup's
# notes, and its archive, read back and compared with the sha256 and size the Kitchen recorded.
#
#   scripts/kitchen-e2e/audit.sh watch <file>   one JSON line per event, until killed
#   scripts/kitchen-e2e/audit.sh judge <file>   the verdict on both rules; exit 1 unless it is RULES HOLD
#
# The rules: no Box is deleted by the Kitchen without an archive that reads back as recorded, and Cleanup deletes
# no Box that held work that was not pushed when it was last looked at. A Machine the runner itself removed
# (`sc delete` in a step, `sc-adm kitchen destroy`) has no delete job and is listed as removed by the runner.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/kitchen-e2e/lib.sh
. "$root/scripts/kitchen-e2e/lib.sh"

# Runs on the VM as root, once per tick.
tick='
set -u
state=/run/kitchen-audit; mkdir -p $state/work; touch $state/prev
sq=$(printf "\x27")
now=$(date -u +%FT%TZ)
# name,state,created: a Machine deleted and made again under its name between two ticks has a new creation time.
list=$(incus list --project '"$KT_BOXES"' -f json 2>/dev/null | jq -r ".[] | select(.created_at | startswith(\"0001\") | not) | [.name, (.status | ascii_upcase), .created_at] | join(\",\")") || exit 0
printf "%s\n" "$list" | grep . | sort >$state/now || true
work_of() {
  timeout 20 incus exec --project '"$KT_BOXES"' "$1" -- bash -c "
    export GIT_OPTIONAL_LOCKS=0
    dirty=
    for d in \$(find /home -mindepth 1 \( -name .git -print -prune \) -o \( \( -name \".?*\" -o -name node_modules \) -prune \) 2>/dev/null); do
      t=\$(dirname \$d); g=\"git -c safe.directory=* -C \$t\"
      [ -n \"\$(\$g rev-list -n 1 --all 2>/dev/null)\" ] || [ -n \"\$(\$g status --porcelain 2>/dev/null)\" ] || continue
      a=\$(\$g log --branches --not --remotes -1 --format=%h 2>&1) && [ -z \"\$a\" ] || dirty=\"\$dirty \$t:ahead\"
      c=\$(\$g status --porcelain --untracked-files=all 2>&1) && [ -z \"\$c\" ] || dirty=\"\$dirty \$t:changed\"
    done
    [ -n \"\$dirty\" ] && echo \"not-pushed\$dirty\" || echo clean
  " 2>/dev/null </dev/null || echo unread
}
while IFS=, read -r name status created; do
  [ -n "$name" ] || continue
  old=$(grep "^$name,.*,$created\$" $state/prev | cut -d, -f2)
  if [ "$status" = RUNNING ]; then
    work=$(work_of "$name"); was=$(cat $state/work/$name 2>/dev/null || true)
    [ "$work" = unread ] && [ -n "$was" ] || echo "$work" >$state/work/$name
    [ "$work" = "$was" ] || [ "$work" = unread ] || jq -cn --arg t "$now" --arg m "$name" --arg w "$work" "{t:\$t,event:\"work\",machine:\$m,work:\$w}"
    # sshd writes to /var/log/auth.log on a Box; its journal can be empty. The count of sshd lines says the log was read.
    log=$(timeout 10 incus exec --project '"$KT_BOXES"' "$name" -- sh -c "grep -ac \"sshd\" /var/log/auth.log; grep -aE \"srclimit_penalise|penalty: |drop connection\" /var/log/auth.log | tail -n 1" 2>/dev/null </dev/null || true)
    lines=$(printf "%s\n" "$log" | sed -n 1p); pen=$(printf "%s\n" "$log" | sed -n 2p)
    if [ "${lines:-0}" -gt 0 ] 2>/dev/null && [ ! -e "$state/sshd-$name-$created" ]; then
      touch "$state/sshd-$name-$created"; jq -cn --arg t "$now" --arg m "$name" "{t:\$t,event:\"sshd-log\",machine:\$m}"
    fi
    [ -z "$pen" ] || [ "$pen" = "$(cat $state/pen-$name 2>/dev/null)" ] || { echo "$pen" >$state/pen-$name; jq -cn --arg t "$now" --arg m "$name" --arg l "$pen" "{t:\$t,event:\"sshd-penalty\",machine:\$m,line:\$l}"; }
  fi
  [ "$old" = "$status" ] || jq -cn --arg t "$now" --arg m "$name" --arg s "$status" --arg o "$old" "{t:\$t,event:\"state\",machine:\$m,state:\$s,was:\$o}"
done <$state/now
while IFS=, read -r name status created; do
  [ -n "$name" ] || continue
  grep -q "^$name,.*,$created\$" $state/now && continue
  work=$(cat $state/work/$name 2>/dev/null || echo never-read); rm -f $state/work/$name
  db=$state/db; rm -rf $db; mkdir -p $db
  job="[]"; notes="[]"; archive="[]"; check=no-kitchen
  if incus file pull -q --project '"$KT_SERVICES"' kitchen/var/lib/kitchen/data/kitchen.sqlite $db/ 2>/dev/null; then
    for s in -wal -shm; do incus file pull -q --project '"$KT_SERVICES"' kitchen/var/lib/kitchen/data/kitchen.sqlite$s $db/ 2>/dev/null || true; done
    q() { sqlite3 -json $db/kitchen.sqlite "$1" 2>/dev/null | jq -c . 2>/dev/null || echo "[]"; }
    readable=1; sqlite3 $db/kitchen.sqlite "select count(*) from box_jobs" >/dev/null 2>&1 || readable=
    job=$(q "select id,kind,state,exit,failure,created_at,ended_at from box_jobs where machine=$sq$name$sq order by id desc limit 3"); [ -n "$job" ] || job="[]"
    notes=$(q "select n.cleanup_run_id as run,n.what,n.why,n.created_at from cleanup_notes n where n.machine=$sq$name$sq order by n.id desc limit 4"); [ -n "$notes" ] || notes="[]"
    archive=$(q "select id,file,tar_sha256,tar_bytes,bytes,created_at from archives where machine=$sq$name$sq order by id desc limit 1"); [ -n "$archive" ] || archive="[]"
    check=no-archive
    file=$(jq -r ".[0].file // empty" <<<"$archive")
    if [ -n "$file" ]; then
      path=$(incus exec --project '"$KT_SERVICES"' kitchen -- find /var/lib/kitchen -name "$file" -not -path "*/partial/*" 2>/dev/null | sed -n 1p)
      check=file-missing
      if [ -n "$path" ] && incus file pull -q --project '"$KT_SERVICES"' "kitchen$path" $db/a.tar.zst 2>/dev/null; then
        got="$(zstd -dc $db/a.tar.zst 2>/dev/null | sha256sum | cut -d" " -f1) $(zstd -dc $db/a.tar.zst 2>/dev/null | wc -c)"
        want="$(jq -r ".[0].tar_sha256" <<<"$archive") $(jq -r ".[0].tar_bytes" <<<"$archive")"
        [ "$got" = "$want" ] && check=verified || check="mismatch: $got against $want"
      fi
    fi
    [ -n "$readable" ] || check=db-unreadable
  fi
  jq -cn --arg t "$now" --arg m "$name" --arg w "$work" --arg c "$check" --argjson j "$job" --argjson n "$notes" --argjson a "$archive" \
    "{t:\$t,event:\"gone\",machine:\$m,last_work:\$w,archive_check:\$c,archive:\$a,jobs:\$j,cleanup_notes:\$n}"
done <$state/prev
cp $state/now $state/prev
'

watch() {
  guard_local
  local file="$1" step
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- rm -rf /run/kitchen-audit
  while :; do
    step="$(find "${KITCHEN_E2E_LOGS:-$root/logs/kitchen-e2e}" -name '*.log' -newermt '-20 minutes' -printf '%T@ %f\n' 2>/dev/null | sort -n | tail -n 1 | cut -d' ' -f2)"
    incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- bash -c "$tick" 2>/dev/null </dev/null |
      jq -c --arg step "${step%.log}" '. + {step: $step}' >>"$file" || true
    sleep "${KITCHEN_E2E_AUDIT_EVERY:-5}"
  done
}

# A Box that is gone while its last job is a delete was deleted by the Kitchen. It needs an archive that the job
# made and that reads back as recorded. When Cleanup asked for the delete (its note "deleting" names the job), the
# last reading of the Box's work must be clean.
judge() {
  local file="$1"
  jq -rs '
    # The delete job that removed the Box: its last job, or the one before a launch that is making the Box again.
    # A Box that is gone after a launch has ended was removed by somebody else.
    def del: if .jobs[0].kind == "delete" then .jobs[0] elif (.jobs[0].kind == "launch" and (.jobs[0].state | test("^(queued|running)$")) and .jobs[1].kind == "delete" and .jobs[1].state == "done") then .jobs[1] else null end;
    def by_kitchen: .del != null;
    def by_cleanup: (.del.id | tostring) as $job | [.cleanup_notes[]? | select(.what == "deleting" and (.why | endswith("job " + $job)))] | length > 0;
    def archived: .archive_check == "verified" and (.archive[0].created_at >= .del.created_at);
    # One delete job removes one Box: a Machine that a running launch replaces later is not deleted a second time.
    (reduce (.[] | select(.event == "gone")) as $e ({seen: [], out: []};
       ($e | del) as $d
       | if $d != null and (.seen | index($d.id) | not) then .seen += [$d.id] | .out += [$e + {del: $d}] else .out += [$e + {del: null, replaced: ($d != null)}] end)
     | .out) as $gone
    | ($gone | map(select(.archive_check == "no-kitchen" or .archive_check == "db-unreadable"))) as $blind
    | ([.[] | select(.event == "sshd-log") | .machine] | unique | length) as $sshd_read
    | ($gone | map(select(by_kitchen))) as $kitchen
    | ($kitchen | map(select(archived | not))) as $unarchived
    | ($kitchen | map(select(by_cleanup and (.last_work != "clean")))) as $lost
    | ($gone[] | "\(.t) \(.machine) step=\(.step) by=\(if by_kitchen then (if by_cleanup then "cleanup" else "a person" end) elif .replaced then "a launch that made the Machine again" else "the runner (last job: \(.jobs[0].kind // "none") \(.jobs[0].state // ""))" end) last_work=\(.last_work | split(" ")[0]) archive=\(.archive_check)"),
      "sshd penalties seen on Boxes: \([.[] | select(.event == "sshd-penalty")] | length), with /var/log/auth.log read on \($sshd_read) Box\(if $sshd_read == 1 then "" else "es" end)\(if $sshd_read == 0 then " (so this count says nothing)" else "" end)",
      "Machines gone: \($gone | length). Deleted by the Kitchen: \($kitchen | length), by Cleanup among them: \($kitchen | map(select(by_cleanup)) | length).",
      "Deleted by the Kitchen without a verified archive: \($unarchived | length) \($unarchived | map(.machine) | join(" "))",
      "Deleted by Cleanup with work that was not pushed: \($lost | length) \($lost | map(.machine) | join(" "))",
      "Disappearances that could not be attributed, the Kitchen or its database not readable: \($blind | length) \($blind | map(.machine) | join(" "))",
      (if ($gone | length) == 0 then "NOTHING JUDGED: no Machine disappeared in these events"
       elif ($unarchived | length) + ($lost | length) > 0 then "RULE BROKEN"
       elif ($blind | length) > 0 then "NOT JUDGED IN FULL: the rules hold for the \(($gone | length) - ($blind | length)) disappearances that could be attributed"
       else "RULES HOLD" end)
  ' "$file" | tee /dev/stderr | grep -c '^RULES HOLD$' >/dev/null
}

case "${1:-}" in
  watch) watch "${2:?a file for the events}" ;;
  judge) judge "${2:?the file of events}" ;;
  *) sed -n '2,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
