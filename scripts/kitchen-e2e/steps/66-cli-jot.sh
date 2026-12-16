# Phase 33k. The jot executable and kitchen-mock use matching test identities. The client runs sc against the Kitchen.
# shellcheck shell=bash
# shellcheck disable=SC2154 # rc and out come from rc_of in lib.sh
cli_jot() {
  cli_as alice
  rc_of cli_sc jot-before alice "update-jot-login --status --json"
  has "$out" "rc=0" "alice signs in to the Kitchen"

  local bin
  bin=$(client "mktemp -d")
  client "cat > '$bin/jot' <<'JOT'
#!/bin/sh
case \$1 in
  whoami) test -z \"\${JOT_TEST_SIGNED_OUT:-}\" ;;
  identity) echo '{\"token\":\"example-jot-value-388\",\"identity_id\":\"alice-jot\"}' ;;
  *) exit 1 ;;
esac
JOT
chmod +x '$bin/jot'"
  rc_of client "PATH='$bin':\$PATH sc update-jot-login --expires-in 168h --json"
  same "$rc" 0 "alice saves a jot token"
  hasnt "$out" "example-jot-value-388" "the token in sc output"
  same "$(jq -cS . <<<"$out")" '{"configured":true,"login":"alice"}' "alice's saved login"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /jot | jq -r .props.configured"
  same "$out" true "the Jot page sees the same login"

  cli_as bob
  rc_of cli_sc jot-bob bob "update-jot-login --status --json"
  same "$(cli_stdout "$out" | jq -cS .)" '{"configured":false,"login":"bob"}' "bob has no token"
  rc_of client "PATH='$bin':\$PATH JOT_TEST_SIGNED_OUT=1 sc update-jot-login"
  same "$rc" 1 "bob cannot update without a local jot login"
  has "$out" "jot login" "how to sign in"
  client "rm -f '$bin/jot'; rmdir '$bin'"

  cli_as alice
  rc_of cli_sc jot-after alice "update-jot-login --status --json"
  same "$(cli_stdout "$out" | jq -cS .)" '{"configured":true,"login":"alice"}' "alice's token is still set"
  rc_of cli_sc jot-remove alice "update-jot-login --remove --json"
  same "$(cli_stdout "$out" | jq -cS .)" '{"configured":false,"login":"alice"}' "alice removes the token"
}
step cli-jot-a "sc update-jot-login saves and removes alice's token and refuses bob without a jot login" cli_jot

# Phase 33m. Alice's identity stays linked after cli-jot-a removes the Box token.
cli_mcp() {
  local request='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"whoami"}}'
  rc_of client "curl -fsS -H 'Authorization: Bearer alice-mcp-415' -H 'Content-Type: application/json' --data '$request' '$K/mcp'"
  same "$(jq -r .result.structuredContent.login <<<"$out")" alice "alice can use her separate MCP token"
  rc_of client "curl -sS -H 'Authorization: Bearer bob-mcp-415' -H 'Content-Type: application/json' --data '$request' '$K/mcp'"
  same "$(jq -r .error.code <<<"$out")" -32001 "bob has no jot identity linked to a Kitchen account"
}
step cli-mcp-a "MCP recognizes alice and refuses unlinked bob after cli-jot-a" cli_mcp
