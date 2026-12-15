# Against kitchen-mock, from the client: `sc connect <target>` (#268), as docs/e2e-sc2.md "Kitchen: sc connect
# <target> from a terminal" has it. The client's Sandcastle user is the operator; the person who approves the
# sign-in in the browser is alice. The client helpers (cli_setup, cli_start, cli_approve, cli_wait) are in
# 63-cli-setup.sh, which the steps for the other `sc box` and `sc kitchen` commands use too. Every file in steps/
# is read before a step runs, so its place after this file does not matter.
# shellcheck shell=bash

# Issue 3 of the mock's seed: no other step launches it, so `sc c` is what makes its Box.
CT_TARGET="$MOCK_REPO#3"
CT_BOX=alice-widgets-3
ct_auth_app() {
  kitchen_mode mock
  cli_setup
  rc_of client "curl -sS -H \"Authorization: Bearer \$(sed -n 's/^ *auth_token: *//p' ~/.config/sandcastle/config.yml | tr -d '\"' | sed -n 1p)\" http://$AUTH_HOST/api/tenants | jq -cS '[.. | objects | select(has(\"kitchen\")) | .kitchen] | unique'"
  same "$out" "[{\"member\":true,\"url\":\"$K\"}]" "the Kitchen in the Auth App's /api/tenants"
  rc_of client "sc c -q browser -- echo ok 2>/dev/null"
  same "$out" ok "a Machine's name still connects to the Machine"
  rc_of client "curl -sS -X POST -H 'Accept: application/json' -H 'Content-Type: application/json' -d '{\"name\":\"x\"}' $K/api/cli/sign-ins | jq -r .url"
  same "$out" "$K/cli" "the approval address carries no code"
}

ct_first() {
  kitchen_mode mock
  cli_setup
  # The target has no Box: one that an earlier run left is removed first, as the launch steps do.
  client "sc delete boxes:$CT_BOX --yes >/dev/null 2>&1 || true"
  hasnt "$(boxes)" "$CT_BOX " "Boxes before"
  local before
  before="$(cli_jobs "select coalesce(max(id), 0) from box_jobs where machine = '$CT_BOX'")"
  echo "   the newest job for $CT_BOX before: $before (0: the Kitchen has none)"
  rc_of cli_jobs "select count(*) from box_jobs where machine = '$CT_BOX' and state in ('queued', 'running')"
  same "$out" 0 "unfinished jobs for $CT_BOX before"
  client "rm -f $cli_token"
  # KITCHEN_E2E_CT_LOAD=1: four writers on the VM's disk, each 1 GiB with a sync per block, again and again, for at
  # most 200 seconds. They end with this step.
  if [ -n "${KITCHEN_E2E_CT_LOAD:-}" ]; then
    vmsh "for i in 1 2 3 4; do setsid nohup timeout 200 sh -c 'while :; do dd if=/dev/zero of=/root/e2e-load.'\$i' bs=1M count=1024 oflag=dsync 2>/dev/null; done' </dev/null >/dev/null 2>&1 & done; sleep 5; cat /proc/pressure/io"
  fi
  cli_start first "c -q \"$CT_TARGET\" -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\""
  rc_of cli_approve first
  # The form answers a typed code with the page itself, not a redirect; the stderr below says who signed in.
  matches "$out" "^200 " "typing the code as alice"
  rc_of cli_wait first
  if [ -n "${KITCHEN_E2E_CT_LOAD:-}" ]; then
    local sc_out="$out" sc_rc="$rc"
    rc_of vmsh "cat /proc/pressure/io; pkill -f e2e-load || true; sleep 1; rm -f /root/e2e-load.*; ls /root/e2e-load.* 2>/dev/null | wc -l"
    out="$sc_out" rc="$sc_rc"
  fi
  has "$out" "rc=0" "sc c $CT_TARGET"
  has "$out" "Signed in to the Kitchen as alice." "stderr"
  has "$out" "Launching Box $CT_BOX." "stderr"
  same "$(sed -n '/^--- stdout/{n;p}' <<<"$out")" issues/3 "stdout: the branch of the Box's clone"
  rc_of cli_jobs "select kind || ' ' || state from box_jobs where machine = '$CT_BOX' and id > $before order by id"
  same "$out" "launch done" "the jobs for $CT_BOX that this sc c started"
  rc_of cli_jobs "select group_concat(number || ' ' || name || ' ' || coalesce(outcome, 'none'), ', ') from (select * from job_phases where job_id = (select max(id) from box_jobs where machine = '$CT_BOX') order by number)"
  same "$out" "1 machine done, 2 files done, 3 secrets done, 4 box done, 5 pairing done" "the phases of that job"
  has "$(boxes)" "$CT_BOX running" "Boxes after"
  rc_of client "stat -c %a $cli_token"
  same "$out" 600 "the mode of the Kitchen token"
}

ct_second() {
  kitchen_mode mock
  cli_start second "c -q \"$CT_TARGET\" -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\""
  rc_of cli_wait second
  has "$out" "rc=0" "the second sc c $CT_TARGET"
  same "$(sed -n '/^--- stdout/{n;p}' <<<"$out")" issues/3 "stdout"
  hasnt "$out" "Sign in" "stderr of the second run"
  hasnt "$out" "Launching Box" "stderr of the second run"
}

# 28l: the Kitchen's web server restarts while sc follows a launch. sc asks again and loses no line.
CT_RESTART_BOX=alice-widgets-4
ct_restart() {
  kitchen_mode mock
  rc_of kitchen_journal_mode
  same "$out" "wal 1" "the journal mode of the Kitchen's database, and a -wal file beside it"
  client "sc delete boxes:$CT_RESTART_BOX --yes >/dev/null 2>&1 || true"
  hasnt "$(boxes)" "$CT_RESTART_BOX " "Boxes before"
  local since n=0
  since="$(kitchen "date '+%F %T'" 9>/dev/null)"
  cli_start restart "c -q \"$MOCK_REPO#4\" -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\""
  # A new Box asks for the person's GitHub access only when the grant from the last approval is over an hour old.
  local asked n_asked=0
  until asked="$(client "grep -m1 -oE '^== 1\. |[A-Z0-9]{4}-[A-Z0-9]{4}' cli-restart.err || true" 9>/dev/null)"; [ -n "$asked" ]; do
    n_asked=$((n_asked + 1))
    [ "$n_asked" -lt 60 ] || fail "the launch neither asked for a code nor began: $(client "tail -n 5 cli-restart.err")"
    sleep 1
  done
  if [ "$asked" != "== 1. " ]; then
    rc_of cli_approve restart
    matches "$out" "^200 " "typing the code as alice"
  fi
  until client "grep -q '^== 2\. ' cli-restart.err" 9>/dev/null; do
    n=$((n + 1))
    [ "$n" -lt 200 ] || fail "the launch did not reach its second phase: $(client "tail -n 5 cli-restart.err")"
    sleep 1
  done
  # A plain restart is over in less than a second and sc's poll can miss it: the server stays down for six.
  rc_of kitchen "systemctl stop kitchen-web; sleep 6; systemctl start kitchen-web; systemctl is-active kitchen-web"
  same "$out" active "kitchen-web after the restart"
  rc_of cli_wait restart
  has "$out" "rc=0" "sc c $MOCK_REPO#4 across the restart"
  same "$(sed -n '/^--- stdout/{n;p}' <<<"$out")" issues/4 "stdout: the branch of the Box's clone"
  same "$(grep -c '^The Kitchen failed a request (.*)\. Asking again for up to 2m0s\.$' <<<"$out")" 1 "lines that say sc asks again"
  same "$(grep '^== [0-9]' <<<"$out" | tr '\n' ' ')" "== 1. machine == 2. files == 3. secrets == 4. box == 5. pairing " "the phases in sc's log, each once"
  rc_of cli_jobs "select kind || ' ' || state from box_jobs where machine = '$CT_RESTART_BOX' order by id desc limit 1"
  same "$out" "launch done" "the job"
  rc_of kitchen "journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager --since '$since' | grep -c 'the SQLite database is locked' || true"
  same "$out" 0 "journal lines with a locked database since the step began"
  echo "NOT RUN: last_used_at changes at most once a minute while sc polls, and the same under I/O load (28l). kitchen/tests/cli.rs covers the first."
}

ct_clone_number() {
  kitchen_mode mock
  client "rm -rf ct-clone && git init -q ct-clone && git -C ct-clone remote add origin https://$MOCK_HOST/$MOCK_REPO"
  # sc reads the clone it is run in.
  client "rm -f cli-number.*; cd ct-clone && setsid sh -c 'sc c -q 1 -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\" >../cli-number.out 2>../cli-number.err; echo \$? >../cli-number.rc' </dev/null >/dev/null 2>&1 &"
  rc_of cli_wait number
  has "$out" "rc=0" "sc c 1 in a clone of $MOCK_REPO"
  same "$(sed -n '/^--- stdout/{n;p}' <<<"$out")" issues/1 "stdout"
}

ct_sign_out() {
  kitchen_mode mock
  local old
  old="$(client "jq -r .token $cli_token")"
  rc_of client "sc kitchen sign-out"
  has "$out" "Signed out of the Kitchen at $K" "sc kitchen sign-out"
  rc_of client "ls $cli_token 2>/dev/null | wc -l; curl -sS -o /dev/null -w '%{http_code}' -H 'Accept: application/json' -H 'Content-Type: application/json' -H 'Authorization: Bearer $old' -X POST -d '{\"target\":\"x/y\"}' $K/api/cli/launches"
  same "$out" $'0\n401' "the token file, and the old token at the Kitchen"
  echo "NOT RUN: a Sandcastle user without Tenant Access is told why (28g). The client has two users and both are members; go test ./internal/cli -run ConnectTarget covers it."
}

step ct-a "the Auth App names the Kitchen; a Machine's name still connects to the Machine" ct_auth_app
step ct-c "sc c <target> with no Box: signs in with a typed code, a launch job runs to done, the command runs on the new Box" ct_first
step ct-e "a second sc c <target> connects at once" ct_second
step ct-l "the Kitchen's web server restarts during a launch: sc asks again, loses no line, and ends 0 (28l)" ct_restart
step ct-i "a bare number in a clone of the repository" ct_clone_number
step ct-h "sc kitchen sign-out revokes the token" ct_sign_out
