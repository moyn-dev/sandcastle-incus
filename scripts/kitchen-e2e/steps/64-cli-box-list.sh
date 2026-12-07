# `sc box list`, `sc box show` and `sc box log` against kitchen-mock (#302), as docs/e2e-sc2.md 33a has it: each
# command shows what the Box list, the launch log and the pairing page show the same person. The helpers are in
# 63-cli-setup.sh. The steps read $MOCK_BOX, which 60-mock-github.sh launched for alice.
# shellcheck shell=bash
# shellcheck disable=SC2154 # rc_of in lib.sh sets out

cli_list_mine() {
  cli_as alice
  rc_of cli_sc list alice "box list --json"
  has "$out" "rc=0" "sc box list"
  same "$(cli_stdout "$out" | jq -r '.boxes[].machine' | grep -c "^$MOCK_BOX\$")" 1 "alice's Box in the list"
  same "$(cli_stdout "$out" | jq -r ".boxes[] | select(.machine == \"$MOCK_BOX\") | \"\(.mine) \(.reach)\"")" "true true" "alice's row"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /boxes | jq -r '.props.boxes[].machine' | grep -c '^$MOCK_BOX\$'"
  same "$out" 1 "the same Box on the page"
  rc_of cli_sc list-text alice "box list"
  has "$out" "rc=0" "sc box list as text"
  has "$(cli_stdout "$out")" "$MOCK_BOX" "the text list"
}

cli_list_show_and_log() {
  cli_as alice
  rc_of cli_sc show alice "box show $MOCK_BOX --json"
  has "$out" "rc=0" "sc box show"
  local job
  job="$(cli_stdout "$out" | jq -r '.launch_job')"
  github_signin alice alice >/dev/null
  rc_of browser "answer alice /boxes/$MOCK_BOX/log"
  same "$(sed -E 's|.*/jobs/([0-9]+).*|\1|' <<<"$out")" "$job" "the launch job sc names and the launch log page opens"
  rc_of cli_sc log alice "box log $MOCK_BOX"
  has "$out" "rc=0" "sc box log"
  has "$(cli_stdout "$out")" "== 5. pairing" "the launch log by phase"
  has "$(cli_stdout "$out")" "The launch of Box $MOCK_BOX is done." "the end of the log"
  same "$(cli_stdout "$out" | grep -c 'token=' || true)" 0 "token= in the log"
}

cli_list_reader() {
  cli_as bob
  rc_of cli_sc others bob "box list --others --json"
  has "$out" "rc=0" "sc box list --others as bob"
  same "$(cli_stdout "$out" | jq -r ".boxes[] | select(.machine == \"$MOCK_BOX\") | \"\(.mine) \(.reach)\"")" "false false" "alice's Box in bob's list"
  github_signin bob bob >/dev/null
  rc_of browser "page bob '/boxes?view=others' | jq -r '.props.boxes[].machine' | grep -c '^$MOCK_BOX\$'"
  same "$out" 1 "the same Box on bob's page"
  # bob reads the repository: he sees the Box and gets no way into it (#296), here as on the pairing page.
  rc_of cli_sc show-bob bob "box show $MOCK_BOX --json"
  has "$out" "rc=0" "sc box show as bob"
  same "$(cli_stdout "$out" | jq -c '{reach, pairing}')" '{"reach":false,"pairing":null}' "no way in for bob"
  rc_of browser "code bob /boxes/$MOCK_BOX/pairing"
  same "$out" 404 "the pairing page refuses bob"
}

cli_list_deleted() {
  cli_as alice
  rc_of cli_sc deleted alice "box list --deleted --json"
  has "$out" "rc=0" "sc box list --deleted"
  local listed
  listed="$(cli_stdout "$out" | jq -c '[.archives[].id]')"
  github_signin alice alice >/dev/null
  rc_of browser "page alice '/boxes?view=deleted' | jq -c '[.props.archives[].id]'"
  same "$out" "$listed" "the archives sc lists and the page lists"
}

step cli-list-a "sc box list shows what the Box list page shows" cli_list_mine
step cli-list-b "sc box show names the launch job the launch log page opens, and sc box log prints it" cli_list_show_and_log
step cli-list-c "a reader sees another person's Box in sc box list --others and gets no way into it" cli_list_reader
step cli-list-d "sc box list --deleted lists the archives the page lists" cli_list_deleted
