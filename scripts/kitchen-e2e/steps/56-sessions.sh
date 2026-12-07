# With simulated GitHub, on the Box of launch-c: read a Box's agent sessions live (#263), as docs/e2e-sc2.md
# "Kitchen: read a Box's agent sessions live" has it.
# shellcheck shell=bash

SESSION=5f0c1d2e-e2e0-4000-8000-000000000024
SESSION_DIR='~/.claude/projects/-home-e2e-kitchen'
SESSION_FIRST='{"type":"user","timestamp":"2026-12-04T10:00:00Z","message":{"content":"fix issue 7"}}'
SESSION_REPLY='{"type":"assistant","timestamp":"2026-12-04T10:00:05Z","message":{"content":"pushing with ghp_e2e0123456789abcdefghijABCDEFGHIJ from 10.1.2.3"}}'

# plant <bytes> <file under the session directory>: append to a transcript on the Box.
plant() { box "$BOX" "mkdir -p $SESSION_DIR/$(dirname "$2") && echo $(printf '%s' "$1" | base64 -w0) | base64 -d >>$SESSION_DIR/$2"; }
sessions_signin() {
  kitchen_mode simulated
  has "$(boxes)" "$BOX running" "Boxes"
  browser "signin jar e2e-kitchen -d read=$GITHUB_ORG/kitchen; signin other e2e-other -d read=$GITHUB_ORG/elsewhere" >/dev/null
}
# poll <from>: what a browser's partial reload of the transcript gets.
poll() {
  browser "v=\$(page jar /boxes/$BOX/sessions | jq -r .version); curl -sS -b jar -H 'X-Inertia: true' -H \"X-Inertia-Version: \$v\" -H 'X-Inertia-Partial-Component: Boxes/Session' -H 'X-Inertia-Partial-Data: state,chunk,error' '$K/boxes/$BOX/sessions/$SESSION?from=$1'"
}

# why_silent <from>: the Kitchen said the Box did not answer a read. Print what its own sc gets for that read:
# the bytes, the exit codes on the Box, sc's exit code and its stderr.
why_silent() {
  local out rc
  rc_of kitchen_sc "connect -q $BOX -- 'f=$SESSION_DIR/$SESSION.jsonl; stat -c %s \"\$f\"; tail -c +$1 \"\$f\" | head -c 524289 | od -c | tail -n 3; echo \"on the Box: \${PIPESTATUS[*]}\"; tail --version | head -n 1'"
}

sessions_list() {
  sessions_signin
  box "$BOX" "rm -rf $SESSION_DIR"
  plant "$SESSION_FIRST"$'\n' "$SESSION.jsonl"
  plant "$SESSION_FIRST"$'\n' "$SESSION/subagents/agent-e2e.jsonl"
  rc_of browser "page jar /boxes/$BOX/sessions | jq -c '{component, state: .props.state, sessions: [.. | objects | select(.id? == \"$SESSION\" or .id? == \"agent-e2e\") | {id, subagent: (.subagent // false)}]}'"
  same "$out" "{\"component\":\"Boxes/Sessions\",\"state\":\"running\",\"sessions\":[{\"id\":\"$SESSION\",\"subagent\":false},{\"id\":\"agent-e2e\",\"subagent\":true}]}" "the sessions of the Box"
  rc_of browser "code other /boxes/$BOX/sessions; code none /boxes/$BOX/sessions"
  same "$out" $'404\n302' "a person who cannot read the repository, and nobody"
}

sessions_transcript() {
  sessions_signin
  local first=$((${#SESSION_FIRST} + 1)) reply=$((${#SESSION_REPLY} + 1))
  rc_of browser "page jar /boxes/$BOX/sessions/$SESSION | jq -c '{component, from: .props.chunk.from, to: .props.chunk.to, entries: [.props.chunk.entries[] | {kind, text}]}'"
  same "$out" "{\"component\":\"Boxes/Session\",\"from\":0,\"to\":$first,\"entries\":[{\"kind\":\"prompt\",\"text\":\"fix issue 7\"}]}" "the transcript"
  plant "${SESSION_REPLY:0:100}" "$SESSION.jsonl"
  rc_of poll "$first"
  same "$(jq -c '{to: .props.chunk.to, entries: .props.chunk.entries}' <<<"$out")" "{\"to\":$first,\"entries\":[]}" "half a record"
  hasnt "$out" ghp_ "the answer to the poll"
  plant "${SESSION_REPLY:100}"$'\n' "$SESSION.jsonl"
  rc_of poll "$first"
  same "$(jq -c '{to: .props.chunk.to, text: [.props.chunk.entries[].text]}' <<<"$out")" "{\"to\":$((first + reply)),\"text\":[\"pushing with [secret] from [private address]\"]}" "the whole record, redacted"
  hasnt "$out" ghp_e2e "the answer to the poll"
  hasnt "$out" 10.1.2.3 "the answer to the poll"
  rc_of poll "$((first + reply))"
  # Run 20261204-231858 got "The Box did not answer." here once, and its log could not say why.
  [ "$(jq -r '.props.error // empty' <<<"$out")" = "" ] || why_silent "$((first + reply))"
  same "$(jq -c .props.chunk.entries <<<"$out")" "[]" "a poll from the end"
}

sessions_refusals() {
  sessions_signin
  rc_of browser "code other /boxes/$BOX/sessions/$SESSION; code other '/boxes/$BOX/sessions/$SESSION?from=0'; code jar /boxes/$BOX/sessions/no-such-session; code jar '/boxes/$BOX/sessions/a*'"
  same "$out" $'404\n404\n404\n404' "refused sessions"
}

sessions_stopped() {
  sessions_signin
  rc_of client "sc stop boxes:$BOX"
  same "$rc" 0 "sc stop $BOX"
  rc_of browser "page jar /boxes/$BOX/sessions/$SESSION | jq -c '{state: .props.state, chunk: .props.chunk}'"
  same "$out" '{"state":"stopped","chunk":null}' "the transcript's page of a stopped Box"
  rc_of poll 0
  same "$(jq -c '{state: .props.state, chunk: .props.chunk}' <<<"$out")" '{"state":"stopped","chunk":null}' "a poll of a stopped Box"
  sleep 10
  has "$(boxes)" "$BOX stopped" "Boxes, ten seconds later"
  rc_of client "sc start boxes:$BOX"
  same "$rc" 0 "sc start $BOX"
  local n=0
  until [ "$(browser "page jar /boxes/$BOX/sessions/$SESSION | jq -r '.props.chunk.entries[0].text // empty'" 2>/dev/null)" = "fix issue 7" ]; do
    n=$((n + 1))
    [ "$n" -lt 12 ] || fail "the transcript did not come back within a minute of sc start"
    sleep 5
  done
  box "$BOX" "rm -rf $SESSION_DIR"
}

# A repository secret has any shape its admin typed. The pages replace the values the Kitchen holds (#296).
sessions_known_value() {
  local value
  value="e2e-known-value-$(head -c 8 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  as admin admin >/dev/null
  rc_of browser "post jar-admin $secrets_path -d name=E2E_KNOWN --data-urlencode value=$value"
  matches "$out" "^30[23] $K$secrets_path\$" "setting a value"
  sessions_signin
  box "$BOX" "rm -rf $SESSION_DIR"
  plant "{\"type\":\"assistant\",\"timestamp\":\"2026-12-04T10:00:05Z\",\"message\":{\"content\":\"I used $value here\"}}"$'\n' "$SESSION.jsonl"
  rc_of browser "page jar /boxes/$BOX/sessions/$SESSION | jq -c '[.props.chunk.entries[].text]'"
  same "$out" '["I used [secret] here"]' "the transcript while the Kitchen holds the value"
  hasnt "$out" "$value" "the page"
  rc_of browser "post jar-admin $secrets_path/E2E_KNOWN -d _method=DELETE"
  matches "$out" "^30[23] $K$secrets_path\$" "removing the value"
  rc_of browser "page jar /boxes/$BOX/sessions/$SESSION | jq -c '[.props.chunk.entries[].text]'"
  same "$out" "[\"I used $value here\"]" "the transcript once the Kitchen holds the value no more"
  box "$BOX" "rm -rf $SESSION_DIR"
}

step sessions-a "the sessions of a Box, a subagent's among them; 404 for a stranger" sessions_list
step sessions-b "a transcript; half a record shows nothing, the whole one is redacted" sessions_transcript
step sessions-e "refused sessions reach no Box" sessions_refusals
step sessions-f "a reader does not start a stopped Box" sessions_stopped
step sessions-g "a value the Kitchen holds shows as [secret] though no shape rule matches it" sessions_known_value
