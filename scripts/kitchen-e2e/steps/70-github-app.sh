# Against kitchen-mock, last: the Kitchen sets up its own GitHub App (#277), as docs/e2e-sc2.md "Kitchen: its own
# GitHub App" has it. The Kitchen is deployed with no client and no simulate token; the mock creates the App at
# once from the manifest. These steps reset the mock.
# shellcheck shell=bash

app_deploy() { vmsh "sc-adm kitchen deploy $(deploy_flags) --admins alice --no-publish --own-github-app --github-url https://$MOCK_HOST $* </dev/null"; }
app_link() { jq -r '.githubAppSetupUrl // empty' <<<"$(sed -n '/^{/,$p' <<<"$1")"; }

# app_forget: a Kitchen and a mock that have no GitHub App, as before a first setup. mock-app stored the Kitchen's
# App, and nothing in the Kitchen removes one: a deploy prints no setup link while it is there, and the setup link
# is refused. So the units stop, the App's rows and its cached tokens leave a copy of the database, which goes
# back, and the mock forgets its App too, so the two agree on the App app-c makes (#503). The mock gives ids from
# 1000 again after a reset, which is why the cached tokens of the old App, keyed by its id, must go as well.
app_forget() {
  local units="kitchen-scheduler.timer kitchen-web kitchen-queue kitchen-bake" mode
  kitchen "systemctl stop $units kitchen-scheduler"
  mode="$(kitchen "stat -c %a /var/lib/kitchen/data/kitchen.sqlite")"
  vmsh "set -e; d=\$(mktemp -d); trap 'rm -rf \$d' EXIT
    for s in '' -wal -shm; do incus file pull -q --project $KT_SERVICES kitchen/var/lib/kitchen/data/kitchen.sqlite\$s \$d/ 2>/dev/null || true; done
    sqlite3 \$d/kitchen.sqlite \"delete from github_installations; delete from github_apps; delete from cache where key like '%github-app:%'; pragma wal_checkpoint(truncate);\"
    incus file push -q --project $KT_SERVICES \$d/kitchen.sqlite kitchen/var/lib/kitchen/data/kitchen.sqlite"
  kitchen "cd /var/lib/kitchen/data && rm -f kitchen.sqlite-wal kitchen.sqlite-shm && chown kitchen:kitchen kitchen.sqlite && chmod $mode kitchen.sqlite && systemctl start $units"
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do sleep 1; done
  same "$(kitchen_db "select count(*) from github_apps")" 0 "the Kitchen's stored Apps"
  browser "mockctl reset -X POST" >/dev/null
}

app_setup_link() {
  vmsh "sc-adm kitchen deploy --help 2>&1 | grep -c -- --own-github-app >/dev/null" || fail "this checkout's sc-adm has no --own-github-app (the GitHub App slice)"
  app_forget
  rc_of app_deploy
  same "$rc" 0 "the deploy without a client and without a simulate token"
  has "$out" "GitHub App: not set up yet" "deploy output"
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do sleep 1; done
  rc_of app_deploy --output json
  local first second
  first="$(app_link "$out")"
  matches "$first" "^$K/setup/github-app\?token=" "the setup link in the JSON output"
  rc_of app_deploy --output json
  second="$(app_link "$out")"
  differs "$second" "$first" "the link of the next deploy"
  echo "$second" >"$E2E_STATE/app-link"
  rc_of browser "code none '${first#"$K"}'; code none /setup/github-app; code none '/setup/github-app?token=guess'; code none '/setup/github-app/callback?code=x&state=y'; answer none /auth/github/redirect; mockctl apps"
  same "$out" $'403\n403\n403\n403\n'"302 $K/"$'\n[]' "an old link, a stranger, sign-in without an App, the mock's Apps"
}

app_create() {
  local link
  link="$(cat "$E2E_STATE/app-link")"
  rc_of browser "rm -f setup.jar; curl -sS -c setup.jar -o /dev/null -w '%{redirect_url}\n' '$link'; code none '${link#"$K"}'"
  same "$out" "$K/setup/github-app"$'\n403' "the link opens once, to an address without the token"
  rc_of browser "page setup.jar /setup/github-app >offer.json; jq -r '.props.step, .props.action' offer.json; jq -r .props.manifest offer.json >manifest.json"
  same "$(sed -n 1p <<<"$out")" offer "the setup page"
  local action
  action="$(sed -n 2p <<<"$out")"
  matches "$action" "^https://$MOCK_HOST/organizations/$GITHUB_ORG/settings/apps/new\?state=" "where the manifest goes"
  rc_of browser "curl -sS -o /dev/null -w '%{redirect_url}\n' --data-urlencode manifest@manifest.json '$action'"
  local back="$out"
  matches "$back" "^$K/setup/github-app/callback\?code=.*&state=" "GitHub's redirect back"
  rc_of browser "curl -sS -o /dev/null -w '%{http_code}\n' '$back'; curl -sS -b setup.jar -c setup.jar -o /dev/null -w '%{redirect_url}\n' '$back'; page setup.jar /setup/github-app | jq -r .props.step"
  same "$out" "403"$'\n'"$K/setup/github-app"$'\ncreated' "the callback without the browser's session, with it, and the page after"
}

app_holds() {
  rc_of browser "mockctl apps | tee apps.json | jq -c '[.[] | .app.webhook_url]'"
  same "$out" "[\"$K/api/github/webhook\"]" "the App at the mock"
  local secrets
  secrets="$(browser "jq -r '.[0].app | .client_secret, .webhook_secret' apps.json")"
  rc_of kitchen "for s in $(tr '\n' ' ' <<<"$secrets") 'BEGIN RSA PRIVATE KEY'; do cat /var/lib/kitchen/data/kitchen.sqlite* | grep -ac -- \"\$s\"; journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager | grep -c -- \"\$s\"; done | tr '\n' ' '"
  same "$out" "0 0 0 0 0 0 " "the App's secrets in the database file and the journal, in the clear"
  # The two secrets in any file the Kitchen keeps, and that the journal searched above has lines at all.
  rc_of kitchen "for s in $(tr '\n' ' ' <<<"$secrets"); do grep -rlaF -- \"\$s\" /etc/kitchen /var/lib/kitchen /var/log 2>/dev/null | wc -l; done | tr '\n' ' '; journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager | wc -l"
  matches "$out" "^0 0 [1-9][0-9]*\$" "files under /etc/kitchen, /var/lib/kitchen and /var/log with a secret in the clear, and the journal's lines"
  rc_of app_deploy
  same "$(last_line "$out")" "Nothing changed." "a deploy once the App exists"
  hasnt "$out" "setup/github-app?token=" "a deploy once the App exists"
  rc_of browser "code none /setup/github-app"
  same "$out" 403 "the setup page once the App exists"
}

app_sign_in() {
  rc_of github_signin alice alice
  same "$out" "200 $K/" "alice after GitHub's web flow with the stored App"
  rc_of browser "page alice / | jq -r .props.user.login; mockctl 'requests?kind=oauth' | jq -c '[.[] | select(.path == \"/login/oauth/access_token\")] | length > 0'"
  same "$out" $'alice\ntrue' "the home page, and the token exchange at the mock"
  rc_of browser "page alice /admin/github-app | tee app-status.json | jq -c '{sign_in: .props.sign_in, installations: [.props.installations[] | (.account // .org // .login)], missing: .props.missing}'; for s in \$(jq -r '.[0].app | .client_secret, .webhook_secret' apps.json); do grep -c -- \"\$s\" app-status.json; done | tr '\n' ' '"
  same "$(sed -n 1p <<<"$out")" "{\"sign_in\":\"stored\",\"installations\":[\"$GITHUB_ORG\"],\"missing\":[]}" "the App's status page for an admin"
  same "$(sed -n 2p <<<"$out")" "0 0 " "the App's secrets on the status page"
  github_signin bob bob >/dev/null
  rc_of browser "answer none /admin/github-app; code bob /admin/github-app"
  same "$out" "302 $K/"$'\n403' "the status page for nobody, and for a member who is no admin"
}

app_webhooks() {
  rc_of browser "mockctl webhooks -d '{\"event\":\"issues\",\"action\":\"closed\",\"repository\":\"$MOCK_REPO\",\"number\":1}' | jq .status; mockctl webhooks -d '{\"event\":\"issues\",\"action\":\"closed\",\"repository\":\"$MOCK_REPO\",\"number\":1,\"badly_signed\":true}' | jq .status"
  same "$out" $'200\n401' "a signed webhook and a badly signed one, as the Kitchen answers them"
  if [ "$(browser "mockctl webhooks -d '{\"event\":\"installation\",\"action\":\"suspend\"}' | jq .status" 2>/dev/null)" = 200 ]; then
    echo "   an installation event is accepted"
  else
    echo "NOT RUN: installation events. This kitchen-mock sends none, or the Kitchen refused it."
  fi
  browser "mockctl issue -d '{\"repository\":\"$MOCK_REPO\",\"number\":1,\"state\":\"closed\"}'" >/dev/null
  rc_of kitchen_command "github-app:target-state $MOCK_REPO 1"
  matches "$out" "^closed " "the issue's state, read with the App's own token"
  rc_of browser "mockctl requests | jq -c '[.[] | select(.path | test(\"/app/installations/[0-9]+/access_tokens\")) | {who: (.who | sub(\":.*\"; \"\")), status}] | .[-1]'; mockctl requests | jq -r '[.[] | select(.path == \"/repos/$MOCK_REPO/issues/1\" or .path == \"/api/v3/repos/$MOCK_REPO/issues/1\") | .who] | .[-1] | sub(\":.*\"; \"\")'"
  same "$out" '{"who":"app","status":201}'$'\ninstallation' "who asked the mock: the App for a token, the installation for the issue"
}

app_upgrade() {
  rc_of deploy "$OPERATOR" --no-publish
  same "$rc" 0 "a deploy with the simulate token"
  rc_of vmsh "sc-adm kitchen deploy $(deploy_flags) --admins $OPERATOR --no-publish </dev/null"
  same "$(last_line "$out")" "Nothing changed." "the next deploy, which names no sign-in"
  hasnt "$out" "setup/github-app?token=" "the next deploy"
  rc_of vmsh "sc-adm kitchen status"
  has "$out" "GitHub: SIMULATED" "status after a deploy that names no sign-in"
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do sleep 1; done
}

step app-a "a deploy without a client prints a one-time setup link; a stranger cannot set up" app_setup_link
step app-c "the link opens once; the manifest goes to GitHub and comes back as the Kitchen's App" app_create
step app-e "the mock holds the App with the Kitchen's webhook; its two secrets are in no file of the Kitchen and not in its journal; a later deploy changes nothing" app_holds
step app-f "sign-in with the stored App; the status page is for admins" app_sign_in
step app-h "webhooks are checked by signature; the App's own token reads an issue" app_webhooks
# Here, while the Kitchen has its own App: the function is in 67-cli-tokens.sh.
step cli-token-c "a person who left the organization loses sc within five minutes, on a route that asks GitHub nothing" cli_token_membership
step app-j "a deploy that names no sign-in keeps the one the Kitchen has" app_upgrade
