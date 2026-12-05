# Against kitchen-mock, from the client: `sc connect <target>` (#268), as docs/e2e-sc2.md "Kitchen: sc connect
# <target> from a terminal" has it. The client's Sandcastle user is the operator; the person who approves the
# sign-in in the browser is alice.
# shellcheck shell=bash

# Issue 3 of the mock's seed: no other step launches it, so `sc c` is what makes its Box.
CT_TARGET="$MOCK_REPO#3"
CT_BOX=alice-widgets-3
ct_jobs() { kitchen_db "$1" 9>/dev/null; }
ct_token='~/.config/sandcastle/*/kitchen-token.json'

# The client ran `sc login --skip-setup`, so it has no tenant DNS and no Tenant CA. `sc` reaches the Kitchen by
# its URL, so the client gets the two things a login's setup would have given it for that one name.
ct_setup() {
  vmsh "sc --help 2>&1 | grep -q kitchen || sc kitchen --help >/dev/null 2>&1" || fail "this checkout's sc has no Kitchen commands (the connect-target slice)"
  local ip
  ip="$(vmsh "incus list --project $KT_SERVICES kitchen -f csv -c 4 | cut -d' ' -f1")"
  vmsh "incus exec --project $KT_SERVICES kitchen -- cat /usr/local/share/ca-certificates/sandcastle-tenant.crt | incus exec client -- tee /usr/local/share/ca-certificates/sandcastle-tenant-$TENANT.crt >/dev/null
    incus exec client -- sh -c 'update-ca-certificates >/dev/null 2>&1; sed -i \"/ $KITCHEN_HOST\$/d\" /etc/hosts; echo \"$ip $KITCHEN_HOST\" >>/etc/hosts'"
  rc_of client "curl -sS -o /dev/null -w '%{http_code}' $K/healthz"
  same "$out" 200 "the Kitchen from the client, by its URL"
}

# ct_start <name> <sc arguments>: run sc on the client in the background, its output in ct-<name>.{out,err,rc}. An sc a failed step left waiting is ended first, and its shell given time to write its exit code, so that code is removed with the old files.
ct_start() { client "pkill -x sc && sleep 2; rm -f ct-$1.*; setsid sh -c 'sc $2 >ct-$1.out 2>ct-$1.err; echo \$? >ct-$1.rc' </dev/null >/dev/null 2>&1 &"; }
# ct_approve <name>: alice types the code sc shows into the Kitchen's page.
ct_approve() {
  local code="" n=0
  until [ -n "$code" ]; do
    code="$(client "grep -oE '[A-Z0-9]{4}-[A-Z0-9]{4}' ct-$1.err | tail -n 1 || true")"
    n=$((n + 1))
    [ "$n" -lt 30 ] || fail "sc showed no code: $(client "cat ct-$1.err")"
    sleep 1
  done
  github_signin alice alice >/dev/null
  browser "post alice /cli -d code=$code"
}
ct_wait() { # <name> [seconds]
  local n=0
  until client "test -f ct-$1.rc"; do
    n=$((n + 1))
    [ "$n" -lt "${2:-400}" ] || fail "sc did not end: $(client "tail -n 5 ct-$1.err")"
    sleep 1
  done
  client "echo \"rc=\$(cat ct-$1.rc)\"; echo '--- stdout'; cat ct-$1.out; echo '--- stderr'; cat ct-$1.err"
}

ct_auth_app() {
  kitchen_mode mock
  ct_setup
  rc_of client "curl -sS -H \"Authorization: Bearer \$(sed -n 's/^ *auth_token: *//p' ~/.config/sandcastle/config.yml | tr -d '\"' | head -n 1)\" http://$AUTH_HOST/api/tenants | jq -cS '[.. | objects | select(has(\"kitchen\")) | .kitchen] | unique'"
  same "$out" "[{\"member\":true,\"url\":\"$K\"}]" "the Kitchen in the Auth App's /api/tenants"
  rc_of client "sc c -q browser -- echo ok 2>/dev/null"
  same "$out" ok "a Machine's name still connects to the Machine"
  rc_of client "curl -sS -X POST -H 'Accept: application/json' -H 'Content-Type: application/json' -d '{\"name\":\"x\"}' $K/api/cli/sign-ins | jq -r .url"
  same "$out" "$K/cli" "the approval address carries no code"
}

ct_first() {
  kitchen_mode mock
  ct_setup
  # The target has no Box: one that an earlier run left is removed first, as the launch steps do.
  client "sc delete boxes:$CT_BOX --yes >/dev/null 2>&1 || true"
  hasnt "$(boxes)" "$CT_BOX " "Boxes before"
  local before
  before="$(ct_jobs "select coalesce(max(id), 0) from box_jobs where machine = '$CT_BOX'")"
  echo "   the newest job for $CT_BOX before: $before (0: the Kitchen has none)"
  rc_of ct_jobs "select count(*) from box_jobs where machine = '$CT_BOX' and state in ('queued', 'running')"
  same "$out" 0 "unfinished jobs for $CT_BOX before"
  client "rm -f $ct_token"
  # KITCHEN_E2E_CT_LOAD=1: four writers on the VM's disk, each 1 GiB with a sync per block, again and again, for at
  # most 200 seconds. They end with this step.
  if [ -n "${KITCHEN_E2E_CT_LOAD:-}" ]; then
    vmsh "for i in 1 2 3 4; do setsid nohup timeout 200 sh -c 'while :; do dd if=/dev/zero of=/root/e2e-load.'\$i' bs=1M count=1024 oflag=dsync 2>/dev/null; done' </dev/null >/dev/null 2>&1 & done; sleep 5; cat /proc/pressure/io"
  fi
  ct_start first "c -q \"$CT_TARGET\" -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\""
  rc_of ct_approve first
  # The form answers a typed code with the page itself, not a redirect; the stderr below says who signed in.
  matches "$out" "^200 " "typing the code as alice"
  rc_of ct_wait first
  if [ -n "${KITCHEN_E2E_CT_LOAD:-}" ]; then
    local sc_out="$out" sc_rc="$rc"
    rc_of vmsh "cat /proc/pressure/io; pkill -f e2e-load || true; sleep 1; rm -f /root/e2e-load.*; ls /root/e2e-load.* 2>/dev/null | wc -l"
    out="$sc_out" rc="$sc_rc"
  fi
  has "$out" "rc=0" "sc c $CT_TARGET"
  has "$out" "Signed in to the Kitchen as alice." "stderr"
  has "$out" "Launching Box $CT_BOX." "stderr"
  same "$(sed -n '/^--- stdout/{n;p}' <<<"$out")" issues/3 "stdout: the branch of the Box's clone"
  rc_of ct_jobs "select kind || ' ' || state from box_jobs where machine = '$CT_BOX' and id > $before order by id"
  same "$out" "launch done" "the jobs for $CT_BOX that this sc c started"
  rc_of ct_jobs "select group_concat(number || ' ' || name || ' ' || coalesce(outcome, 'none'), ', ') from (select * from job_phases where job_id = (select max(id) from box_jobs where machine = '$CT_BOX') order by number)"
  same "$out" "1 machine done, 2 files done, 3 secrets done, 4 box done, 5 pairing done" "the phases of that job"
  has "$(boxes)" "$CT_BOX running" "Boxes after"
  rc_of client "stat -c %a $ct_token"
  same "$out" 600 "the mode of the Kitchen token"
}

ct_second() {
  kitchen_mode mock
  ct_start second "c -q \"$CT_TARGET\" -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\""
  rc_of ct_wait second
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
  ct_start restart "c -q \"$MOCK_REPO#4\" -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\""
  # A launch of a new Box asks for the person's GitHub access again, signed in or not: alice types the code.
  rc_of ct_approve restart
  matches "$out" "^200 " "typing the code as alice"
  until client "grep -q '^== 2\. ' ct-restart.err" 9>/dev/null; do
    n=$((n + 1))
    [ "$n" -lt 200 ] || fail "the launch did not reach its second phase: $(client "tail -n 5 ct-restart.err")"
    sleep 1
  done
  # A plain restart is over in less than a second and sc's poll can miss it: the server stays down for six.
  rc_of kitchen "systemctl stop kitchen-web; sleep 6; systemctl start kitchen-web; systemctl is-active kitchen-web"
  same "$out" active "kitchen-web after the restart"
  rc_of ct_wait restart
  has "$out" "rc=0" "sc c $MOCK_REPO#4 across the restart"
  same "$(sed -n '/^--- stdout/{n;p}' <<<"$out")" issues/4 "stdout: the branch of the Box's clone"
  same "$(grep -c '^The Kitchen failed a request (.*)\. Asking again for up to 2m0s\.$' <<<"$out")" 1 "lines that say sc asks again"
  same "$(grep '^== [0-9]' <<<"$out" | tr '\n' ' ')" "== 1. machine == 2. files == 3. secrets == 4. box == 5. pairing " "the phases in sc's log, each once"
  rc_of ct_jobs "select kind || ' ' || state from box_jobs where machine = '$CT_RESTART_BOX' order by id desc limit 1"
  same "$out" "launch done" "the job"
  rc_of kitchen "journalctl -u kitchen-web -u kitchen-queue --no-pager --since '$since' | grep -c 'the SQLite database is locked' || true"
  same "$out" 0 "journal lines with a locked database since the step began"
  echo "NOT RUN: last_used_at changes at most once a minute while sc polls, and the same under I/O load (28l). kitchen/tests/cli.rs covers the first."
}

ct_clone_number() {
  kitchen_mode mock
  client "rm -rf ct-clone && git init -q ct-clone && git -C ct-clone remote add origin https://$MOCK_HOST/$MOCK_REPO"
  # sc reads the clone it is run in.
  client "rm -f ct-number.*; cd ct-clone && setsid sh -c 'sc c -q 1 -- \"git -C ~/widgets rev-parse --abbrev-ref HEAD\" >../ct-number.out 2>../ct-number.err; echo \$? >../ct-number.rc' </dev/null >/dev/null 2>&1 &"
  rc_of ct_wait number
  has "$out" "rc=0" "sc c 1 in a clone of $MOCK_REPO"
  same "$(sed -n '/^--- stdout/{n;p}' <<<"$out")" issues/1 "stdout"
}

ct_sign_out() {
  kitchen_mode mock
  local old
  old="$(client "jq -r .token $ct_token")"
  rc_of client "sc kitchen sign-out"
  has "$out" "Signed out of the Kitchen at $K" "sc kitchen sign-out"
  rc_of client "ls $ct_token 2>/dev/null | wc -l; curl -sS -o /dev/null -w '%{http_code}' -H 'Accept: application/json' -H 'Content-Type: application/json' -H 'Authorization: Bearer $old' -X POST -d '{\"target\":\"x/y\"}' $K/api/cli/launches"
  same "$out" $'0\n401' "the token file, and the old token at the Kitchen"
  echo "NOT RUN: a Sandcastle user without Tenant Access is told why (28g). The client has two users and both are members; go test ./internal/cli -run ConnectTarget covers it."
}

step ct-a "the Auth App names the Kitchen; a Machine's name still connects to the Machine" ct_auth_app
step ct-c "sc c <target> with no Box: signs in with a typed code, a launch job runs to done, the command runs on the new Box" ct_first
step ct-e "a second sc c <target> connects at once" ct_second
step ct-l "the Kitchen's web server restarts during a launch: sc asks again, loses no line, and ends 0 (28l)" ct_restart
step ct-i "a bare number in a clone of the repository" ct_clone_number
step ct-h "sc kitchen sign-out revokes the token" ct_sign_out
