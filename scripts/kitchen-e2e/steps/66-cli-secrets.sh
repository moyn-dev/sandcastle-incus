# Against kitchen-mock, from the client: `sc kitchen secret list, set, unset` (#302, slice 7), as docs/e2e-sc2.md
# 33g has it. alice administers the mock repository, bob reads it. The value goes to sc in a file on the client,
# because cli_sc gives sc no stdin.
# shellcheck shell=bash

CLI_SECRET=E2E_CLI_SECRET
CLI_SECRET_VALUE=e2e-cli-secret-value-0123456789
CLI_SECRET_FILE=cli-secret-value
cli_secrets_page() { # <person>: the page's secrets, as name and setter
  github_signin "$1" "$1" >/dev/null
  browser "page $1 /$MOCK_REPO/secrets | tee cli-secrets.json | jq -c '[(.props.asked + .props.others)[] | select(.value != null) | {name, set_by: .value.set_by}]'; grep -c $CLI_SECRET_VALUE cli-secrets.json || true"
}

cli_secret_set() {
  cli_as alice
  client "umask 077; printf %s $CLI_SECRET_VALUE >$CLI_SECRET_FILE"
  rc_of cli_sc secret-set alice "kitchen secret set $CLI_SECRET --repo $MOCK_REPO --from-file $CLI_SECRET_FILE --json"
  client "rm -f $CLI_SECRET_FILE"
  has "$out" "rc=0" "sc kitchen secret set"
  same "$(cli_stdout "$out" | jq -cS .)" "{\"name\":\"$CLI_SECRET\",\"set\":true}" "its answer"
  hasnt "$out" "$CLI_SECRET_VALUE" "the value in sc's output"
  rc_of cli_secrets_page alice
  has "$out" "{\"name\":\"$CLI_SECRET\",\"set_by\":\"alice\"}" "the secret on the page"
  same "$(tail -n 1 <<<"$out")" 0 "the value on the page"
}
step cli-secret-a "sc kitchen secret set takes the value from a file and the page lists it, without the value" cli_secret_set

cli_secret_list() {
  rc_of cli_sc secret-list alice "kitchen secret list --repo $MOCK_REPO --json"
  has "$out" "rc=0" "sc kitchen secret list"
  same "$(cli_stdout "$out" | jq -c ".others[] | select(.name == \"$CLI_SECRET\") | {set_by: .value.set_by, keys: (.value | keys)}")" '{"set_by":"alice","keys":["set_at","set_by"]}' "the secret in the list"
  hasnt "$out" "$CLI_SECRET_VALUE" "the value in sc's output"
}
step cli-secret-b "sc kitchen secret list shows who set the secret and never its value" cli_secret_list

cli_secret_unset() {
  rc_of cli_sc secret-unset alice "kitchen secret unset $CLI_SECRET --repo $MOCK_REPO"
  has "$out" "rc=1" "sc kitchen secret unset without --yes and without a terminal"
  has "$out" "without --yes" "its refusal"
  rc_of cli_secrets_page alice
  has "$out" "\"name\":\"$CLI_SECRET\"" "the secret on the page after the refusal"
  rc_of cli_sc secret-unset alice "kitchen secret unset $CLI_SECRET --repo $MOCK_REPO --yes --json"
  has "$out" "rc=0" "sc kitchen secret unset --yes"
  same "$(cli_stdout "$out" | jq -cS .)" "{\"had_value\":true,\"name\":\"$CLI_SECRET\"}" "its answer"
  rc_of cli_secrets_page alice
  hasnt "$out" "\"name\":\"$CLI_SECRET\"" "the secret on the page after unset"
}
step cli-secret-c "sc kitchen secret unset asks first, and with --yes removes the value from the page" cli_secret_unset

# kitchen-mock renames the repository and keeps its id, as GitHub does (#325). The mock answers the old name with
# a 404, where GitHub redirects.
cli_secret_rename() {
  local renamed="${MOCK_REPO%/*}/gadgets" listed
  listed=".others[] | select(.name == \"$CLI_SECRET\") | .value.set_by"
  cli_as alice
  client "umask 077; printf %s $CLI_SECRET_VALUE >$CLI_SECRET_FILE"
  rc_of cli_sc secret-rename-set alice "kitchen secret set $CLI_SECRET --repo $MOCK_REPO --from-file $CLI_SECRET_FILE --json"
  client "rm -f $CLI_SECRET_FILE"
  has "$out" "rc=0" "sc kitchen secret set"
  rc_of browser "mockctl rename -d '{\"repository\": \"$MOCK_REPO\", \"name\": \"gadgets\"}' | jq -r .repository"
  same "$out" "$renamed" "the mock's rename"
  rc_of cli_sc secret-rename-new alice "kitchen secret list --repo $renamed --json"
  local new_name="$out"
  rc_of cli_sc secret-rename-old alice "kitchen secret list --repo $MOCK_REPO --json"
  local old_name="$out"
  # The name goes back before anything is compared, so a failure here leaves the mock as the later steps need it.
  rc_of browser "mockctl rename -d '{\"repository\": \"$renamed\", \"name\": \"${MOCK_REPO#*/}\"}' | jq -r .repository"
  same "$out" "$MOCK_REPO" "the mock's rename back"
  has "$new_name" "rc=0" "sc kitchen secret list under the new name"
  same "$(cli_stdout "$new_name" | jq -r ".repository, ($listed)")" "$renamed"$'\nalice' "the renamed repository and who set its secret"
  has "$old_name" "rc=1" "sc kitchen secret list under the old name"
  has "$old_name" "404" "the Kitchen's answer for the old name"
  rc_of cli_sc secret-rename-back alice "kitchen secret list --repo $MOCK_REPO --json"
  same "$(cli_stdout "$out" | jq -r "$listed")" alice "the secret after the name is back"
  rc_of cli_sc secret-rename-unset alice "kitchen secret unset $CLI_SECRET --repo $MOCK_REPO --yes --json"
  same "$(cli_stdout "$out" | jq -cS .)" "{\"had_value\":true,\"name\":\"$CLI_SECRET\"}" "sc kitchen secret unset"
}
step cli-secret-e "a renamed repository keeps its secrets, for sc as for the page" cli_secret_rename

cli_secret_bob() {
  cli_as bob
  rc_of cli_sc secret-bob bob "kitchen secret list --repo $MOCK_REPO"
  has "$out" "rc=1" "sc kitchen secret list as bob"
  has "$out" "403" "the Kitchen's answer to bob"
  has "$out" "Only an admin of $MOCK_REPO on GitHub may set its secrets." "its words"
  github_signin bob bob >/dev/null
  rc_of browser "code bob /$MOCK_REPO/secrets"
  same "$out" 403 "the secrets page for bob"
}
step cli-secret-d "bob, who reads and does not administer the repository, is refused by sc and by the page alike" cli_secret_bob
