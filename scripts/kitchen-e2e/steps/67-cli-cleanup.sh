# sc kitchen cleanup show, set-mode and run against kitchen-mock (#302, slice 8), as docs/e2e-sc2.md Phase 33h has
# it. alice is the mock Kitchen's admin. bob reads acme/widgets and is no admin. Each step compares what sc says
# with what the Cleanup page says to the same person, and the last puts the mode back as it found it.
# shellcheck shell=bash
# shellcheck disable=SC2154 # rc_of in lib.sh sets out

cli_cleanup_page() { browser "page $1 /cleanup | jq -c '$2'"; }

cli_cleanup_show() {
  cli_as alice
  rc_of cli_sc cleanup-show alice "kitchen cleanup show --json"
  has "$out" "rc=0" "sc kitchen cleanup show"
  local shown
  shown="$(cli_stdout "$out" | jq -c '{mode, can_administer, boxes: [.boxes[].machine]}')"
  github_signin alice alice >/dev/null
  rc_of cli_cleanup_page alice '{mode: .props.mode, can_administer: .props.can_administer, boxes: [.props.boxes[].machine]}'
  same "$shown" "$out" "the mode, can_administer and Boxes the Cleanup page shows alice"
  cli_mode_before="$(jq -r .mode <<<"$shown")"
}

cli_cleanup_set_mode() {
  rc_of cli_sc cleanup-report alice "kitchen cleanup set-mode report"
  has "$out" "rc=0" "sc kitchen cleanup set-mode report"
  github_signin alice alice >/dev/null
  rc_of cli_cleanup_page alice '{mode: .props.mode, by: .props.mode_set_by}'
  same "$out" '{"mode":"report","by":"alice"}' "the mode and who set it, on the page"
  rc_of cli_sc cleanup-act alice "kitchen cleanup set-mode act"
  has "$out" "rc=1" "set-mode act without a terminal and without --yes"
  has "$out" "refusing to turn Cleanup on without --yes" "why"
  rc_of cli_cleanup_page alice .props.mode
  same "$out" '"report"' "the mode is unchanged"
}

cli_cleanup_run() {
  rc_of cli_sc cleanup-run alice "kitchen cleanup run --json"
  has "$out" "rc=0" "sc kitchen cleanup run in mode report asks nothing"
  matches "$(cli_stdout "$out" | jq -r .started)" "^(run|busy)$" "the run started, or one was going on"
  github_signin alice alice >/dev/null
  local n=0
  until [ "$(cli_cleanup_page alice '.props.running')" = false ]; do
    n=$((n + 1))
    [ "$n" -lt 90 ] || fail "the run did not end"
    sleep 2
  done
  rc_of cli_cleanup_page alice '.props.runs[0] | {mode, by}'
  same "$out" '{"mode":"report","by":"alice"}' "the newest run on the page"
}

cli_cleanup_refused() {
  cli_as bob
  rc_of cli_sc cleanup-bob bob "kitchen cleanup set-mode off"
  has "$out" "rc=1" "set-mode as bob"
  has "$out" "403: Only a Kitchen admin may change Cleanup's mode or run it." "the Kitchen's refusal"
  rc_of cli_sc cleanup-bob-run bob "kitchen cleanup run"
  has "$out" "rc=1" "run as bob"
  github_signin bob bob >/dev/null
  rc_of browser "post bob /cleanup/mode -X PUT -d mode=off; post bob /cleanup/runs"
  same "$out" $'403 \n403 ' "the page refuses bob the same way"
  github_signin alice alice >/dev/null
  rc_of cli_cleanup_page alice .props.mode
  same "$out" '"report"' "the mode is unchanged"
  cli_as alice
  rc_of cli_sc cleanup-restore alice "kitchen cleanup set-mode ${cli_mode_before:-off} --yes"
  has "$out" "rc=0" "the mode back to ${cli_mode_before:-off}"
}

step cli-cleanup-a "sc kitchen cleanup show says what the Cleanup page says" cli_cleanup_show
step cli-cleanup-b "set-mode as a Kitchen admin; act refused without --yes and a terminal" cli_cleanup_set_mode
step cli-cleanup-c "sc kitchen cleanup run starts a run the page shows" cli_cleanup_run
step cli-cleanup-d "bob, no Kitchen admin, is refused by sc and the page alike" cli_cleanup_refused
