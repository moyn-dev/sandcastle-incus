# Against kitchen-mock, from the client: `sc kitchen token list` and `revoke`, and a CLI token that ends with its
# person's membership of the organization (#314), as docs/e2e-sc2.md 33j has it. alice is a Kitchen admin; bob is a
# member who is not. The client helpers are in 63-cli-setup.sh.
#
# cli-token-a and cli-token-b run with the client the deploy registered by hand, as the other `sc kitchen` steps
# do. Such a Kitchen has nothing to ask GitHub with about a person who is not there, so the five minutes of the
# membership check are proved in cli-token-c, which 70-github-app.sh registers while the Kitchen has its own App.
# shellcheck shell=bash
# shellcheck disable=SC2154 # out comes from rc_of in lib.sh, cli_token from 63-cli-setup.sh

# cli_bearer <token> <path>: the status the Kitchen answers a CLI token with, asked from the client.
cli_bearer() { client "curl -sS -o /dev/null -w '%{http_code}' -H 'Accept: application/json' -H 'Authorization: Bearer $1' $K$2"; }
cli_tokens_of() { kitchen_db "select count(*) from cli_tokens t join users u on u.id = t.user_id where u.login = '$1'"; }

cli_token_list() {
  cli_as alice
  rc_of cli_sc token-list alice "kitchen token list --json"
  has "$out" "rc=0" "sc kitchen token list as alice"
  local api held
  api="$(cli_stdout "$out")"
  same "$(jq -c '[.tokens[] | select(.current) | {login, current}]' <<<"$api")" '[{"login":"alice","current":true}]' "the token this sc holds, marked"
  same "$(jq '.tokens | length' <<<"$api")" "$(cli_tokens_of alice)" "alice's tokens in sc's list and in the Kitchen's table"
  held="$(client "jq -r .token $cli_token")"
  hasnt "$out" "$held" "the list, which names ids and no value"
  rc_of client "sc kitchen token list"
  has "$out" "this sc" "the text list"
  hasnt "$out" "$held" "the text list"
  rc_of client "sc kitchen token revoke $(jq -r '.tokens[] | select(.current) | .id' <<<"$api") --yes"
  same "$rc" 1 "revoking the token sc holds"
  has "$out" "sc kitchen sign-out" "the refusal"
  rc_of client "sc kitchen token revoke 1 </dev/null"
  has "$out" "refusing to revoke without --yes" "a revoke without a terminal and without --yes"
}
step cli-token-a "sc kitchen token list names the person's tokens by id and marks the one sc holds; no value is printed" cli_token_list

cli_token_cut_off() {
  cli_as bob
  rc_of cli_sc token-bob bob "kitchen status --json"
  has "$out" "rc=0" "bob signs in with sc"
  rc_of client "sc kitchen token revoke --login alice --yes; sc kitchen token list --all"
  has "$out" "Only a Kitchen admin may see or revoke another person's CLI tokens." "bob, who is no Kitchen admin"
  local bobs
  bobs="$(client "jq -r .token $cli_token")"
  # bob's sc keeps its token at the Kitchen: only the client's copy goes, so alice can sign in beside it.
  client "rm -f $cli_token"
  rc_of cli_sc token-cut alice "kitchen token revoke --login bob --yes"
  has "$out" "rc=0" "alice cuts bob off"
  has "$out" "CLI token(s) of bob" "what was revoked"
  has "$out" "This does not keep bob out" "the sentence that says so"
  rc_of cli_bearer "$bobs" /api/cli/me
  same "$out" 401 "bob's token after the cut-off"
  same "$(cli_tokens_of bob)" 0 "bob's tokens in the Kitchen's table"
  cli_as bob
  rc_of cli_sc token-again bob "kitchen status --json"
  has "$out" "rc=0" "bob, still a member, signs in again"
  cli_as alice
}
step cli-token-b "a Kitchen admin revokes every CLI token of a person at once, a person who is none cannot, and the person signs in again" cli_token_cut_off

# With the Kitchen's own App (70-github-app.sh registers this step between app-h and app-j): the Kitchen asks
# GitHub about bob with its installation token, five minutes after the last answer at the latest.
cli_token_membership() {
  cli_setup
  client "sc kitchen sign-out >/dev/null 2>&1 || true; rm -f $cli_token"
  rc_of cli_sc token-member bob "kitchen status --json"
  has "$out" "rc=0" "bob signs in with sc while he is a member"
  local bobs
  bobs="$(client "jq -r .token $cli_token")"
  browser "mockctl membership -d '{\"login\":\"bob\",\"member\":false}'" >/dev/null
  rc_of cli_bearer "$bobs" /api/cli/me
  same "$out" 200 "bob's token right after he left: the last answer counts for five minutes"
  echo "   waiting five minutes for the answer to age"
  sleep 310
  rc_of cli_bearer "$bobs" /api/cli/boxes
  same "$out" 401 "a route that asks GitHub nothing, for a person who left"
  same "$(cli_tokens_of bob)" 0 "bob's tokens in the Kitchen's table"
  rc_of browser "mockctl requests | jq -r '[.[] | select(.path | test(\"/orgs/$GITHUB_ORG/memberships/bob\$\")) | .who | sub(\":.*\"; \"\")] | .[-1]'"
  same "$out" installation "who asked the mock about bob"
  rc_of github_signin bob bob
  matches "$out" "^403 " "bob's sign-in after he left"
  browser "mockctl membership -d '{\"login\":\"bob\",\"member\":true}'" >/dev/null
  client "rm -f $cli_token"
}
