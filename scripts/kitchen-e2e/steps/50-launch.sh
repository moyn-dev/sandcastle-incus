# The Kitchen in a browser, with simulated GitHub: docs/e2e-sc2.md "Kitchen: launch a Box for an issue" (#258).
# The browser is a Machine of the tenant, and the Kitchen's URL is its Machine Private Hostname.
# shellcheck shell=bash

# What the browser Machine sources before every command.
web_helpers() {
  cat <<EOF
K=$K ORG=$GITHUB_ORG TOKEN=$KITCHEN_SIM_TOKEN MOCK=http://$MOCK_HOST:3000
EOF
  cat <<'EOF'
cd /root/e2e
signin() { # <jar> <login> [curl arguments for the simulated person…]
  local jar=$1 login=$2
  shift 2
  curl -sS -c "$jar" -o /dev/null -w '%{http_code}\n' -d token="$TOKEN" -d login="$login" "$@" "$K/auth/simulate"
}
# page <jar> <path>: the page's Inertia JSON.
page() {
  curl -sS -b "$1" "$K$2" | python3 -c '
import re, sys
found = re.search(r"<script data-page=\"app\" type=\"application/json\">(.*?)</script>", sys.stdin.read(), re.S)
print(found.group(1) if found else "{}")'
}
code() { curl -sS -b "$1" -o /dev/null -w '%{http_code}\n' "${@:3}" "$K$2"; }
answer() { curl -sS -b "$1" -o /dev/null -w '%{http_code} %{redirect_url}\n' "${@:3}" "$K$2"; }
post() { curl -sS -b "$1" -c "$1" -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' "${@:3}" "$K$2"; }
# job_end <jar> <job path> [tries]: the job's page once it is done or failed.
job_end() {
  local n=0 json
  while :; do
    json=$(page "$1" "$2")
    case $(jq -r '.props.job.state // empty' <<<"$json") in done | failed) break ;; esac
    n=$((n + 1))
    [ "$n" -lt "${3:-180}" ] || break
    sleep 5
  done
  printf '%s\n' "$json"
}
mockctl() { curl -sS -H 'Content-Type: application/json' "${@:2}" "$MOCK/_mock/$1"; }
EOF
}

kitchen_edge() {
  # With --no-publish nothing listens where the Machine's Caddy proxies to (port 3000). A Machine Tunnel's
  # connector would reach the Kitchen on 8080; this socket stands in for it.
  kitchen "
    printf '%s\n' '[Unit]' 'Description=kitchen-e2e: the Machine Caddy reaches the Kitchen' '[Socket]' 'ListenStream=127.0.0.1:3000' '[Install]' 'WantedBy=sockets.target' >/etc/systemd/system/kitchen-e2e-edge.socket
    printf '%s\n' '[Unit]' 'Requires=kitchen-e2e-edge.socket' '[Service]' 'ExecStart=/usr/lib/systemd/systemd-socket-proxyd 127.0.0.1:8080' >/etc/systemd/system/kitchen-e2e-edge.service
    systemctl daemon-reload && systemctl enable -q --now kitchen-e2e-edge.socket"
  client "sc ls --json | jq -e '.machines[]? | select(.name==\"browser\")' >/dev/null || sc create browser"
  vmsh "incus exec --project $KT_INFRA-default browser -- bash -c '
    cloud-init status --wait >/dev/null 2>&1
    command -v jq >/dev/null || { export DEBIAN_FRONTEND=noninteractive; apt-get update -q >/dev/null && apt-get install -y -q jq >/dev/null; }
    mkdir -p /root/e2e'"
  web_helpers | vmsh "incus exec --project $KT_INFRA-default browser -- tee /root/e2e/web.sh >/dev/null"
  rc_of browser "curl -sS -o /dev/null -w '%{http_code}' $K/healthz"
  same "$out" 200 "/healthz at $K from a Machine of the tenant, with the Tenant CA"
  rc_of browser "code none /"
  same "$out" 200 "the sign-in page"
  rc_of browser "signin none e2e-kitchen -d token=wrong"
  differs "$out" 302 "a simulated sign-in with a wrong token"
}

# The person of the launch steps: reads acme/kitchen, where 7 is an issue, 8 a pull request, 9 one from a fork.
signin_kitchen() { kitchen_mode simulated; browser "signin jar e2e-kitchen -d read=$GITHUB_ORG/kitchen -d issues=$GITHUB_ORG/kitchen#7 -d pulls=$GITHUB_ORG/kitchen#8 -d forks=$GITHUB_ORG/kitchen#9 ${1:-}"; }
job_path() { sed -n "s|^30[23] $K\\(/jobs/[0-9]*\\)\$|\\1|p" <<<"$1"; }

# The Box of launch-c, which the groups pages, terminal and delete use.
BOX=e2e-kitchen-kitchen-7

launch_page() {
  [ -n "$(vmsh "incus image alias list --project $KT_BOXES -f csv -c a | grep -x kitchen-box-latest || true")" ] || fail "the Launch Project has no kitchen-box-latest; run the steps 8f first"
  same "$(signin_kitchen)" 302 "the simulated sign-in"
  rc_of browser "page jar /$GITHUB_ORG/kitchen/issues/7 | jq -c '{component, label: .props.target.label}'"
  same "$out" "{\"component\":\"Launch/Show\",\"label\":\"$GITHUB_ORG/kitchen#7\"}" "the launch page"
  rc_of browser "code jar /$GITHUB_ORG/other/issues/1; code jar /not-the-org/kitchen/issues/7"
  same "$out" $'404\n404' "a repository the person cannot read, and another organization"
}

launch_refusals() {
  signin_kitchen >/dev/null
  rc_of browser "post jar /$GITHUB_ORG/kitchen/issues/99"
  matches "$out" "^30[23] $K/$GITHUB_ORG/kitchen/issues/99\$" "the launch of an issue that does not exist"
  rc_of browser "page jar /$GITHUB_ORG/kitchen/issues/99 | jq -r '.props.refusal // empty'"
  differs "$out" "" "the refusal on the page"
  rc_of browser "post jar /$GITHUB_ORG/kitchen/issues/8"
  same "$out" "303 $K/$GITHUB_ORG/kitchen/pull/8" "the launch of a number that is a pull request"
  rc_of boxes
  hasnt "$out" "e2e-kitchen-kitchen-99" "Boxes"
  hasnt "$out" "e2e-kitchen-kitchen-8 " "Boxes"
}

launch_issue() {
  client "sc delete boxes:e2e-kitchen-kitchen-7 --yes >/dev/null 2>&1 || true"
  signin_kitchen >/dev/null
  rc_of browser "post jar /$GITHUB_ORG/kitchen/issues/7"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  echo "$job" >"$E2E_STATE/job-issue"
  rc_of browser "job_end jar $job | tee job-issue.json | jq -c '{state: .props.job.state, phases: [.props.phases[] | \"\\(.number) \\(.name) \\(.outcome)\"]}'"
  same "$out" '{"state":"failed","phases":["1 machine done","2 files done","3 secrets done","4 box failed"]}' "the job, by phase"
  rc_of browser "jq -r '.props.job.failure' job-issue.json"
  matches "$out" "4|box" "the failure names phase 4"
  rc_of browser "grep -c -e 'simulated:' -e 'Pairing URL' job-issue.json || true"
  same "$out" 0 "the token and a pairing link on the job page"
  rc_of browser "grep -c 'slow connect' job-issue.json || true"
  same "$out" 0 "sc's slow-connect line in the launch log"
  rc_of boxes
  has "$out" "e2e-kitchen-kitchen-7 running" "Boxes"
}

launch_box_files() {
  rc_of box e2e-kitchen-kitchen-7 'ls ~/.kitchen-setup/box/box.sh && bash ~/.kitchen-setup/box/github-token.sh renew && echo renewed'
  same "$rc" 0 "the Box renews its token at the Kitchen"
  has "$out" "/.kitchen-setup/box/box.sh" "the Box's files"
  has "$out" renewed "the renewal"
  rc_of browser "curl -sS -o /dev/null -w '%{http_code}' -d secret=kitchen_box_NotThisBoxsSecret0123456789 $K/api/github-token"
  same "$out" 403 "a renewal with a secret the Kitchen did not give"
  # The renewal log (#296): the Box, the caller's address as the Kitchen sees it, and which secret it was. The
  # launch log reached phase 4, so the Box's secret is the current one. Never the secret.
  rc_of kitchen "journalctl -u kitchen-web --no-pager | grep 'a Box renewed its GitHub token' | grep 'box=e2e-kitchen-kitchen-7' | tail -n 1; journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager | grep -c kitchen_box_ || true"
  has "$out" 'secret="current"' "the renewal is logged as made with the Box's current secret"
  has "$out" 'client=' "the renewal is logged with the caller's address"
  same "${out##*$'\n'}" 0 "no renewal secret in the Kitchen's log"
  rc_of browser "curl -sS -o /dev/null -w '%{http_code}' -d refresh_token=ghr_nope $K/api/github-token"
  same "$out" 410 "a renewal with a refresh token, as a Box launched before #296 sends"
  # No person's token is on the Box (#296): the Kitchen's installation token, a renewal secret, and no refresh token.
  rc_of box e2e-kitchen-kitchen-7 'cd ~/.kitchen-setup && test ! -e github-refresh && grep -c "^GH_TOKEN=ghs_" env github-renewal; grep -c -e simulated -e GH_REFRESH env github-renewal; grep -c "^GH_RENEWAL_SECRET=kitchen_box_" github-renewal'
  same "$out" $'env:1\ngithub-renewal:1\nenv:0\ngithub-renewal:0\n1' "the Box's GitHub token and renewal secret, and no person's token"
}

launch_again() {
  signin_kitchen >/dev/null
  # A launch moves the person's GitHub token to the Box and signs the browser out of GitHub, so the second
  # launch needs a sign-in of its own.
  rc_of browser "post jar /$GITHUB_ORG/kitchen/issues/7; signin jar e2e-kitchen -d read=$GITHUB_ORG/kitchen -d issues=$GITHUB_ORG/kitchen#7 >/dev/null; post jar /$GITHUB_ORG/kitchen/issues/7"
  local first second
  first="$(job_path "$(sed -n 1p <<<"$out")")"
  second="$(job_path "$(sed -n 2p <<<"$out")")"
  [ -n "$first" ] || fail "the relaunch did not redirect to a job page"
  same "$second" "$first" "a second launch while the first is unfinished answers with its job"
  differs "$first" "$(cat "$E2E_STATE/job-issue")" "the relaunch is a new job"
  signin_kitchen >/dev/null
  rc_of browser "job_end jar $first | jq -r '.props.phases[0].outcome'"
  same "$out" already "phase 1 of the relaunch"
  rc_of boxes
  same "$(grep -c '^e2e-kitchen-kitchen-7 ' <<<"$out")" 1 "Boxes named e2e-kitchen-kitchen-7"
  rc_of browser "page jar / | jq -c '[.props.boxes[] | select(.machine == \"e2e-kitchen-kitchen-7\" or .name == \"e2e-kitchen-kitchen-7\")] | length'"
  same "$out" 1 "the Box on the home page"
}

launch_real_github() { skip "needs a real GitHub App and a browser. The steps mock-* run the same launch to the end against kitchen-mock"; }

step web-edge "the Kitchen at its Machine Private Hostname, from a Machine of the tenant" kitchen_edge
step launch-a "the launch page; another repository and another organization are 404" launch_page
step launch-b "an issue that does not exist and a pull request's number launch nothing" launch_refusals
step launch-c "a launch makes a Box; with simulated GitHub the job stops in phase 4" launch_issue
step launch-e "the Box has its files and renews its token at the Kitchen" launch_box_files
step launch-f "a relaunch reuses the Box, one job at a time; the home page lists it once" launch_again
step launch-g "real GitHub: pairing link and connect (19g, 19h)" launch_real_github
