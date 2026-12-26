# Against kitchen-mock, from the client: `sc box launch`, `sc box stop` and `sc box delete` (#302, slice 2), as
# docs/e2e-sc2.md 33b has it. alice runs them; bob, who reads acme/widgets and does not write to it, is refused
# the stop as the page refuses him. The helpers are in 63-cli-setup.sh.
# shellcheck shell=bash

# Issue 4 of the mock's seed. Its Box is ct-l's (62-connect-target.sh), which no step after 62 uses, and ct-l
# removes it first as this step does, so either runs again on its own.
LIFE_TARGET="$MOCK_REPO#4"
LIFE_BOX=alice-widgets-4

cli_life_launch() {
  cli_as alice
  client "sc delete boxes:$LIFE_BOX --yes >/dev/null 2>&1 || true"
  hasnt "$(boxes)" "$LIFE_BOX " "Boxes before"
  rc_of cli_sc launch alice "box launch \"$LIFE_TARGET\" --json"
  has "$out" "rc=0" "sc box launch $LIFE_TARGET"
  has "$out" "Launching Box $LIFE_BOX." "stderr"
  same "$(cli_stdout "$out" | jq -r '.state + " " + .machine')" "ready $LIFE_BOX" "stdout: the Box, ready"
  rc_of cli_jobs "select kind || ' ' || state from box_jobs where machine = '$LIFE_BOX' order by id desc limit 1"
  same "$out" "launch done" "the newest job of the Box"
  has "$(boxes)" "$LIFE_BOX running" "Boxes after"
}

cli_life_stop() {
  cli_as alice
  rc_of cli_sc stop alice "box stop $LIFE_BOX --json"
  has "$out" "rc=0" "sc box stop $LIFE_BOX"
  has "$out" "Box $LIFE_BOX is stopped." "stderr"
  same "$(cli_stdout "$out" | jq -r '.kind + " " + .state')" "stop done" "stdout: the stop job as it ended"
  rc_of cli_jobs "select kind || ' ' || state from box_jobs where machine = '$LIFE_BOX' order by id desc limit 1"
  same "$out" "stop done" "the newest job of the Box"
  rc_of cli_jobs "select coalesce(work, 'none') from boxes where machine = '$LIFE_BOX'"
  matches "$out" "^(clean|not_pushed)$" "the work the stop noted"
  has "$(boxes)" "$LIFE_BOX stopped" "Boxes"
}

cli_life_bob() {
  cli_as bob
  rc_of cli_sc bobstop bob "box stop $LIFE_BOX"
  has "$out" "rc=1" "sc box stop as bob"
  has "$out" "the Kitchen answered 403" "sc's refusal"
  github_signin bob bob >/dev/null
  rc_of browser "post bob /boxes/$LIFE_BOX/stop"
  same "$out" "403 " "the page refuses bob's stop the same way"
  rc_of cli_jobs "select kind || ' ' || state from box_jobs where machine = '$LIFE_BOX' order by id desc limit 1"
  same "$out" "stop done" "no job started"
}

cli_life_delete() {
  cli_as alice
  # cli_start runs sc with no terminal: without --yes it refuses before it asks the Kitchen anything.
  rc_of cli_sc ask alice "box delete $LIFE_BOX"
  has "$out" "rc=1" "sc box delete without --yes"
  has "$out" "refusing to delete Box $LIFE_BOX without --yes" "the refusal"
  has "$(boxes)" "$LIFE_BOX " "Boxes after the refusal"
  rc_of cli_sc delete alice "box delete $LIFE_BOX --yes --json"
  has "$out" "rc=0" "sc box delete --yes"
  has "$out" "Box $LIFE_BOX is deleted." "stderr"
  same "$(cli_stdout "$out" | jq -r '.kind + " " + .state')" "delete done" "stdout: the delete job as it ended"
  hasnt "$(boxes)" "$LIFE_BOX " "Boxes after the delete"
  rc_of cli_jobs "select count(*) from archives where machine = '$LIFE_BOX' and deleted_at is not null"
  matches "$out" "^[1-9]" "the Box's archive"
  github_signin alice alice >/dev/null
  rc_of browser "page alice '/?view=deleted' | jq -r '[.props.archives[]? | select(.machine == \"$LIFE_BOX\")] | length'"
  matches "$out" "^[1-9]" "the archive in alice's Dashboard, view deleted"
}

step cli-life-a "sc box launch launches a Box for a target and follows the launch" cli_life_launch
step cli-life-b "sc box stop stops the Box with its work check, as the Stop button does" cli_life_stop
step cli-life-c "bob, who reads the repository, is refused the stop by sc and by the page alike" cli_life_bob
step cli-life-d "sc box delete refuses without --yes and no terminal, and with --yes archives and deletes the Box" cli_life_delete
