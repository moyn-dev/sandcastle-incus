# What every step that runs `sc` against the Kitchen from the client starts from (#268, #302): the client reaches
# the Kitchen by its URL, runs sc in the background, and a person types the code sc shows into the Kitchen's page.
# This file registers no step. 62-connect-target.sh and the 64 to 68 steps of the `sc box` and `sc kitchen`
# commands use it; docs/e2e-sc2.md Phase 33 says what each of them proves.
# shellcheck shell=bash

cli_jobs() { kitchen_db "$1" 9>/dev/null; }
# Where sc keeps its Kitchen token, per remote. The client has one remote.
# shellcheck disable=SC2088 # the client's shell expands it, not this one
cli_token='~/.config/sandcastle/*/kitchen-token.json'

# The client ran `sc login --skip-setup`, so it has no tenant DNS and no Tenant CA. `sc` reaches the Kitchen by
# its URL, so the client gets the two things a login's setup would have given it for that one name.
cli_setup() {
  vmsh "sc --help 2>&1 | grep -c kitchen >/dev/null || sc kitchen --help >/dev/null 2>&1" || fail "this checkout's sc has no Kitchen commands (the connect-target slice)"
  local ip
  ip="$(vmsh "incus list --project $KT_SERVICES kitchen -f csv -c 4 | cut -d' ' -f1")"
  vmsh "incus exec --project $KT_SERVICES kitchen -- cat /usr/local/share/ca-certificates/sandcastle-tenant.crt | incus exec client -- tee /usr/local/share/ca-certificates/sandcastle-tenant-$TENANT.crt >/dev/null
    incus exec client -- sh -c 'update-ca-certificates >/dev/null 2>&1; sed -i \"/ $KITCHEN_HOST\$/d\" /etc/hosts; echo \"$ip $KITCHEN_HOST\" >>/etc/hosts'"
  rc_of client "curl -sS -o /dev/null -w '%{http_code}' $K/healthz"
  same "$out" 200 "the Kitchen from the client, by its URL"
}

# cli_start <name> <sc arguments>: run sc on the client in the background, its output in cli-<name>.{out,err,rc}. An sc a failed step left waiting is ended first, and its shell given time to write its exit code, so that code is removed with the old files.
cli_start() { client "pkill -x sc && sleep 2; rm -f cli-$1.*; setsid sh -c 'sc $2 >cli-$1.out 2>cli-$1.err; echo \$? >cli-$1.rc' </dev/null >/dev/null 2>&1 &"; }
# cli_approve <name> [person]: the person, alice unless named, types the newest code sc shows into the Kitchen's page.
cli_approve() {
  local code="" n=0 person="${2:-alice}"
  until [ -n "$code" ]; do
    code="$(client "grep -oE '[A-Z0-9]{4}-[A-Z0-9]{4}' cli-$1.err | tail -n 1 || true")"
    n=$((n + 1))
    [ "$n" -lt 30 ] || fail "sc showed no code: $(client "cat cli-$1.err")"
    sleep 1
  done
  github_signin "$person" "$person" >/dev/null
  browser "post $person /cli -d code=$code"
}
cli_wait() { # <name> [seconds]
  local n=0
  until client "test -f cli-$1.rc"; do
    n=$((n + 1))
    [ "$n" -lt "${2:-400}" ] || fail "sc did not end: $(client "tail -n 5 cli-$1.err")"
    sleep 1
  done
  client "echo \"rc=\$(cat cli-$1.rc)\"; echo '--- stdout'; cat cli-$1.out; echo '--- stderr'; cat cli-$1.err"
}

# cli_sc <name> <person> <sc arguments>: run sc to its end as cli_start does, and have the person type each code
# sc asks for on the way: the sign-in on first use, and a renewal of the GitHub grant. It prints what cli_wait
# prints, so `rc_of cli_sc list alice "box list --json"` leaves rc=…, stdout and stderr in $out.
cli_sc() {
  local name="$1" person="$2" typed=0 shown n=0
  cli_start "$name" "$3"
  until client "test -f cli-$name.rc" 9>/dev/null; do
    shown="$(client "grep -cE '[A-Z0-9]{4}-[A-Z0-9]{4}' cli-$name.err || true" 9>/dev/null)"
    if [ "${shown:-0}" -gt "$typed" ]; then
      cli_approve "$name" "$person" >/dev/null
      typed="$shown"
    fi
    n=$((n + 1))
    [ "$n" -lt 400 ] || fail "sc did not end: $(client "tail -n 5 cli-$name.err")"
    sleep 1
  done
  cli_wait "$name"
}

# cli_stdout: what sc wrote to stdout, out of what cli_wait and cli_sc print.
cli_stdout() { sed -n '/^--- stdout/,/^--- stderr/p' <<<"$1" | sed '1d;$d'; }

# cli_as <person>: the next sc on the client signs in as that person. sc holds one Kitchen token per remote, so the
# token of whoever ran before is revoked and forgotten first.
cli_as() {
  kitchen_mode mock
  cli_setup
  client "sc kitchen sign-out >/dev/null 2>&1 || true; rm -f $cli_token"
}
