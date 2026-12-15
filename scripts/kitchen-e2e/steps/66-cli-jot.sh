# Phase 33k. Only the local jot executable is a stand-in. The client runs sc against the Kitchen.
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
