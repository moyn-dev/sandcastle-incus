# Against kitchen-mock, from the client: `sc kitchen status`, `sc kitchen sign-in` and `sc kitchen github-app` (#302,
# slice 9), as docs/e2e-sc2.md 33i has it. alice is a Kitchen admin; bob is a member who is not. The client helpers
# are in 63-cli-setup.sh.
# shellcheck shell=bash
# shellcheck disable=SC2154 # out comes from rc_of in lib.sh, cli_token from 63-cli-setup.sh

cli_status_me() {
  cli_as alice
  rc_of cli_sc status alice "kitchen status --json"
  has "$out" "rc=0" "sc kitchen status as alice"
  same "$(cli_stdout "$out" | jq -c '{login, kitchen_admin, github}')" '{"login":"alice","kitchen_admin":true,"github":"ready"}' "who sc is signed in as"
  local version
  version="$(cli_stdout "$out" | jq -r .version)"
  github_signin alice alice >/dev/null
  rc_of browser "page alice / | jq -r .props.user.login; curl -sS $K/healthz | jq -r .version"
  same "$out" "alice"$'\n'"$version" "the page's signed-in login, and the Kitchen's version"
}
step cli-status-a "sc kitchen status names the person the page names, and the Kitchen's version" cli_status_me

cli_status_sign_in() {
  kitchen_mode mock
  rc_of cli_sc sign-in alice "kitchen sign-in"
  has "$out" "rc=0" "sc kitchen sign-in with a token whose grant is at hand"
  has "$out" "Already signed in to the Kitchen as alice." "sc kitchen sign-in"
  same "$(grep -cE '[A-Z0-9]{4}-[A-Z0-9]{4}' <<<"$out" || true)" 0 "codes sc showed: none, so no browser trip"
  cli_as alice
  rc_of cli_sc sign-in-new alice "kitchen sign-in"
  has "$out" "rc=0" "sc kitchen sign-in without a token"
  has "$out" "Signed in to the Kitchen as alice." "the browser sign-in"
  rc_of client "jq -r .login $cli_token"
  same "$out" alice "the token sc keeps"
  echo "NOT RUN: a renewal of a grant that is gone. The client cannot take a grant away; go test ./internal/cli -run KitchenSignIn covers it."
}
step cli-status-b "sc kitchen sign-in leaves a good sign-in alone, and signs in through the browser without one" cli_status_sign_in

cli_status_github_app() {
  kitchen_mode mock
  rc_of cli_sc github-app alice "kitchen github-app --json"
  has "$out" "rc=0" "sc kitchen github-app as alice"
  local api
  api="$(cli_stdout "$out")"
  same "$(jq -r .setup_url <<<"$api")" "$K/setup/github-app?replace=true" "the setup link"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /admin/github-app | jq -cS '.props | {sign_in, org, app, installations, missing, webhook_url}'"
  same "$out" "$(jq -cS '{sign_in, org, app, installations, missing, webhook_url}' <<<"$api")" "the page's props and sc's answer"

  cli_as bob
  rc_of cli_sc github-app-bob bob "kitchen github-app"
  has "$out" "rc=1" "sc kitchen github-app as bob"
  has "$out" "the GitHub App status is for Kitchen admins" "sc's refusal"
  github_signin bob bob >/dev/null
  rc_of browser "code bob /admin/github-app"
  same "$out" 403 "the page for bob"
  cli_as alice
}
step cli-status-c "sc kitchen github-app shows an admin what the page shows, and refuses bob as the page does" cli_status_github_app
