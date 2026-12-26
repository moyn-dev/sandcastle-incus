# With simulated GitHub, after the launch steps: the Box list, jobs, the toast, the launch log, a new pairing link
# and the herdr link (#261), as docs/e2e-sc2.md "Kitchen: the Box list, jobs and launch log" has them.
# shellcheck shell=bash

pages_people() {
  kitchen_mode simulated
  local who
  for who in e2e-kitchen:kitchen e2e-reader:kitchen e2e-outsider:elsewhere; do
    browser "signin jar-${who%%:*} ${who%%:*} -d read=$GITHUB_ORG/${who##*:} -d issues=$GITHUB_ORG/kitchen#7,$GITHUB_ORG/kitchen#9 -d closed=$GITHUB_ORG/kitchen#9" >/dev/null
  done
}

pages_toast() {
  pages_people
  # One command: the relaunch of a Box that exists ends within seconds, and the launch signs the browser out.
  local again="signin jar-e2e-kitchen e2e-kitchen -d read=$GITHUB_ORG/kitchen -d issues=$GITHUB_ORG/kitchen#7 >/dev/null"
  rc_of browser "post jar-e2e-kitchen /$GITHUB_ORG/kitchen/issues/7; $again; page jar-e2e-kitchen '/?view=mine' | jq -c '.props.job_toast | {id, state}'; curl -sS -b jar-e2e-kitchen -H 'Accept: application/json' $K/jobs/\$(page jar-e2e-kitchen /jobs | jq '[.props.running[]?.id, .props.past[]?.id] | max')/state | jq -r .state"
  local job
  job="$(job_path "$(sed -n 1p <<<"$out")")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  echo "$job" >"$E2E_STATE/job-pages"
  matches "$(sed -n 2p <<<"$out")" "^\{\"id\":${job##*/},\"state\":\"(queued|running|failed)\"\}$" "the toast of the job just started"
  matches "$(sed -n 3p <<<"$out")" "^(queued|running|failed)$" "the job's state as JSON"
  rc_of browser "n=0; until s=\$(curl -sS -b jar-e2e-kitchen -H 'Accept: application/json' $K$job/state | jq -r .state); [ \"\$s\" = done ] || [ \"\$s\" = failed ]; do n=\$((n+1)); [ \$n -lt 100 ] || break; sleep 3; done; echo \$s
    page jar-e2e-kitchen '/?view=mine' | jq -c '.props.job_toast.state'; page jar-e2e-kitchen '/?view=mine' | jq -c '.props.job_toast'"
  same "$(sed -n 1p <<<"$out")" failed "the job's end, with simulated GitHub"
  matches "$(sed -n 2p <<<"$out")" '^("failed"|null)$' "the toast on the first page after the end"
  same "$(sed -n 3p <<<"$out")" null "the toast on the page after that"
}

pages_lists() {
  pages_people
  local job path="/auth/$TENANT/boxes/$BOX"
  job="$(cat "$E2E_STATE/job-pages")"
  # /boxes is a redirect to the Dashboard since #428: the Box list is the Dashboard's view.
  rc_of browser "answer jar-e2e-kitchen /boxes"
  same "$out" "302 $K/?view=mine" "the old Box list's address"
  rc_of browser "page jar-e2e-kitchen '/?view=mine' | jq -c '{component, view: .props.view, rows: [.props.boxes[] | select(.machine == \"$BOX\") | {state, path, herdr_link}]}'"
  same "$out" "{\"component\":\"Dashboard\",\"view\":\"mine\",\"rows\":[{\"state\":\"running\",\"path\":\"$path\",\"herdr_link\":\"herdr-add://sc${path}\"}]}" "my Boxes"
  # The page's row has the issue state a webhook recorded, which simulated GitHub never sends: the card asks
  # /boxes/<machine>/status for GitHub's answer, which the first ask starts behind it.
  rc_of browser "n=0; until s=\$(curl -sS -b jar-e2e-kitchen -H 'Accept: application/json' $K/boxes/$BOX/status | jq -r '.issue_state // empty'); [ -n \"\$s\" ]; do n=\$((n+1)); [ \$n -lt 15 ] || break; sleep 2; done; echo \$s"
  same "$out" open "the issue state on my Box's card"
  rc_of browser "page jar-e2e-reader '/?view=others' | jq -c '[.props.boxes[] | select(.machine == \"$BOX\") | .launcher]'; page jar-e2e-outsider '/?view=others' | jq -c '[(.props.boxes | length), (tostring | contains(\"$BOX\"))]'"
  same "$out" '["e2e-kitchen"]'$'\n''[0,false]' "others' Boxes for a reader and for an outsider"
  rc_of browser "page jar-e2e-reader /jobs | jq -c '{component, listed: ([.props.past[]?, .props.running[]? | .id] | index(${job##*/}) != null)}'; page jar-e2e-outsider /jobs | jq -c 'tostring | contains(\"$BOX\")'"
  same "$out" '{"component":"Jobs/Index","listed":true}'$'\nfalse' "the jobs for a reader and for an outsider"
  rc_of browser "answer jar-e2e-reader /boxes/$BOX/log; code jar-e2e-outsider /boxes/$BOX/log; code jar-e2e-outsider $job/state"
  same "$out" "302 $K$job"$'\n404\n404' "the launch log"
}

pages_pairing() {
  pages_people
  # A pairing link is a way into the Box: for its launcher, and for a person who can write to the repository (#296).
  browser "signin jar-e2e-reader e2e-reader -d write=$GITHUB_ORG/kitchen -d issues=$GITHUB_ORG/kitchen#7,$GITHUB_ORG/kitchen#9 -d closed=$GITHUB_ORG/kitchen#9" >/dev/null
  rc_of browser "post jar-e2e-reader /boxes/$BOX/pairing"
  matches "$out" "^30[23] $K/" "asking for a new pairing link"
  if [ "$out" = "303 $K/boxes/$BOX/pairing" ]; then
    rc_of browser "page jar-e2e-reader /boxes/$BOX/pairing | jq -c '.props.links | {url: (.pairing_url | test(\"^(http://[0-9.]+:3773|https://[a-z0-9.-]+)/pair#token=\")), minutes_left}'; page jar-e2e-kitchen /boxes/$BOX/pairing | jq -c .props.links"
    same "$out" '{"url":true,"minutes_left":15}'$'\nnull' "the link for who asked, and for another person"
  else
    echo "NOT RUN: a new pairing link. With simulated GitHub the Box gave none; the step mock-pairing asks a Box whose launch ended done."
    rc_of browser "page jar-e2e-reader /boxes/$BOX/pairing | jq -c '{status: .props.status, links: .props.links}'"
    has "$out" '"links":null' "the page without a link"
    matches "$out" "pairing link" "the status"
  fi
  rc_of client "sc stop boxes:$BOX"
  same "$rc" 0 "sc stop $BOX"
  rc_of browser "post jar-e2e-reader /boxes/$BOX/pairing >/dev/null; page jar-e2e-reader '/?view=others' | jq -c '.props.status, (.props.boxes[] | select(.machine == \"$BOX\") | {state, herdr_link})'"
  client "sc start boxes:$BOX" >/dev/null
  has "$(sed -n 1p <<<"$out")" "not running" "the status for a stopped Box"
  same "$(sed -n 2p <<<"$out")" '{"state":"stopped","herdr_link":null}' "the stopped Box's row"
  local n=0
  until box "$BOX" true >/dev/null 2>&1; do
    n=$((n + 1))
    [ "$n" -lt 12 ] || fail "the Box did not come back after sc start"
    sleep 5
  done
}

pages_herdr() {
  kitchen_mode simulated
  rc_of browser "curl -sS -D - -o /dev/null $K/herdr-add | tr -d '\r' | grep -i -e '^HTTP' -e '^content-disposition'"
  matches "$out" "^HTTP/[0-9.]+ 200" "the herdr-add handler"
  has "$out" 'content-disposition: attachment; filename="herdr-add"' "the herdr-add handler"
  echo "NOT RUN: 404 on a Kitchen deployed without --herdr-links. The runner deploys with it; tests/box_list.rs covers the other."
}

step pages-a "a launch shows a toast that ends with the job" pages_toast
step pages-b "my Boxes, others' Boxes, jobs and the launch log, by who can read the repository" pages_lists
step pages-f "a new pairing link; a stopped Box gives none and has no herdr link" pages_pairing
step pages-h "the herdr-add handler" pages_herdr
