# With simulated GitHub, after the launch steps: pull request and repository targets (#259), repository secrets
# (#264) and the terminal in the browser (#262), as docs/e2e-sc2.md has them.
# shellcheck shell=bash

targets_pages() {
  same "$(signin_kitchen)" 302 "the simulated sign-in"
  rc_of browser "page jar /$GITHUB_ORG/kitchen/pull/8 | jq -c '{component, label: .props.target.label, branch: .props.branch}'"
  same "$out" "{\"component\":\"Launch/Show\",\"label\":\"$GITHUB_ORG/kitchen PR #8\",\"branch\":\"simulated/8\"}" "the pull request's page"
  rc_of browser "code jar /$GITHUB_ORG/kitchen/pull/9; page jar /$GITHUB_ORG/kitchen/pull/9 | jq -r .props.refusal"
  same "$(sed -n 1p <<<"$out")" 422 "a pull request from a fork"
  has "$out" fork "the refusal"
  rc_of browser "post jar /$GITHUB_ORG/kitchen/pull/9"
  matches "$out" "^30[23] $K/$GITHUB_ORG/kitchen/pull/9\$" "the launch of a fork's pull request"
  rc_of boxes
  hasnt "$out" "e2e-kitchen-kitchen-pr9" "Boxes"
}

targets_redirects() {
  signin_kitchen >/dev/null
  local org="$GITHUB_ORG"
  rc_of browser "answer jar /$org/kitchen/issues/8; answer jar /$org/kitchen/7; code jar /$org/kitchen/pull/99"
  same "$out" "302 $K/$org/kitchen/pull/8"$'\n'"308 $K/$org/kitchen/issues/7"$'\n'"404" "an issue link to a pull request, a bare number, a pull request that is none"
  rc_of browser "answer jar '/go?url=https%3A%2F%2Fgithub.com%2F$org%2Fkitchen%2Fpull%2F8%2Ffiles'; answer jar '/go?url=$org%2Fkitchen%237'; answer jar '/go?url=%5Bx%5D(https%3A%2F%2Fgithub.com%2F$org%2Fkitchen)'; code jar '/go?url=hello%20world'"
  same "$out" "303 $K/$org/kitchen/pull/8"$'\n'"303 $K/$org/kitchen/issues/7"$'\n'"303 $K/$org/kitchen"$'\n'"400" "pasted links"
  rc_of browser "page jar '/go?url=hello%20world' | jq -c '{component, error: (.props.error != null)}'"
  same "$out" '{"component":"Go/Show","error":true}' "the page of a link that is none"
  rc_of browser "code jar /not-the-org/kitchen; code jar /not-the-org/kitchen/pull/8; code jar /not-the-org/kitchen/7; code jar '/go?url=not-the-org%2Fkitchen'"
  same "$out" $'404\n404\n404\n404' "another organization"
}

# launch_to_phase4 <path> <machine>: with simulated GitHub a launch ends failed in phase 4, with a running Box.
launch_to_phase4() {
  client "sc delete boxes:$2 --yes >/dev/null 2>&1 || true"
  signin_kitchen >/dev/null
  rc_of browser "post jar $1"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end jar $job | jq -c '{state: .props.job.state, phases: [.props.phases[] | \"\\(.number) \\(.name) \\(.outcome)\"]}'"
  same "$out" '{"state":"failed","phases":["1 machine done","2 files done","3 secrets done","4 box failed"]}' "the job, by phase"
  rc_of boxes
  has "$out" "$2 running" "Boxes"
}

targets_launch() {
  launch_to_phase4 "/$GITHUB_ORG/kitchen/pull/8" e2e-kitchen-kitchen-pr8
  launch_to_phase4 "/$GITHUB_ORG/kitchen" e2e-kitchen-kitchen
  local machine
  for machine in e2e-kitchen-kitchen-pr8 e2e-kitchen-kitchen; do
    rc_of client "sc delete boxes:$machine --yes"
    same "$rc" 0 "sc delete $machine"
  done
}

# --- repository secrets

SECRET_ASKS=$'[secrets.API_KEY]\ndescription = "the key of the test API"\nrequired = true\n[secrets.MIRROR_TOKEN]\ndescription = "a token for the mirror"\nrequired = false\n'
# as <person> <permission or ""> [kitchen-setup.toml]: sign in e2e-<person> with that permission on acme/kitchen.
as() {
  local asks="${3:-$SECRET_ASKS}"
  kitchen_mode simulated
  browser "signin jar-$1 e2e-$1 ${2:+-d $2=$GITHUB_ORG/kitchen} -d issues=$GITHUB_ORG/kitchen#7 --data-urlencode kitchen_setup=$(printf '%q' "$asks")"
}
secrets_path="/$GITHUB_ORG/kitchen/secrets"

secrets_page() {
  same "$(as admin admin)" 302 "the simulated sign-in of an admin"
  as reader read >/dev/null
  as stranger "" >/dev/null
  rc_of browser "page jar-admin $secrets_path | jq -c '{component, file: .props.file.state, asked: [.props.asked[] | {name, required, value}]}'"
  same "$out" '{"component":"RepositorySecrets/Index","file":"read","asked":[{"name":"API_KEY","required":true,"value":null},{"name":"MIRROR_TOKEN","required":false,"value":null}]}' "the secrets page"
  rc_of browser "code jar-reader $secrets_path; code jar-stranger $secrets_path; code jar-admin /not-the-org/kitchen/secrets; post jar-reader $secrets_path -d name=API_KEY -d value=x"
  same "$out" $'403\n404\n404\n403 ' "who may see and set secrets"
}

secrets_required() {
  client "sc delete boxes:e2e-reader-kitchen-7 --yes >/dev/null 2>&1 || true"
  as admin admin >/dev/null
  browser "post jar-admin $secrets_path/API_KEY -d _method=DELETE" >/dev/null
  as reader read >/dev/null
  rc_of browser "post jar-reader /$GITHUB_ORG/kitchen/issues/7"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end jar-reader $job | jq -r '.props.job.state, .props.job.failure'"
  same "$(sed -n 1p <<<"$out")" failed "the job without the required secret"
  has "$out" API_KEY "the failure"
  has "$out" "$K$secrets_path" "the failure"
  rc_of boxes
  hasnt "$out" e2e-reader-kitchen-7 "Boxes"
}

# A Launch takes read access only; the repository's secret values take write access (#296).
secrets_reader() {
  local value
  value="sk-e2e-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  as admin admin >/dev/null
  rc_of browser "post jar-admin $secrets_path -d name=API_KEY --data-urlencode value=$value"
  matches "$out" "^30[23] $K$secrets_path\$" "setting a value"
  as reader read >/dev/null
  rc_of browser "post jar-reader /$GITHUB_ORG/kitchen/issues/7"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end jar-reader $job >job-reader.json; jq -r '(.props.phases[] | select(.name == \"secrets\") | .outcome), .props.notes[], .props.phases[].lines[]' job-reader.json; echo; grep -c $value job-reader.json || true"
  same "$(sed -n 1p <<<"$out")" "done" "phase 3"
  has "$out" "secret API_KEY: not handed to the Box. That takes write access to $GITHUB_ORG/kitchen, which the launcher does not have." "the job's log"
  hasnt "$out" "secret API_KEY: set" "the job's log"
  same "$(last_line "$out")" 0 "the value on the job page"
  rc_of box e2e-reader-kitchen-7 'grep -c "^API_KEY=" ~/.kitchen-setup/env; test -s ~/.kitchen-setup/env && echo env'
  same "$out" $'0\nenv' "the Box's env: its other settings, no API_KEY"
}

secrets_set() {
  local value
  value="sk-e2e-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  as admin admin >/dev/null
  rc_of browser "post jar-admin $secrets_path -d name=API_KEY --data-urlencode value=$value"
  matches "$out" "^30[23] $K$secrets_path\$" "setting a value"
  rc_of browser "page jar-admin $secrets_path | tee secrets.json | jq -r '.props.asked[] | select(.name == \"API_KEY\") | .value.set_by'; grep -c $value secrets.json || true"
  same "$out" $'e2e-admin\n0' "who set it, and the value on the page"
  as reader write >/dev/null
  rc_of browser "post jar-reader /$GITHUB_ORG/kitchen/issues/7"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end jar-reader $job >job-secrets.json; jq -r '(.props.phases[] | select(.name == \"secrets\") | .outcome), .props.notes[], .props.phases[].lines[]' job-secrets.json; echo; grep -c $value job-secrets.json || true"
  same "$(sed -n 1p <<<"$out")" "done" "phase 3"
  has "$out" "secret API_KEY: set" "the job's log"
  has "$out" "secret MIRROR_TOKEN: optional, and it has no value, so the Box goes without it" "the job's log"
  same "$(last_line "$out")" 0 "the value on the job page"
  rc_of box e2e-reader-kitchen-7 'grep -c "^API_KEY=" ~/.kitchen-setup/env; grep -c "^MIRROR_TOKEN=" ~/.kitchen-setup/env; grep -c "^API_KEY='"$value"'$" ~/.kitchen-setup/env'
  same "$out" $'1\n0\n1' "the Box's env: API_KEY with its value, no MIRROR_TOKEN"
  rc_of kitchen "journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager | grep -c $value || true"
  same "$out" 0 "the value in the Kitchen's journal"
}

secrets_reserved() {
  client "sc delete boxes:e2e-admin-kitchen-7 --yes >/dev/null 2>&1 || true"
  local asks words job
  while IFS='|' read -r asks words; do
    asks="$(printf '%b' "$asks")"
    as admin admin "$asks" >/dev/null
    rc_of browser "page jar-admin $secrets_path | jq -r '.props.file.state, .props.file.reason'"
    same "$(sed -n 1p <<<"$out")" invalid "the page's state"
    has "$out" "$words" "the page"
    rc_of browser "post jar-admin /$GITHUB_ORG/kitchen/issues/7"
    job="$(job_path "$out")"
    [ -n "$job" ] || fail "the launch did not redirect to a job page"
    rc_of browser "job_end jar-admin $job | jq -r '.props.job.state, .props.job.failure'"
    same "$(sed -n 1p <<<"$out")" failed "the job"
    has "$out" "$words" "the failure"
  done <<'EOF'
[secrets.GH_TOKEN]\ndescription = "x"\nrequired = false\n|GH_TOKEN is the Kitchen's own
[setup]\nrun = "x"\n|[setup] run is gone
[secrets]\nAPI_KEY = {\n  description = "x",\n  required = false,\n}\n|TOML 1.0 is required: line 2 has a line break inside an inline table
EOF
  rc_of boxes
  hasnt "$out" e2e-admin-kitchen-7 "Boxes"
}

# as_numbered <name> <id>: sign in e2e-admin as an admin of the repository that has this name and this GitHub id
# now. Without `ids` a simulated repository has the id its name gives, which is what the steps above use.
as_numbered() {
  kitchen_mode simulated
  browser "signin jar-admin e2e-admin -d admin=$GITHUB_ORG/$1 -d ids=$GITHUB_ORG/$1=$2 -d issues=$GITHUB_ORG/$1#7 --data-urlencode kitchen_setup=$(printf '%q' "$SECRET_ASKS")"
}

# A value from before the id has no repository and is on no page until an operator places it (#338, #325). An
# operator lists, places and removes such rows on the Kitchen's Machine. The e2e cannot write a row from before
# the id, so it reads the commands on an install that has none; the Kitchen's suite has the rest.
secrets_leftovers() {
  rc_of kitchen_command secrets:leftovers
  same "$rc" 0 "kitchen secrets:leftovers"
  has "$out" "No repository secret is left over from before the Kitchen stored GitHub's repository id." "kitchen secrets:leftovers"
  hasnt "$out" API_KEY "the leftovers"
  rc_of kitchen_command "secrets:place-leftovers $GITHUB_ORG/kitchen --id 1"
  differs "$rc" 0 "the exit of kitchen secrets:place-leftovers without --yes"
  has "$out" "without --yes" "kitchen secrets:place-leftovers without --yes"
  rc_of kitchen_command "secrets:place-leftovers $GITHUB_ORG/kitchen --id 1 --yes"
  same "$rc" 0 "kitchen secrets:place-leftovers with nothing to place"
  has "$out" "No secret is left over under $GITHUB_ORG/kitchen." "kitchen secrets:place-leftovers"
  rc_of kitchen_command "secrets:remove-leftovers $GITHUB_ORG/kitchen"
  differs "$rc" 0 "the exit of kitchen secrets:remove-leftovers without --yes"
  has "$out" "without --yes" "kitchen secrets:remove-leftovers without --yes"
  rc_of kitchen_command "secrets:remove-leftovers $GITHUB_ORG/kitchen --yes"
  has "$out" "Removed 0 leftover secrets under $GITHUB_ORG/kitchen." "kitchen secrets:remove-leftovers"
  as admin admin >/dev/null
  rc_of browser "page jar-admin /$GITHUB_ORG/kitchen/secrets | jq -r '.props.asked[] | select(.name == \"API_KEY\") | .value.set_by'"
  same "$out" e2e-admin "API_KEY, which has an id and is no leftover"
}

# A secret belongs to GitHub's repository id, not to the repository's name (#325). Runs while API_KEY has the
# value secrets-4 set for the repository the name `kitchen` gives.
secrets_rename() {
  # Used inside a single-quoted jq program on the browser, so its quotes are plain.
  local value api_key='.props.asked[] | select(.name == "API_KEY") | .value.set_by'
  value="sk-e2e-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  as_numbered kitchen 4101 >/dev/null
  # A run of this step that stopped half way leaves the value it set for the repository id.
  browser "post jar-admin $secrets_path/API_KEY -d _method=DELETE" >/dev/null || true
  rc_of browser "page jar-admin $secrets_path | jq -c '[.props.asked[] | select(.name == \"API_KEY\") | .value], .props.others'"
  same "$out" $'[null]\n[]' "the secrets of a new repository under the name kitchen"
  rc_of browser "post jar-admin /$GITHUB_ORG/kitchen/issues/7"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end jar-admin $job | jq -r '.props.job.state, .props.job.failure'"
  same "$(sed -n 1p <<<"$out")" failed "the new repository's launch"
  has "$out" API_KEY "the failure"
  rc_of boxes
  hasnt "$out" e2e-admin-kitchen-7 "Boxes"

  # A started Launch gives the session's GitHub token to the Box (launch.rs, forget_token): sign in again as the
  # same person on the same repository id, or the save sends the browser to sign in.
  as_numbered kitchen 4101 >/dev/null
  rc_of browser "post jar-admin $secrets_path -d name=API_KEY --data-urlencode value=$value"
  matches "$out" "^30[23] $K$secrets_path\$" "setting a value for the new repository"
  as_numbered galley 4101 >/dev/null
  rc_of browser "page jar-admin /$GITHUB_ORG/galley/secrets | tee secrets-renamed.json | jq -r '.props.repository.label, ($api_key)'; grep -c $value secrets-renamed.json || true"
  same "$out" "$GITHUB_ORG/galley"$'\ne2e-admin\n0' "the renamed repository's page: its name, who set API_KEY, and no value"
  rc_of kitchen_db "select repo from repository_secrets where repository_id = 4101"
  same "$out" galley "the name on the row follows the rename"
  rc_of browser "post jar-admin /$GITHUB_ORG/galley/secrets/API_KEY -d _method=DELETE"
  matches "$out" "^30[23] $K/$GITHUB_ORG/galley/secrets\$" "removing the renamed repository's value"

  as admin admin >/dev/null
  rc_of browser "page jar-admin $secrets_path | jq -r '$api_key'"
  same "$out" e2e-admin "the first repository's API_KEY, untouched"
}

secrets_remove() {
  as admin admin >/dev/null
  rc_of browser "post jar-admin $secrets_path/API_KEY -d _method=DELETE"
  matches "$out" "^30[23] $K$secrets_path\$" "removing a value"
  rc_of browser "page jar-admin $secrets_path | jq -c '.props.asked[] | select(.name == \"API_KEY\") | .value'"
  same "$out" null "API_KEY after the removal"
  rc_of client "sc delete boxes:e2e-reader-kitchen-7 --yes"
  same "$rc" 0 "sc delete e2e-reader-kitchen-7"
}

# --- the terminal. BOX is the Box of launch-c.

# --- sibling repositories (docs/e2e-sc2.md, Phase 34)

SIBLING_ASKS=$'[github]\nrepositories = ["studio", "docs", "ghost"]\n'
SIBLING_BOX=e2e-sibling-kitchen-7
# A Box of a person of its own, so the Boxes the other steps share stay for everyone who reads the repository.
siblings_launch() {
  kitchen_mode simulated
  client "sc delete boxes:$SIBLING_BOX --yes >/dev/null 2>&1 || true"
  browser "signin jar-sibling e2e-sibling -d write=$GITHUB_ORG/kitchen,$GITHUB_ORG/studio -d read=$GITHUB_ORG/docs -d issues=$GITHUB_ORG/kitchen#7 --data-urlencode kitchen_setup=$(printf '%q' "$SIBLING_ASKS")" >/dev/null
  rc_of browser "post jar-sibling /$GITHUB_ORG/kitchen/issues/7"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end jar-sibling $job | jq -r '.props.phases[].lines[] | select(startswith(\"github: \"))'"
  has "$out" "github: it also reaches studio" "the launch log: the sibling the launcher can write to"
  has "$out" "github: it does not reach docs, ghost." "the launch log: a sibling the launcher only reads, and one that does not exist"
  # Someone who administers the Box's own repository may read none of the siblings.
  browser "signin jar-admin e2e-admin -d admin=$GITHUB_ORG/kitchen -d issues=$GITHUB_ORG/kitchen#7" >/dev/null
  rc_of browser "code jar-admin $job; code jar-admin /boxes/$SIBLING_BOX/terminal; code jar-admin /boxes/$SIBLING_BOX/sessions; code jar-admin /boxes/$SIBLING_BOX/log; page jar-admin '/?view=others' | jq -c '[.props.boxes[] | select(.machine == \"$SIBLING_BOX\")] | length'"
  same "$out" $'404\n404\n404\n404\n0' "the job, the terminal, the sessions, the log and the Box list for an admin of the repository"
  rc_of browser "code jar-sibling $job; page jar-sibling '/?view=mine' | jq -c '[.props.boxes[] | select(.machine == \"$SIBLING_BOX\")] | length'"
  same "$out" $'200\n1' "the job and the Box list for the launcher"
  # A Launch without [github] takes the siblings from the next token and leaves the Box its launcher's alone.
  browser "signin jar-sibling e2e-sibling -d write=$GITHUB_ORG/kitchen,$GITHUB_ORG/studio -d issues=$GITHUB_ORG/kitchen#7 --data-urlencode kitchen_setup=$(printf '%q' $'[features]\n')" >/dev/null
  rc_of browser "post jar-sibling /$GITHUB_ORG/kitchen/issues/7"
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the second launch did not redirect to a job page"
  rc_of browser "job_end jar-sibling $job | jq -r '.props.phases[].lines[] | select(startswith(\"github: \"))' | grep -c -e 'it also reaches' -e 'it does not reach' || true"
  same "$out" 0 "the launch log without [github]"
  browser "signin jar-admin e2e-admin -d admin=$GITHUB_ORG/kitchen -d issues=$GITHUB_ORG/kitchen#7" >/dev/null
  rc_of browser "code jar-admin $job; code jar-admin /boxes/$SIBLING_BOX/terminal"
  same "$out" $'404\n404' "the Box that asked once, for an admin of the repository"
  client "sc delete boxes:$SIBLING_BOX --yes >/dev/null 2>&1 || true"
}

probe() { browser "kitchenterminal -url $K -box $BOX $*"; }
socket() { browser "curl -sS -o /dev/null -w '%{http_code}\n' --http1.1 -H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' $* $K/boxes/$BOX/terminal/socket"; }
terminal_signin() {
  kitchen_mode simulated
  vmsh "incus file push -q /usr/local/bin/kitchenterminal browser/usr/local/bin/kitchenterminal --project $KT_INFRA-default --mode 0755"
  has "$(boxes)" "$BOX running" "Boxes"
  # A launch moved the GitHub token to the Box, so the person signs in again.
  browser "signin jar e2e-kitchen -d read=$GITHUB_ORG/kitchen; signin other e2e-other -d read=$GITHUB_ORG/elsewhere" >/dev/null
}
opened_lines() { kitchen "journalctl -u kitchen-web --no-pager | grep -c 'terminal $BOX: opened' || true"; }

terminal_page() {
  terminal_signin
  rc_of browser "page jar /boxes/$BOX/terminal | jq -c '{component, state: .props.state, socket: .props.socket}'"
  same "$out" "{\"component\":\"Boxes/Terminal\",\"state\":\"running\",\"socket\":\"/boxes/$BOX/terminal/socket\"}" "the terminal page"
  rc_of browser "code other /boxes/$BOX/terminal; answer none /boxes/$BOX/terminal"
  same "$out" "404"$'\n'"302 $K/" "a person who cannot read the repository, and nobody"
  # The launcher always reaches their own Box, also without read access to the repository.
  rc_of browser "signin own.jar e2e-kitchen -d read=$GITHUB_ORG/other >/dev/null; page own.jar /boxes/$BOX/terminal | jq -r .component; page own.jar /boxes/$BOX/sessions | jq -r .component; code other /boxes/$BOX/sessions"
  same "$out" $'Boxes/Terminal\nBoxes/Sessions\n404' "the launcher without read access, and another person without it"
}

# #296: read access shows a Box, write access reaches it.
reach_of() { echo "page $1 '/?view=others' | jq -c '[.props.boxes[] | select(.machine == \"$BOX\") | .reach]'"; }
terminal_read_only() {
  terminal_signin
  browser "signin reader e2e-reader -d read=$GITHUB_ORG/kitchen; signin writer e2e-writer -d write=$GITHUB_ORG/kitchen" >/dev/null
  local before
  before="$(opened_lines)"
  rc_of browser "code reader /boxes/$BOX/terminal; code reader /boxes/$BOX/pairing; code reader /boxes/$BOX/pairing -X POST -H 'Sec-Fetch-Site: same-origin'; page reader /boxes/$BOX/sessions | jq -r .component; $(reach_of reader)"
  same "$out" $'404\n404\n404\nBoxes/Sessions\n[false]' "read access: the terminal, the pairing page, a new pairing link, the sessions, the row"
  rc_of socket -b reader -H "'Origin: $K'"
  same "$out" 404 "the socket with read access"
  same "$(opened_lines)" "$before" "terminals opened during the refusals"
  rc_of browser "page writer /boxes/$BOX/terminal | jq -r .component; $(reach_of writer)"
  same "$out" $'Boxes/Terminal\n[true]' "write access: the terminal page, the row"
  rc_of probe -cookies writer -run hostname -expect "$BOX"
  same "$rc" 0 "a shell on the Box with write access"
}

terminal_shell() {
  terminal_signin
  rc_of probe -cookies jar
  same "$rc" 0 "the probe"
  has "$out" 'resized to 40 rows, 100 columns; "echo kitchen-$((6*7))" printed "kitchen-42"' "the probe"
  has "$out" 'closed with 1000 "exit 0"' "the probe"
  rc_of probe -cookies jar -run hostname -expect "$BOX"
  same "$rc" 0 "the shell is on the Box"
}

terminal_refusals() {
  terminal_signin
  local before
  before="$(opened_lines)"
  rc_of socket -b jar -H "'Origin: https://elsewhere.example'"
  same "$out" 403 "another origin"
  rc_of socket -b jar
  same "$out" 403 "no Origin"
  rc_of socket -H "'Origin: $K'"
  same "$out" 403 "no cookie"
  rc_of socket -b other -H "'Origin: $K'"
  same "$out" 404 "a person who cannot read the repository"
  same "$(opened_lines)" "$before" "terminals opened during the refusals"
}

terminal_stopped() {
  terminal_signin
  rc_of client "sc stop boxes:$BOX"
  same "$rc" 0 "sc stop $BOX"
  rc_of socket -b jar -H "'Origin: $K'"
  same "$out" 409 "the socket of a stopped Box"
  rc_of browser "page jar /boxes/$BOX/terminal | jq -r .props.state"
  same "$out" stopped "the page of a stopped Box"
  rc_of client "sc start boxes:$BOX"
  same "$rc" 0 "sc start $BOX"
  local n=0
  until probe -cookies jar >/dev/null 2>&1; do
    n=$((n + 1))
    [ "$n" -lt 12 ] || fail "no shell on the started Box within a minute"
    sleep 5
  done
}

# terminal_connects: the web terminals' `sc connect <box>` of the Kitchen for $BOX, one full command line each.
# The Kitchen's own reads of a Box (the T3 tick, the status reads) run `sc connect -q <box> -- …` and are not
# terminals; every process found is logged with its command line (#507).
terminal_connects() {
  rc_of kitchen "pgrep -a -u kitchen -f 'sc connect ' || true"
  out="$(grep -E "sc connect /[^ ]*/$BOX\$" <<<"$out" || true)"
}

terminal_leaves() {
  terminal_signin
  rc_of probe -cookies jar -run "'sleep 300'" -expect never -timeout 5s
  same "$rc" 1 "a probe that times out"
  sleep 5
  rc_of box "$BOX" 'pgrep -u "$USER" -x sleep || true'
  same "$out" "" "sleep on the Box after the browser left"
  terminal_connects
  same "$out" "" "sc connect of the Kitchen after the browser left"
  rc_of kitchen "journalctl -u kitchen-web --no-pager | grep 'terminal $BOX:' | tail -n 4"
  has "$out" "terminal $BOX: opened by e2e-kitchen" "the journal"
  matches "$out" "terminal $BOX: closed for e2e-kitchen after [5-7]s" "the journal"
  rc_of kitchen "journalctl -u kitchen-web --no-pager | grep -c 'kitchen-42' || true"
  same "$out" 0 "what a shell printed, in the journal"
}

terminal_restart() {
  terminal_signin
  browser "kitchenterminal -url $K -box $BOX -cookies jar -run 'sleep 300' -expect never -timeout 60s >probe.out 2>&1; echo \$? >probe.rc" &
  sleep 8
  local began=$SECONDS
  rc_of kitchen "systemctl restart kitchen-web"
  same "$rc" 0 "systemctl restart kitchen-web"
  [ $((SECONDS - began)) -le 10 ] || fail "the restart took $((SECONDS - began)) seconds"
  wait
  rc_of browser "cat probe.rc probe.out"
  same "$(sed -n 1p <<<"$out")" 1 "the probe's exit"
  has "$out" "close 1001 (going away): The Kitchen is restarting" "the probe"
  terminal_connects
  same "$out" "" "sc connect of the Kitchen after the restart"
  local n=0
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do
    n=$((n + 1))
    [ "$n" -lt 20 ] || fail "the Kitchen did not come back"
    sleep 1
  done
  rc_of probe -cookies jar
  same "$rc" 0 "the probe after the restart, with the same cookie jar"
}

terminal_quiet() {
  terminal_signin
  rc_of probe -cookies jar -run "'sleep 70; echo still-here'" -expect still-here -timeout 100s
  same "$rc" 0 "a socket that was quiet for 70 seconds"
}

# #324: an open terminal asks again every 60 seconds whether its person still reaches the Box.
terminal_recheck() {
  terminal_signin
  browser "rm -f writer.rc launcher.rc; signin writer e2e-writer -d write=$GITHUB_ORG/kitchen" >/dev/null
  browser "kitchenterminal -url $K -box $BOX -cookies writer -run 'sleep 300' -expect never -timeout 200s >writer.out 2>&1; echo \$? >writer.rc" &
  browser "kitchenterminal -url $K -box $BOX -cookies jar -run 'sleep 150; echo still-here' -expect still-here -timeout 200s >launcher.out 2>&1; echo \$? >launcher.rc" &
  sleep 70
  rc_of browser "ls writer.rc launcher.rc 2>/dev/null || true"
  same "$out" "" "probes that ended although their people reach the Box"
  # Simulated GitHub answers from the token: a new sign-in with read access only takes write access away.
  browser "signin writer-now e2e-writer -d read=$GITHUB_ORG/kitchen" >/dev/null
  local began=$SECONDS
  until [ -n "$(browser "cat writer.rc 2>/dev/null || true")" ]; do
    [ $((SECONDS - began)) -le 65 ] || fail "the writer's terminal is still open after 65 seconds"
    sleep 2
  done
  rc_of browser "cat writer.rc writer.out"
  same "$(sed -n 1p <<<"$out")" 1 "the writer's probe's exit"
  has "$out" "close 4403: You can no longer write to this Box's repository on GitHub." "the writer's probe"
  rc_of kitchen "journalctl -u kitchen-web --no-pager | grep 'terminal $BOX: closed for e2e-writer' | tail -n 1"
  has "$out" "You can no longer write to this Box's repository on GitHub." "the journal"
  rc_of socket -b writer-now -H "'Origin: $K'"
  same "$out" 404 "a new socket for the writer"
  wait
  rc_of browser "cat launcher.rc launcher.out"
  same "$(sed -n 1p <<<"$out")" 0 "the launcher's probe's exit"
  terminal_connects
  same "$out" "" "sc connect of the Kitchen after both terminals"
}

step targets-a "a pull request's page; one from a fork is refused" targets_pages
step targets-c "redirects, pasted links, the organization rule" targets_redirects
step targets-f "a pull request and a repository launch a Box each (simulated: to phase 4)" targets_launch
step secrets-1 "the secrets page; admins only" secrets_page
step secrets-3 "a required secret without a value stops the launch before Sandcastle" secrets_required
step secrets-5 "a launcher with read access gets a Box without the repository's secrets" secrets_reader
step secrets-4 "a value reaches a writer's Box, and no page, log or journal" secrets_set
step secrets-6 "reserved names, [setup] run and TOML 1.1 are refused" secrets_reserved
step secrets-8 "a new repository under the name gets no secret; a renamed one keeps its own" secrets_rename
step secrets-9 "an operator's commands find no leftover on an install without rows from before the id" secrets_leftovers
step secrets-7 "removing a value" secrets_remove
step siblings-a "a Box that asks for sibling repositories: the launch log names them, and the Box is its launcher's alone" siblings_launch
step terminal-a "the terminal page; 404 for a stranger, sign-in for nobody" terminal_page
step terminal-b "a shell on the Box over the WebSocket, with resize" terminal_shell
step terminal-c "refused sockets start nothing" terminal_refusals
step terminal-d "a stopped Box: 409, then a shell again after sc start" terminal_stopped
step terminal-e "the browser leaves: the shell and sc connect end" terminal_leaves
step terminal-f "a restart of kitchen-web ends terminals cleanly" terminal_restart
step terminal-g "a socket quiet for 70 seconds stays open" terminal_quiet
step terminal-h "read access sees a Box and does not reach it; write access does" terminal_read_only
step terminal-i "an open terminal ends within a minute after its person loses write access" terminal_recheck
