# docs/e2e-sc2.md Phase 47 (#612, kitchen/docs/adr/0009-workstations-replace-the-t3-hub.md): a throwaway
# Workstation signs up, gets nothing until a rule names it, links alice's Box by itself, loses the link when the rule
# says Don't link and when the Box is deleted, and its key gets 401 once it is removed.
#
# The Workstation is a scratch T3 server and `sc workstation run` on a throwaway Machine `ws-e2e-612`, made from the
# Box image (it has T3 and node) with this checkout's sc pushed beside it. Everything runs under a scratch HOME and
# T3CODE_HOME (`--base-dir`) on that Machine, so no real T3 and no real Workstation is touched. A trap deletes the
# Machine, the rule, the Workstation and the Box on every way out.
#
# T3 links only over HTTPS: the Kitchen lists a Box's `url` only when the Launch Project has a Project Domain
# (Phase 27). Without one, the Kitchen's half runs (the sign-up, the list, the rule, the delete, the 401), the T3
# half prints NOT RUN lines, and the step ends SKIP with that reason.
#
# It stands on the steps of the group mock (the Kitchen at the mock, its App) and on 8f (kitchen-box-latest).
# shellcheck shell=bash

WS=ws-e2e-612
# The scratch HOME and T3CODE_HOME on the Workstation's Machine.
WS_DIR=/tmp/ws-e2e-612
WS_BOX=alice-widgets
WS_REPO=acme/widgets

# --- The Kitchen's Settings for Workstations (slice R3). These are the only places that name R3's routes.
# Each prints the browser's `<code> <redirect>` and fails the step on anything but a success or a redirect
# (for a rule, a redirect anywhere but to GitHub).

# ws_rule <jar> <scope> <subject> <W-n|none>: make or change a rule.
ws_rule() {
  # R3's route (kitchen/src/http/handlers/workstation_rules.rs): POST /settings/workstation-rules with scope
  # (repository|owner|everything_else), subject and workstation_id (the number of W-<n>, empty for Don't link).
  # Saving a subject that has a rule changes its target.
  # A repository rule asks GitHub for the repository's id with the session's token, and a Launch takes that token
  # out of the session, so sign in again first; a redirect to GitHub means the rule was not saved.
  local id=${4#W-}; [ "$4" = none ] && id=''
  github_signin "$1" "$1" >/dev/null
  rc_of browser "post $1 /settings/workstation-rules -d scope=$2 -d subject=$3 -d workstation_id=$id"
  matches "$out" '^(200|204|30[23]) ' "the rule $2 $3 -> $4"
  case "$out" in *'/auth/github/'*) fail "the rule $2 $3 -> $4 was sent through GitHub: $out" ;; esac
}

# ws_rule_delete <jar> <scope> <subject>: delete a rule by its id, which the Settings page's props carry
# (`workstations.rules[]`, subjects in lower case). Used by the cleanup, so it never fails.
ws_rule_delete() {
  local id
  id="$(browser "page $1 /settings | jq -r --arg scope '$2' --arg subject '$3' '.props.workstations.rules[]? | select(.scope == \$scope and .subject == \$subject) | .id'" 9>/dev/null)" || true
  [ -n "$id" ] || { echo "   no rule $2 $3 to delete"; return 0; }
  # R3's route: DELETE /settings/workstation-rules/{id} (kitchen/src/http/handlers/workstation_rules.rs).
  browser "post $1 /settings/workstation-rules/$id -X DELETE" || true
}

# ws_remove <jar> <W-n>: remove a Workstation in Settings.
ws_remove() {
  # R3's route: DELETE /settings/workstations/{W-n} (kitchen/src/http/handlers/workstations.rs).
  rc_of browser "post $1 /settings/workstations/$2 -X DELETE"
  matches "$out" '^(200|204|30[23]) ' "removing $2"
}

# --- The Workstation's Machine.

# ws <command>: a command on the Workstation's Machine with the scratch HOME, T3CODE_HOME and PATH.
ws() { box "$WS" ". $WS_DIR/env.sh && $1"; }

# ws_key_get <path>: the Kitchen's Workstation API with this Workstation's key, from its Machine. The key is read
# there and never printed. Prints the body, then the status on a line of its own.
ws_key_get() {
  ws "curl -sS -w '\n%{http_code}' -H \"Authorization: Bearer \$(cat \$HOME/.config/sandcastle/workstation/key)\" '$K$1'"
}

# ws_list: the Workstation's list as the Kitchen answers it now, one line of JSON per Box.
ws_list() {
  ws "curl -sS -H \"Authorization: Bearer \$(cat \$HOME/.config/sandcastle/workstation/key)\" '$K/api/workstation/boxes' | jq -c '.boxes[] | {name, running, url}'"
}
ws_lists() { ws_list | grep -c "\"name\":\"$1\"" >/dev/null; }
ws_lists_not() { ! ws_lists "$1"; }

# ws_links: the scratch T3's linked environments, one URL per line.
ws_links() { ws "t3 environment list --json --base-dir \$T3CODE_HOME | jq -r '.[].urls[]?'"; }
ws_links_to() { ws_links | grep -cxF "$1" >/dev/null; }
ws_links_not() { ! ws_links_to "$1"; }
# ws_state_has <B-n>: whether the service's state.json holds a link for the Box.
ws_state_has() { ws "jq -e --arg box '$1' '.links[\$box]' \$HOME/.config/sandcastle/workstation/state.json >/dev/null"; }
ws_state_lacks() { ! ws_state_has "$1"; }

# ws_box_sessions: on the Box, its T3's live sessions made by a link from the Workstation's Machine (label
# `T3 Code · <hostname>`), as `<sessionId> <scopes, sorted, comma-separated>`.
ws_box_sessions() {
  box "$WS_BOX" "t3 auth session list --json | jq -r '.[] | select(((.client.label // .label // \"\") | endswith(\"$WS\")) and ((.revokedAt // null) == null)) | \"\\(.sessionId) \\(.scopes | sort | join(\",\"))\"'"
}
ws_session_gone() { ! ws_box_sessions | grep -c "^$1 " >/dev/null; }

# ws_wait <seconds> <what> <command…>: run the command every 5 seconds until it succeeds, or fail.
ws_wait() {
  local limit=$1 what=$2 began=$SECONDS
  shift 2
  until "$@" >/dev/null 2>&1; do
    [ $((SECONDS - began)) -lt "$limit" ] || fail "$what: not within ${limit}s"
    sleep 5
  done
  echo "   within $((SECONDS - began))s: $what"
}

# ws_make: the throwaway Machine from the Box image, this checkout's sc, a scratch HOME and a scratch T3 server.
ws_make() {
  client "SANDCASTLE_PROJECT=boxes sc delete $WS --yes >/dev/null 2>&1 || true"
  rc_of client "SANDCASTLE_PROJECT=boxes sc create $WS --image kitchen-box-latest"
  same "$rc" 0 "sc create $WS from the Box image"
  vmsh "incus file push -q --create-dirs --mode 0755 /usr/local/bin/sandcastle $WS/opt/ws-e2e/bin/sc --project $KT_BOXES"
  # T3 and node are found with the Machine's own HOME, before the scratch HOME hides mise's configuration.
  # A plain `sc connect` shell has neither mise nor its shims on PATH; box.sh adds them the same way.
  box "$WS" "set -e
    export PATH=\$HOME/.local/bin:\$HOME/.local/share/mise/shims:\$PATH
    t3=\$(mise which t3 2>/dev/null || command -v t3) || { echo 'no t3 on the Machine' >&2; exit 1; }
    node=\$(mise which node 2>/dev/null || command -v node) || { echo 'no node on the Machine' >&2; exit 1; }
    rm -rf $WS_DIR && mkdir -p $WS_DIR/t3
    { echo 'export HOME=$WS_DIR T3CODE_HOME=$WS_DIR/t3'
      echo \"export PATH=/opt/ws-e2e/bin:\${t3%/*}:\${node%/*}:/usr/local/bin:/usr/bin:/bin\"
      echo 'unset XDG_CONFIG_HOME XDG_DATA_HOME; cd \"\$HOME\"'; } >$WS_DIR/env.sh" >&9
  rc_of ws "sc workstation --help >/dev/null && t3 --version"
  same "$rc" 0 "sc workstation and t3 under the scratch HOME"
  ws_spawn ws-e2e-t3 "t3 serve --base-dir \$T3CODE_HOME --host 127.0.0.1 --port 3799 --no-browser >$WS_DIR/t3.log 2>&1"
  ws_wait 60 "the scratch T3 answers on 127.0.0.1:3799" ws "curl -s -o /dev/null http://127.0.0.1:3799/"
}

# ws_spawn <unit> <command>: run a command of the Workstation's in the background, as a transient unit under the
# Machine's user. A process the connect's shell starts in the background kept `sc connect` open in the e2e run, so
# nothing of it may outlive the connect: systemd starts the command, with the scratch HOME, T3CODE_HOME and PATH.
ws_spawn() {
  ws "sudo -n systemd-run --quiet --collect --unit=$1 --uid=\$(id -u) --gid=\$(id -g) -p WorkingDirectory=$WS_DIR \
    --setenv=HOME=\$HOME --setenv=T3CODE_HOME=\$T3CODE_HOME --setenv=PATH=\$PATH sh -c '$2'" >&9
}

# ws_service_start: `sc workstation run` in the background; its exit code lands in service.rc.
ws_service_start() {
  ws "rm -f $WS_DIR/service.rc" >&9
  ws_spawn ws-e2e-service "sc workstation run >>$WS_DIR/service.log 2>&1; echo \$? >$WS_DIR/service.rc"
}

# ws_launch [curl arguments…]: launch $WS_BOX from the launch page, as alice, and wait for its job.
ws_launch() {
  github_signin alice alice >/dev/null
  rc_of browser "post alice /$WS_REPO $*"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch of $WS_REPO did not redirect to a job page"
  rc_of browser "job_end alice $job 360 | jq -r '.props.job.state, .props.job.failure // empty'"
  same "$(sed -n 1p <<<"$out")" "done" "the launch of $WS_BOX"
}

ws_box_id() { kitchen_db "select id from boxes where machine = '$WS_BOX';" 9>/dev/null; }

# Set by the step as it goes, read by the cleanup.
WS_ID=""
WS_RULE=""

ws_cleanup() {
  local rc=$?
  set +e
  echo "--- cleanup (exit $rc)"
  if [ -n "$WS_ID" ] || [ -n "$WS_RULE" ]; then github_signin alice alice >/dev/null; fi
  [ -z "$WS_RULE" ] || ws_rule_delete alice repository "$WS_REPO"
  [ -z "$WS_ID" ] || browser "post alice /settings/workstations/$WS_ID -X DELETE" # ws_remove's route, without failing
  echo "--- service.log"
  ws "tail -n 40 $WS_DIR/service.log" 2>/dev/null
  client "SANDCASTLE_PROJECT=boxes sc delete $WS --yes >/dev/null 2>&1 || true"
  client "sc delete boxes:$WS_BOX --yes >/dev/null 2>&1 || true"
  return "$rc"
}

ws_run() {
  trap ws_cleanup EXIT
  kitchen_edge >/dev/null
  mock_up >/dev/null
  kitchen_mode mock
  # kitchen_mode keeps a Kitchen that is in mock mode already: this deploy puts this checkout's build on it.
  deploy_mock
  (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"
  client "sc delete boxes:$WS_BOX --yes >/dev/null 2>&1 || true"
  ws_make

  # 47a: the sign-up. The code is typed on the approval page; no link carries it.
  ws "rm -f $WS_DIR/signup.*; setsid sh -c 'sc workstation sign-up --kitchen $K --name $WS >$WS_DIR/signup.out 2>$WS_DIR/signup.err; echo \$? >$WS_DIR/signup.rc' </dev/null >/dev/null 2>&1 &" >&9
  local code="" n=0
  until [ -n "$code" ]; do
    code="$(ws "grep -oE '[A-Z0-9]{4}-[A-Z0-9]{4}' $WS_DIR/signup.err | tail -n 1 || true" 9>/dev/null)"
    n=$((n + 1))
    [ "$n" -lt 30 ] || fail "sc workstation sign-up showed no code: $(ws "cat $WS_DIR/signup.err")"
    sleep 1
  done
  rc_of ws "cat $WS_DIR/signup.err"
  has "$out" "$K/settings/workstations/approve" "what sign-up prints"
  hasnt "$out" "code=" "what sign-up prints"
  hasnt "$out" "approve?" "what sign-up prints"
  github_signin alice alice >/dev/null
  vmsh "incus exec --project $KT_INFRA-default browser -- tee /root/e2e/ws.sh >/dev/null" <<'EOF'
# ipost <jar> <path> [curl arguments…]: a form POST, and the Inertia JSON of the page it renders.
ipost() {
  curl -sS -b "$1" -c "$1" -X POST -H 'Sec-Fetch-Site: same-origin' "${@:3}" "$K$2" | python3 -c '
import re, sys
found = re.search(r"<script data-page=\"app\" type=\"application/json\">(.*?)</script>", sys.stdin.read(), re.S)
print(found.group(1) if found else "{}")'
}
EOF
  rc_of browser ". ws.sh; ipost alice /settings/workstations/approve -d code=$code | jq -c '{component, state: .props.state, hostname: .props.sign_up.hostname}'"
  same "$out" "{\"component\":\"Workstations/Approve\",\"state\":\"confirm\",\"hostname\":\"$WS\"}" "the approval page after typing the code"
  rc_of browser ". ws.sh; ipost alice /settings/workstations/approve -d code=$code -d confirm=1 -d name=$WS -d access=auto | jq -c '{state: .props.state, name: .props.workstation.name, access: .props.workstation.access}'"
  same "$out" "{\"state\":\"approved\",\"name\":\"$WS\",\"access\":\"auto\"}" "the approval"
  ws_wait 30 "sc workstation sign-up ends" ws "test -f $WS_DIR/signup.rc"
  rc_of ws "cat $WS_DIR/signup.rc; cat $WS_DIR/signup.out"
  same "$(sed -n 1p <<<"$out")" 0 "exit of sc workstation sign-up"
  has "$out" "Approved by alice" "what sign-up prints"
  WS_ID="$(grep -oE 'Workstation W-[0-9]+' <<<"$out" | sed -n '1s/Workstation //p')"
  [ -n "$WS_ID" ] || fail "sign-up named no Workstation W-<n>"
  echo "   the Workstation: $WS_ID"
  rc_of ws "stat -c %a \$HOME/.config/sandcastle/workstation/key"
  same "$out" 600 "the key file's mode"
  rc_of ws "grep -c scws_ $WS_DIR/signup.out $WS_DIR/signup.err || true"
  hasnt "$out" ":1" "the key in what sign-up printed"

  # 47b: with no rule, launching a Box links nothing.
  ws_service_start
  ws_launch
  local box_id
  box_id="B-$(ws_box_id)"
  [ "$box_id" != B- ] || fail "the Kitchen has no record of $WS_BOX"
  sleep 15
  rc_of ws_key_get /api/workstation/boxes
  same "$(last_line "$out")" 200 "the list with the key"
  same "$(sed '$d' <<<"$out" | jq -c '{id: .workstation.id, access, boxes}')" "{\"id\":\"$WS_ID\",\"access\":\"auto\",\"boxes\":[]}" "the list of a Workstation no rule names"
  rc_of ws_links
  same "$out" "" "the scratch T3's links with no rule"

  # 47c: a rule names the Workstation, and the Box is listed and linked by itself.
  WS_RULE=1
  ws_rule alice repository "$WS_REPO" "$WS_ID"
  ws_wait 30 "the Kitchen lists $WS_BOX for $WS_ID" ws_lists "$WS_BOX"
  local url
  url="$(ws_list | jq -r "select(.name == \"$WS_BOX\") | .url // empty")"
  local linked=0
  case "$url" in
    https://*)
      linked=1
      ws_wait 120 "the scratch T3 links $url" ws_links_to "$url"
      rc_of ws "t3 environment list --json --base-dir \$T3CODE_HOME | jq -r --arg url '$url' '.[] | select(.urls | index(\$url)) | .access'"
      same "$out" auto "the link's access"
      ws_wait 30 "state.json holds $box_id" ws_state_has "$box_id"
      rc_of ws_box_sessions
      same "$(grep -c . <<<"$out")" 1 "sessions on $WS_BOX from $WS"
      same "${out#* }" "orchestration:operate,orchestration:read" "the session's scopes"
      local session="${out%% *}"
      rc_of kitchen "journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager | grep -c scws_ || true"
      same "$out" 0 "a Workstation key in the Kitchen's journal"
      ;;
    *)
      echo "NOT RUN: the link, its access and the session's scopes on the Box. The Kitchen lists $WS_BOX with url [$url]: T3 links only over HTTPS, which needs a Project Domain (Phase 27)."
      rc_of ws "curl -sS -w '\n%{http_code}' -X POST -H 'Content-Type: application/json' -H \"Authorization: Bearer \$(cat \$HOME/.config/sandcastle/workstation/key)\" -d '{\"renew\":false}' '$K/api/workstation/boxes/$box_id/pairing'"
      same "$(last_line "$out")" 409 "a pairing code for a Box without an HTTPS origin"
      has "$out" not_running "the refusal"
      ;;
  esac

  # 47e: the rule changed to Don't link. The Kitchen revokes the session on the Box; the service unlinks.
  ws_rule alice repository "$WS_REPO" none
  ws_wait 30 "the Kitchen no longer lists $WS_BOX" ws_lists_not "$WS_BOX"
  if [ "$linked" = 1 ]; then
    ws_wait 90 "the session $session on $WS_BOX is revoked" ws_session_gone "$session"
    ws_wait 90 "the scratch T3 no longer links $url" ws_links_not "$url"
    ws_wait 30 "state.json no longer holds $box_id" ws_state_lacks "$box_id"
  else
    echo "NOT RUN: the revocation on the Box and the unlink on the Workstation (no link was made)."
  fi

  # 47g, the delete: linked again, then the Box deleted: the link goes with it.
  ws_rule alice repository "$WS_REPO" "$WS_ID"
  ws_wait 30 "the Kitchen lists $WS_BOX again" ws_lists "$WS_BOX"
  [ "$linked" = 0 ] || ws_wait 120 "the scratch T3 links $url again" ws_links_to "$url"
  github_signin alice alice >/dev/null
  local job
  job="$(job_path "$(browser "post alice /boxes/$WS_BOX -X DELETE")")"
  [ -n "$job" ] || fail "the delete did not redirect to a job page"
  same "$(browser "job_end alice $job 240 | jq -r .props.job.state")" "done" "the delete job"
  ws_wait 30 "the Kitchen no longer lists the deleted $WS_BOX" ws_lists_not "$WS_BOX"
  if [ "$linked" = 1 ]; then
    ws_wait 120 "the scratch T3 no longer links the deleted Box" ws_links_not "$url"
    ws_wait 30 "state.json no longer holds $box_id" ws_state_lacks "$box_id"
  else
    echo "NOT RUN: the unlink of a deleted Box on the Workstation (no link was made)."
  fi

  # 47d, in part: the Box launched again with Link to "Don't link" is not on the list, whatever the rule says.
  ws_launch -d link_to=none
  rc_of kitchen_db "select link_choice from boxes where machine = '$WS_BOX';"
  same "$out" none "the Box's Link to after a launch with link_to none"
  rc_of ws_list
  hasnt "$out" "\"name\":\"$WS_BOX\"" "the list of $WS_ID, under a rule that names it"

  # 47g, the removal: the Workstation removed. Its key gets 401, and its service stops with exit 3.
  github_signin alice alice >/dev/null
  ws_remove alice "$WS_ID"
  WS_ID=""
  rc_of ws_key_get /api/workstation/boxes
  same "$(last_line "$out")" 401 "the removed Workstation's key"
  ws_wait 120 "sc workstation run stops" ws "test -f $WS_DIR/service.rc"
  rc_of ws "cat $WS_DIR/service.rc"
  same "$out" 3 "the exit code of sc workstation run once its key is refused"

  [ "$linked" = 1 ] || skip "the Kitchen's half passed (log); the T3 half needs an HTTPS Box URL, a Project Domain (Phase 27)"
}

step 612-workstation "a Workstation signs up, links a Box by a rule alone with scopes read and operate, loses it to Don't link and to a delete, and its key gets 401 once removed" ws_run
