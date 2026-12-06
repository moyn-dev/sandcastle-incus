# Against kitchen-mock, from the client: `sc box session list` and `sc box session show` (#302, slice 4), as
# docs/e2e-sc2.md 33d has it. They read the Box `sc connect <target>` made in 62-connect-target.sh, and check
# that the Box's sessions page shows the same.
# shellcheck shell=bash
# shellcheck disable=SC2154 # out is set by rc_of in lib.sh

CS_SESSION=5f0c1d2e-e2e0-4000-8000-000000000302
# shellcheck disable=SC2088 # the Box's shell expands it, not this one
CS_DIR='~/.claude/projects/-home-e2e-widgets'
CS_FIRST='{"type":"user","timestamp":"2026-12-04T10:00:00Z","message":{"content":"fix issue 3"}}'
CS_REPLY='{"type":"assistant","timestamp":"2026-12-04T10:00:05Z","message":{"content":"pushing with ghp_e2e0123456789abcdefghijABCDEFGHIJ"}}'
CS_LATER='{"type":"user","timestamp":"2026-12-04T10:01:00Z","message":{"content":"and the tests"}}'

# cs_plant <line>: append one record to the session's transcript on the Box.
cs_plant() { box "$CT_BOX" "mkdir -p $CS_DIR && echo $(printf '%s\n' "$1" | base64 -w0) | base64 -d >>$CS_DIR/$CS_SESSION.jsonl"; }

cs_box() {
  cli_as alice
  has "$(boxes)" "$CT_BOX running" "the Box of 62-connect-target.sh"
  box "$CT_BOX" "rm -f $CS_DIR/$CS_SESSION.jsonl"
  cs_plant "$CS_FIRST"
  github_signin alice alice >/dev/null
}

cli_sess_list() {
  cs_box
  rc_of cli_sc sess-list alice "box session list $CT_BOX --json"
  has "$out" "rc=0" "sc box session list"
  same "$(cli_stdout "$out" | jq -r '.sessions[].id' | grep -c "^$CS_SESSION\$")" 1 "the session in sc's list"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /boxes/$CT_BOX/sessions | jq -r '.props.sessions[].id' | grep -c '^$CS_SESSION\$'"
  same "$out" 1 "the same session on the page"
}

cli_sess_show() {
  cs_box
  cs_plant "$CS_REPLY"
  rc_of cli_sc sess-show alice "box session show $CT_BOX $CS_SESSION --from 0 --json"
  has "$out" "rc=0" "sc box session show"
  local api page
  api="$(cli_stdout "$out" | jq -c '{to: .chunk.to, text: [.chunk.entries[].text]}')"
  github_signin alice alice >/dev/null
  page="$(browser "page alice '/boxes/$CT_BOX/sessions/$CS_SESSION?from=0' | jq -c '{to: .props.chunk.to, text: [.props.chunk.entries[].text]}'")"
  same "$api" "$page" "sc and the page read the same transcript"
  has "$api" "fix issue 3" "the first prompt"
  hasnt "$out" ghp_e2e "what sc printed"
}

cli_sess_follow() {
  cs_box
  rc_of cli_sc sess-signin alice "box session list $CT_BOX"
  has "$out" "rc=0" "signed in"
  cli_start sess-follow "box session show $CT_BOX $CS_SESSION --follow"
  sleep 5
  cs_plant "$CS_LATER"
  sleep 8
  client "pkill -x sc || true"
  rc_of cli_wait sess-follow
  has "$(cli_stdout "$out")" "fix issue 3" "the first read"
  has "$(cli_stdout "$out")" "and the tests" "what the agent wrote while sc followed"
}

# bob reads acme/widgets, so he sees the sessions. Without read access, sc and the page refuse him alike.
cli_sess_refusal() {
  cs_box
  cli_as bob
  rc_of cli_sc sess-bob bob "box session list $CT_BOX --json"
  has "$out" "rc=0" "bob reads the repository: sc lists the sessions"
  browser "mockctl access -d '{\"repository\": \"$MOCK_REPO\", \"login\": \"bob\", \"permission\": \"none\"}' >/dev/null"
  sleep 61 # GitHub's yes holds a minute, in the page's session and per CLI token alike
  rc_of cli_sc sess-bob-none bob "box session show $CT_BOX $CS_SESSION"
  has "$out" "rc=1" "sc box session show without read access"
  has "$out" "404" "sc's refusal"
  github_signin bob bob >/dev/null
  rc_of browser "code bob /boxes/$CT_BOX/sessions/$CS_SESSION"
  browser "mockctl access -d '{\"repository\": \"$MOCK_REPO\", \"login\": \"bob\", \"permission\": \"read\"}' >/dev/null"
  same "$out" 404 "the page refuses bob the same way"
}

step cli-sess-a "sc box session list lists what the sessions page lists" cli_sess_list
step cli-sess-b "sc box session show reads the transcript the page reads, redacted" cli_sess_show
step cli-sess-c "sc box session show --follow prints what the agent writes while it follows" cli_sess_follow
step cli-sess-d "without read access sc and the page refuse bob alike" cli_sess_refusal
