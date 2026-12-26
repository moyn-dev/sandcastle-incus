# The Kitchen against kitchen-mock (internal/e2e/kitchenmock/README.md): GitHub's web flow, the Kitchen's own App, a
# launch that runs to its end, `git push` from a Box with the App's token, its renewal, pull request and repository
# targets. The mock's built-in seed has
# the organization acme, alice (admin of acme/widgets), bob (read) and mallory (no member), issue 1 and pull
# request 2 (head feature/better).
# shellcheck shell=bash

MOCK_REPO=acme/widgets
MOCK_BOX=alice-widgets-1

mock_up() {
  vmsh "test -x /usr/local/bin/kitchen-mock" || fail "this checkout has no cmd/kitchen-mock (the mocks slice); scripts/kitchen-e2e.sh build mock"
  client "sc ls --json | jq -e '.machines[]? | select(.name==\"github\")' >/dev/null || sc create github"
  vmsh "
    incus exec --project $KT_INFRA-default github -- bash -c '
      cloud-init status --wait >/dev/null 2>&1
      command -v git >/dev/null || { export DEBIAN_FRONTEND=noninteractive; apt-get update -q >/dev/null && apt-get install -y -q git >/dev/null; }
      systemctl stop kitchen-mock 2>/dev/null; mkdir -p /var/lib/kitchen-mock'
    incus file push -q /usr/local/bin/kitchen-mock github/usr/local/bin/kitchen-mock --project $KT_INFRA-default --mode 0755"
  # Plain HTTP on the port the Machine's Caddy proxies to: Caddy serves https://$MOCK_HOST on 443 with a Tenant
  # CA leaf, which every Machine and Box of the tenant trusts. Port 3000 itself is for what cannot use that CA.
  mock "
    printf '%s\n' '[Unit]' 'Description=kitchen-mock: GitHub, model provider and brain for the Kitchen e2e' '[Service]' 'ExecStart=/usr/local/bin/kitchen-mock -no-tls -listen :3000 -data /var/lib/kitchen-mock' 'Restart=on-failure' '[Install]' 'WantedBy=multi-user.target' >/etc/systemd/system/kitchen-mock.service
    systemctl daemon-reload && systemctl enable -q kitchen-mock && systemctl restart kitchen-mock"
  local n=0
  until [ "$(browser "curl -s -o /dev/null -w '%{http_code}' https://$MOCK_HOST/_mock/requests" || true)" = 200 ]; do
    n=$((n + 1))
    [ "$n" -lt 20 ] || fail "kitchen-mock does not answer at https://$MOCK_HOST"
    sleep 2
  done
  rc_of browser "mockctl reset -X POST -o /dev/null -w '%{http_code}'"
  same "$out" 200 "the mock's reset"
  rc_of kitchen "curl -sS -o /dev/null -w '%{http_code}' https://$MOCK_HOST/api/v3/user"
  same "$out" 401 "the mock's API from the Kitchen's Machine, without a token"
}

mock_deploy() {
  kitchen_mode simulated
  kitchen_mode mock
  rc_of vmsh "sc-adm kitchen status"
  hasnt "$out" SIMULATED "status"
  rc_of kitchen "grep -c -e '^GITHUB_URL=\"https://$MOCK_HOST\"' -e '^GITHUB_CLIENT_ID=\"Iv1.kitchenmock\"' -e '^KITCHEN_PROXY_URL=' /etc/kitchen/env"
  same "$out" 3 "GITHUB_URL, the client id and the proxy in /etc/kitchen/env"
  rc_of browser "curl -sS -o /dev/null -w '%{http_code}' -d token=$KITCHEN_SIM_TOKEN -d login=alice $K/auth/simulate"
  differs "$out" 302 "the simulated sign-in on a Kitchen with a GitHub App"
}

# github_signin <jar> <login>: GitHub's web flow, which the mock approves at once as <login>.
github_signin() {
  browser "mockctl default-user -d '{\"login\": \"$2\"}' >/dev/null; rm -f $1; curl -sS -L -c $1 -b $1 -o /dev/null -w '%{http_code} %{url_effective}\n' $K/auth/github/redirect"
}

mock_signin() {
  kitchen_mode mock
  rc_of browser "answer none /auth/github/redirect"
  matches "$out" "^30[23] https://$MOCK_HOST/login/oauth/authorize\?" "where sign-in sends the browser"
  rc_of github_signin alice alice
  same "$out" "200 $K/" "alice after GitHub's web flow"
  # The signed-in Dashboard has no prop simulated: the guest's home page says whether GitHub is simulated.
  rc_of browser "page alice / | jq -c '{component, login: .props.user.login}'; page none / | jq -c '{component, simulated: .props.simulated}'"
  same "$out" '{"component":"Dashboard","login":"alice"}'$'\n''{"component":"Home","simulated":false}' "the home page, signed in and as a guest"
  rc_of github_signin mallory mallory
  rc_of browser "page mallory / | jq -r '.props.user.login // \"nobody\"'"
  same "$out" nobody "mallory, who is no member of the organization"
  rc_of browser "mockctl 'requests?kind=oauth' | jq -r '[.[] | .path] | unique | join(\" \")'"
  has "$out" /login/oauth/access_token "the mock's log"
}

# The Kitchen's own App at the mock (#296). A Box's GitHub token is the App's installation token, so a Kitchen
# deployed with a client of its own sets up the App too before it launches a Box. alice is a Kitchen admin.
mock_app() {
  kitchen_mode mock
  github_signin alice alice >/dev/null
  rc_of browser "page alice '/setup/github-app?replace=true' >offer.json; jq -r '.props.step, .props.action' offer.json; jq -r .props.manifest offer.json >manifest.json"
  same "$(sed -n 1p <<<"$out")" offer "the setup page for a Kitchen admin"
  local action back
  action="$(sed -n 2p <<<"$out")"
  rc_of browser "curl -sS -o /dev/null -w '%{redirect_url}\n' --data-urlencode manifest@manifest.json '$action'"
  back="$out"
  matches "$back" "^$K/setup/github-app/callback\?code=.*&state=" "GitHub's redirect back"
  # The mock's apps list each App's installations by id alone: the Kitchen's App page names their accounts, which
  # it asks the mock for.
  rc_of browser "curl -sS -b alice -c alice -o /dev/null -w '%{redirect_url}\n' '$back'; mockctl apps | jq -c '.[-1].installations | length'; page alice /admin/github-app | jq -c '[.props.installations[] | (.account // .org // .login)]'"
  same "$out" "$K/setup/github-app"$'\n1\n'"[\"${MOCK_REPO%%/*}\"]" "the App, installed on the organization at the mock"
}

mock_launch() {
  kitchen_mode mock
  # KITCHEN_E2E_KEEP_BOX=1 launches onto the Machine that is there, for a Box made from an older image.
  [ -n "${KITCHEN_E2E_KEEP_BOX:-}" ] || client "sc delete boxes:$MOCK_BOX --yes >/dev/null 2>&1 || true"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /$MOCK_REPO/issues/1 | jq -c '{component, label: .props.target.label}'"
  same "$out" "{\"component\":\"Launch/Show\",\"label\":\"$MOCK_REPO#1\"}" "the launch page"
  rc_of browser "post alice /$MOCK_REPO/issues/1"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  echo "$job" >"$E2E_STATE/job-mock"
  rc_of browser "job_end alice $job 360 >job-mock.json; jq -c '{state: .props.job.state, phases: [.props.phases[] | \"\\(.number) \\(.name) \\(.outcome)\"]}' job-mock.json; jq -r '.props.job.failure // empty, (.props.phases[-1].lines[-15:][])' job-mock.json"
  has "$out" '"state":"done"' "the job"
  same "$(jq -r '.phases | length' <<<"$(sed -n 1p <<<"$out")")" 5 "phases"
  rc_of browser "jq -c '.props.links | {pairing: (.pairing_url != null), thread: (.thread_url != null), app: (.app_link != null)}' job-mock.json; grep -c 'token=' <<<\"\$(jq -r '.props.phases[].lines[]' job-mock.json)\" || true"
  same "$out" '{"pairing":true,"thread":true,"app":true}'$'\n0' "the launcher's links, and token= in the log"
  rc_of github_signin bob bob
  rc_of browser "page bob $job | jq -c '{phases: (.props.phases | length), links: .props.links}'"
  same "$out" '{"phases":5,"links":null}' "the job for a second member with read access"
}

# docs/e2e-sc2.md "a Box has its own HTTPS hostname", 27a: a Launch Project without a Project Domain.
mock_no_hostname() {
  rc_of browser "jq -c '.props.links | {hostname, private: (.pairing_url | test(\"^http://[0-9.]+:3773/\"))}' job-mock.json; jq -r '.props.phases[4].lines[]' job-mock.json | grep -c 'The Box has no public hostname: the Launch Project has no Project Domain.'"
  same "$out" '{"hostname":null,"private":true}'$'\n1' "the links and the launch log without a Project Domain"
}

mock_hostnames() { skip "needs a Cloudflare token and a Public DNS Zone (scripts/e2e-kitchen-hostnames.sh, steps 27b to 27g): a Project Domain, its DNS records and its certificate"; }

mock_pairing() {
  kitchen_mode mock
  local link="page bob /boxes/$MOCK_BOX/pairing | jq -c '.props.links | {url: (.pairing_url | test(\"^(http://[0-9.]+:3773|https://[a-z0-9.-]+)/pair#token=\")), minutes_left}'"
  github_signin bob bob >/dev/null
  # bob reads the repository: he sees the Box and gets no way into it (#296).
  rc_of browser "code bob /boxes/$MOCK_BOX/pairing -X POST -H 'Sec-Fetch-Site: same-origin'; code bob /boxes/$MOCK_BOX/terminal"
  same "$out" $'404\n404' "a new pairing link and the terminal with read access"
  browser "mockctl access -d '{\"repository\": \"$MOCK_REPO\", \"login\": \"bob\", \"permission\": \"write\"}' >/dev/null"
  rc_of browser "post bob /boxes/$MOCK_BOX/pairing; $link"
  browser "mockctl access -d '{\"repository\": \"$MOCK_REPO\", \"login\": \"bob\", \"permission\": \"read\"}' >/dev/null"
  same "$(sed -n 1p <<<"$out")" "303 $K/boxes/$MOCK_BOX/pairing" "asking for a new pairing link with write access"
  same "$(sed -n 2p <<<"$out")" '{"url":true,"minutes_left":15}' "the link for who asked"
  rc_of browser "code bob /boxes/$MOCK_BOX/pairing"
  same "$out" 404 "the pairing page once the write access is gone"
}

mock_box() {
  rc_of box "$MOCK_BOX" 'gh api repos/'"$MOCK_REPO"' --jq .full_name; gh api user 2>&1 | tail -n 1; git -C ~/widgets rev-parse --abbrev-ref HEAD; git -C ~/widgets remote get-url origin; git -C ~/widgets config user.name; cat ~/widgets/README.md'
  same "$rc" 0 "gh and git on the Box"
  local on_box="$out"
  same "$(sed -n 1p <<<"$out")" "$MOCK_REPO" "gh with the Box's token"
  has "$out" "Resource not accessible by integration" "gh api user: the Box's token is the App's, no person's"
  has "$out" "Alice Example" "git's user.name, the launcher's, from the Launch"
  has "$on_box" issues/1 "the branch"
  has "$on_box" "https://$MOCK_HOST/$MOCK_REPO" "the remote"
  has "$on_box" "# widgets" "the clone"
  # No person's token is on the Box (#296), and its token reaches no other repository.
  rc_of box "$MOCK_BOX" 'cd ~/.kitchen-setup && test ! -e github-refresh && cat env github-renewal | grep -c -e ghu_ -e ghr_ -e GH_REFRESH; grep -c "^GH_TOKEN=ghs_" github-renewal'
  same "$out" $'0\n1' "a person's token or refresh token on the Box, and the App's token"
}

mock_push() {
  rc_of box "$MOCK_BOX" 'cd ~/widgets && echo "shine $(date +%s)" >>shine.txt && git add shine.txt && git commit -q -m "Make the widgets shine" && git push -q -u origin issues/1 2>&1 && git rev-parse HEAD'
  same "$rc" 0 "git push from the Box"
  local commit
  commit="$(last_line "$out")"
  rc_of browser "mockctl refs/$MOCK_REPO | jq -r 'to_entries[] | \"\\(.key) \\(.value)\"' 2>/dev/null || mockctl refs/$MOCK_REPO"
  has "$out" "$commit" "the mock's refs"
  rc_of browser "mockctl pushes | jq -c '.[-1] | {repository, app: (.who | startswith(\"installation:\"))}'"
  same "$out" "{\"repository\":\"$MOCK_REPO\",\"app\":true}" "the push the mock recorded, made with the App's token"
  rc_of box "$MOCK_BOX" 'git -C ~/widgets log -1 --format=%an'
  same "$out" "Alice Example" "the commit's author, the launcher"
}

mock_renewal() {
  rc_of browser "mockctl requests | jq '[.[] | select(.path | endswith(\"/access_tokens\"))] | length'"
  local before="$out"
  rc_of box "$MOCK_BOX" 'bash ~/.kitchen-setup/box/github-token.sh renew && gh api repos/'"$MOCK_REPO"' --jq .full_name && cd ~/widgets && git fetch -q origin && echo fetched'
  same "$rc" 0 "the Box renews its token with its renewal secret"
  has "$out" "$MOCK_REPO" "gh with the renewed token"
  has "$out" fetched "git fetch with the renewed token"
  rc_of browser "mockctl requests | jq '[.[] | select(.path | endswith(\"/access_tokens\"))] | length'"
  [ "$out" -gt "$before" ] || fail "the Kitchen did not mint a new installation token at the mock: $out mints, $before before"
  echo "   the Kitchen minted at the mock: $before, then $out installation tokens"
  rc_of box "$MOCK_BOX" '. ~/.kitchen-setup/env && case $GH_TOKEN in ghs_*.*.*) echo "stateless ${#GH_TOKEN}" ;; *) echo "short ${#GH_TOKEN}" ;; esac'
  has "$out" stateless "the renewed token is in GitHub's long format, which the Box takes whole"
}

# What the launcher may do on the repository today decides the next token (#296): the Kitchen asks the mock at
# every renewal, with the App's token, and mints nothing from what the Launch found.
mock_renewal_access() {
  local access="mockctl access -d '{\"repository\": \"$MOCK_REPO\", \"login\": \"alice\", \"permission\": \"%s\"}' >/dev/null"
  # shellcheck disable=SC2059 # the format is the line above
  browser "$(printf "$access" read)"
  rc_of box "$MOCK_BOX" 'bash ~/.kitchen-setup/box/github-token.sh renew >/dev/null && cd ~/widgets && git fetch -q origin && echo fetched; git commit -q --allow-empty -m "not to be pushed"; git push -q origin issues/1 >/dev/null 2>&1; echo "push=$?"; git reset -q --hard HEAD~1'
  has "$out" fetched "a launcher who can only read now: the renewed token reads"
  [[ $out != *push=0* ]] || fail "a launcher who can only read now: the renewed token still pushes"
  rc_of browser "mockctl requests | jq -r '[.[] | select(.path | endswith(\"/collaborators/alice/permission\"))] | length'"
  [ "$out" -ge 1 ] || fail "the Kitchen did not ask the mock what the launcher may do on the repository"
  # shellcheck disable=SC2059
  browser "$(printf "$access" none)"
  rc_of box "$MOCK_BOX" 'bash ~/.kitchen-setup/box/github-token.sh renew 2>&1 | sed -n 1,3p'
  has "$out" "alice can no longer read $MOCK_REPO" "a launcher removed from the repository: the renewal is refused"
  # shellcheck disable=SC2059
  browser "$(printf "$access" admin)"
  rc_of box "$MOCK_BOX" 'bash ~/.kitchen-setup/box/github-token.sh renew >/dev/null && cd ~/widgets && git push -q origin issues/1 2>&1; echo "push=$?"'
  has "$out" "push=0" "a launcher with write access again: the next renewal pushes again"
}

# mock_target <path> <machine> <branch>: a launch that ends done, and the branch of the clone.
mock_target() {
  client "sc delete boxes:$2 --yes >/dev/null 2>&1 || true"
  github_signin alice alice >/dev/null
  rc_of browser "post alice $1"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end alice $job 360 | jq -r '.props.job.state, .props.job.failure // empty'"
  same "$out" "done" "the job"
  rc_of box "$2" 'git -C ~/widgets rev-parse --abbrev-ref HEAD'
  same "$out" "$3" "the branch of the clone"
}

mock_pull() {
  kitchen_mode mock
  mock_target "/$MOCK_REPO/pull/2" alice-widgets-pr2 feature/better
  rc_of box alice-widgets-pr2 'cat ~/widgets/better.txt'
  same "$out" better "the pull request's file"
}

mock_repository() {
  kitchen_mode mock
  mock_target "/$MOCK_REPO" alice-widgets main
  rc_of box alice-widgets 't3 thread list 2>&1 | sed -n 1,5p'
  echo "   t3 thread list on a repository's Box: $out"
}

mock_access() {
  kitchen_mode mock
  github_signin bob bob >/dev/null
  browser "mockctl access -d '{\"repository\": \"$MOCK_REPO\", \"login\": \"bob\", \"permission\": \"none\"}' >/dev/null"
  rc_of browser "code bob /$MOCK_REPO/issues/1; code bob $(cat "$E2E_STATE/job-mock")"
  browser "mockctl access -d '{\"repository\": \"$MOCK_REPO\", \"login\": \"bob\", \"permission\": \"read\"}' >/dev/null"
  same "$out" $'404\n404' "the launch page and the job for a member who lost read access"
}

# --- a summary of each deleted Box in the brain (#267): the mock is the model and the brain.

BRAIN_SECRET=ghp_e2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2E
# brain_delete <jar> <machine>: write a session with a secret into the Box, delete it through the Kitchen, and
# print the archive's id.
brain_delete() {
  box "$2" 'mkdir -p ~/.claude/projects/-e2e && printf "%s\n" "{\"type\":\"user\",\"timestamp\":\"2026-12-05T10:00:00Z\",\"message\":{\"content\":\"e2e archive prompt with '"$BRAIN_SECRET"' from 10.11.12.13\"}}" >~/.claude/projects/-e2e/e2e-session.jsonl' >&9
  local job
  job="$(job_path "$(browser "post $1 /boxes/$2 -X DELETE")")"
  [ -n "$job" ] || fail "the delete did not redirect to a job page"
  same "$(browser "job_end $1 $job 240 | jq -r .props.job.state")" "done" "the delete job" >&9
  browser "page $1 '/?view=deleted' | jq '[.props.archives[] | select(.machine == \"$2\") | .id] | max'"
}
# brain_state <jar> <archive>: the archive's brain record.
brain_state() { browser "page $1 /archives/$2 | jq -c '.props.brain // .props.archive.brain'"; }

mock_brain() {
  kitchen_mode mock
  vmsh "sc-adm kitchen deploy --help 2>&1 | grep -c -- --brain-url >/dev/null" || fail "this checkout's sc-adm has no --brain-url (the brain slice)"
  rc_of vmsh "sc-adm kitchen status; sc-adm kitchen status --output json"
  hasnt "$out" e2e-brain-token "sc-adm kitchen status"
  hasnt "$out" e2e-model-key "sc-adm kitchen status"
  rc_of kitchen "grep -c -e '^KITCHEN_BRAIN_URL=\"http://$MOCK_HOST:3000\"' -e '^KITCHEN_SUMMARY_MODEL=\"claude-sonnet-5-5\"' /etc/kitchen/env"
  same "$out" 2 "the brain's settings in /etc/kitchen/env"
  has "$(boxes)" "$MOCK_BOX running" "Boxes"
  github_signin alice alice >/dev/null
  local before archive day
  before="$(browser "mockctl model | jq length")"
  archive="$(brain_delete alice "$MOCK_BOX")"
  day="$(date -u +%Y-%m-%d)"
  local n=0
  until [ "$(brain_state alice "$archive" | jq -r .state)" = written ]; do
    n=$((n + 1))
    [ "$n" -lt 40 ] || fail "the archive's summary is not written after two minutes: $(brain_state alice "$archive")"
    sleep 3
  done
  rc_of brain_state alice "$archive"
  # A page of the same Box and day from an earlier run of this step takes the slug, and the brain adds -<n>.
  matches "$(jq -c '{state, slug, url}' <<<"$out")" "^\\{\"state\":\"written\",\"slug\":\"boxes/acme/widgets/$MOCK_BOX-$day(-[0-9]+)?\",\"url\":\"http://$MOCK_HOST:3000/_mock/pages\\?slug=boxes/acme/widgets/$MOCK_BOX-$day(-[0-9]+)?\"\\}\$" "the archive's link to the page"
  rc_of browser "mockctl model | jq -c '.[$before:] | map({model, redacted: (.prompt | (contains(\"e2e archive prompt\") and contains(\"[secret]\") and contains(\"[private address]\")))})'; mockctl model | grep -c -e $BRAIN_SECRET -e 10.11.12.13 || true"
  same "$out" '[{"model":"claude-sonnet-5-5","redacted":true}]'$'\n0' "the model call: one, redacted"
  rc_of browser "mockctl pages | jq -c '[.[] | {slug, source: .arguments.source_id}] | .[-2:]'; mockctl pages | jq -r '.[-2].content' | grep -c -e '^record: \"box-run\"' -e '$K/archives/$archive'; mockctl pages | jq -r '.[-1].content' | grep -c '\[\[boxes/acme/widgets/$MOCK_BOX-$day\]\]'; mockctl pages | grep -c -e $BRAIN_SECRET -e 10.11.12.13 || true"
  same "$(sed -n 1p <<<"$out")" "[{\"slug\":\"boxes/acme/widgets/$MOCK_BOX-$day\",\"source\":\"sessions\"},{\"slug\":\"repos/acme/widgets\",\"source\":\"sessions\"}]" "the pages the brain got"
  same "$(sed -n 2,4p <<<"$out" | tr '\n' ' ')" "2 1 0 " "the Box's page names its record and archive, the repository's page links it, no secret in either"
  rc_of kitchen "journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager | grep -c -e e2e-brain-token -e e2e-model-key -e $BRAIN_SECRET || true"
  same "$out" 0 "secrets in the Kitchen's journal"
}

mock_brain_retry() {
  kitchen_mode mock
  [ "$(browser "mockctl brain -d '{\"fail\": 0}' -o /dev/null -w '%{http_code}'")" = 200 ] || fail "this kitchen-mock has no /_mock/brain failure switch"
  mock_target "/$MOCK_REPO/issues/1" "$MOCK_BOX" issues/1
  github_signin alice alice >/dev/null
  browser "mockctl brain -d '{\"fail\": 503}'" >/dev/null
  local archive n=0
  archive="$(brain_delete alice "$MOCK_BOX")"
  until [ "$(brain_state alice "$archive" | jq -r '.tries // 0')" -ge 1 ]; do
    n=$((n + 1))
    [ "$n" -lt 40 ] || { browser "mockctl brain -d '{\"fail\": 0}'" >/dev/null; fail "no first try within two minutes: $(brain_state alice "$archive")"; }
    sleep 3
  done
  rc_of brain_state alice "$archive"
  browser "mockctl brain -d '{\"fail\": 0}'" >/dev/null
  same "$(jq -c '{state, tries, url: (.url // null)}' <<<"$out")" '{"state":"pending","tries":1,"url":null}' "the archive while the brain fails"
  has "$(jq -r .error <<<"$out")" "HTTP 503" "the recorded error"
  n=0
  until [ "$(brain_state alice "$archive" | jq -r .state)" = written ]; do
    n=$((n + 1))
    [ "$n" -lt 60 ] || fail "the summary was not written after the brain came back: $(brain_state alice "$archive")"
    sleep 3
  done
  rc_of brain_state alice "$archive"
  same "$(jq -r .tries <<<"$out")" 2 "tries once the brain answers again"
  echo "NOT RUN: the third try and giving up (about ten minutes more). tests/brain.rs covers it."
}

mock_codex() { skip "kitchen-mock does not serve OpenAI's /v1/responses, so a Codex thread gets no reply; only the Claude side of a Box is exercised"; }

step mock-up "kitchen-mock on a Machine of the tenant, at https://$MOCK_HOST" mock_up
step mock-deploy "sc-adm kitchen deploy --github-url, client id, --env-file: the Kitchen against the mock" mock_deploy
step mock-signin "GitHub's web flow signs a member in and refuses one who is none" mock_signin
step mock-app "the Kitchen's own App at the mock, which a Box's GitHub token comes from" mock_app
step mock-launch "a launch for an issue runs its five phases; only the launcher sees the links" mock_launch
step mock-nohost "without a Project Domain the links are private and the log says so" mock_no_hostname
step mock-hosts "a Box's public hostname, DNS, certificate, T3 and a port behind it" mock_hostnames
step mock-box "the Box: gh with the App's token, no person's token, the clone on issues/1, git's identity" mock_box
step mock-push "git push from the Box reaches the mock as the App, the commit as the launcher" mock_push
step mock-renew "the Box renews its token at the Kitchen with its renewal secret, the Kitchen mints at the mock" mock_renewal
step mock-renew-access "a renewal follows what the launcher may do on the repository now: read, none, write again" mock_renewal_access
step mock-pair "a member with write access gets a new pairing link for the Box; one with read access gets none" mock_pairing
step mock-pull "a pull request's Box is on its head branch" mock_pull
step mock-repo "a repository's Box is on the default branch" mock_repository
