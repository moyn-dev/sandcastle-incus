#!/usr/bin/env bash
# e2e Phase 27: a Box's own HTTPS hostname (#260), against Let's Encrypt staging. The protocol is docs/e2e-sc2.md,
# Phase 27. Run it after a Kitchen deployed with --launch-domain launched the Box $KITCHEN_E2E_BOX.
#
#   27c  the Box carries its Machine Public Hostname <box>.<launch domain> in `sc ls --json`
#   27d  the Launch Project routes through the tenant sidecar, and public DNS answers an address for the name
#   27e  the sidecar serves the Launch Project's staging certificate for it
#   27f  T3 answers at https://<box>.<launch domain>, the Box's default port (KITCHEN_E2E_T3=1: the Launch got
#        past phase 4)
#   27g  a port from 8000 to 8999, which the Box opened, answers at https://<port>-<box>.<launch domain>; a port it
#        did not open does not (KITCHEN_E2E_T3=1)
#
# SKIPPED (exit 0, "SKIP:") without SANDCASTLE_E2E_CLOUDFLARE_TOKEN and SANDCASTLE_E2E_PUBLIC_DNS_ZONE, the gate of
# Phase 12, or without SANDCASTLE_E2E=1. Never a failure.
#
# Env:
#   SANDCASTLE_E2E_REMOTE       the test install's sc remote, with the e2e mark (scripts/e2e-target.sh)  [required]
#   KITCHEN_E2E_LAUNCH_DOMAIN   the --launch-domain the Kitchen was deployed with, under the test zone   [required]
#   KITCHEN_E2E_PROJECT         the Launch Project as `sc` names it, <project> in the current tenant (default boxes)
#   KITCHEN_E2E_BOX             the Box (default e2e-kitchen-kitchen-7, the Box of Phase 19)
#   KITCHEN_E2E_T3=1            the Box's Launch ended done, so T3 runs and its ports are open
#   SANDCASTLE_E2E_SANDCASTLE_BIN, SANDCASTLE_E2E_PDZ_RESOLVER, SANDCASTLE_E2E_PDZ_DNS_TIMEOUT,
#   SANDCASTLE_E2E_PDZ_CERT_TIMEOUT   as for Phase 12 (scripts/e2e-pdz.sh)
set -euo pipefail

if [[ -z "${SANDCASTLE_E2E_CLOUDFLARE_TOKEN:-}" || -z "${SANDCASTLE_E2E_PUBLIC_DNS_ZONE:-}" ]]; then
  echo "SKIP: e2e Phase 27 (a Box's HTTPS hostname) needs SANDCASTLE_E2E_CLOUDFLARE_TOKEN and SANDCASTLE_E2E_PUBLIC_DNS_ZONE"
  exit 0
fi
if [[ "${SANDCASTLE_E2E:-}" != "1" ]]; then
  echo "SKIP: e2e Phase 27 (a Box's HTTPS hostname): zone and token present; set SANDCASTLE_E2E=1 to run it"
  exit 0
fi
[[ -n "${KITCHEN_E2E_LAUNCH_DOMAIN:-}" ]] || { echo "error: set KITCHEN_E2E_LAUNCH_DOMAIN to the --launch-domain of the Kitchen" >&2; exit 2; }
DOMAIN="$(printf %s "$KITCHEN_E2E_LAUNCH_DOMAIN" | tr '[:upper:]' '[:lower:]' | sed 's/\.$//')"
PROJECT="${KITCHEN_E2E_PROJECT:-boxes}"
BOX="${KITCHEN_E2E_BOX:-e2e-kitchen-kitchen-7}"
HOST="$BOX.$DOMAIN"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/e2e-target.sh
. "$REPO_ROOT/scripts/e2e-target.sh"
e2e_require_test_remote "e2e Phase 27"
BIN="${SANDCASTLE_E2E_SANDCASTLE_BIN:-}"
if [[ -z "$BIN" ]]; then
  if [[ -x "$REPO_ROOT/bin/sc" ]]; then BIN="$REPO_ROOT/bin/sc"; else BIN="$(command -v sc || true)"; fi
fi
[[ -n "$BIN" && -x "$BIN" ]] || { echo "error: no sandcastle binary (set SANDCASTLE_E2E_SANDCASTLE_BIN or make build)" >&2; exit 2; }
for tool in dig openssl curl jq; do
  command -v "$tool" >/dev/null || { echo "error: $tool is required on PATH" >&2; exit 2; }
done
e2e_check_target "e2e Phase 27" "$BIN"
sc() { "$BIN" "$@"; }

RESOLVER="${SANDCASTLE_E2E_PDZ_RESOLVER:-1.1.1.1}"
DNS_TIMEOUT="${SANDCASTLE_E2E_PDZ_DNS_TIMEOUT:-180}"
CERT_TIMEOUT="${SANDCASTLE_E2E_PDZ_CERT_TIMEOUT:-600}"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }
wait_for() { # wait_for <seconds> <what> <command…>
  local timeout="$1" what="$2" start
  shift 2
  start=$(date +%s)
  while ! "$@"; do
    (( $(date +%s) - start < timeout )) || fail "timed out after ${timeout}s waiting for $what"
    sleep 5
  done
}

box_json() { sc ls "$PROJECT:$BOX" --json | jq -c --arg m "$BOX" '.machines[] | select(.name==$m)'; }
# served_cert <name> <ip>: the certificate served for <name> at <ip>, as text.
served_cert() { openssl s_client -connect "$2:443" -servername "$1" </dev/null 2>/dev/null | openssl x509 -noout -issuer -ext subjectAltName 2>/dev/null; }
https_code() { curl -sk -o /dev/null -w '%{http_code}' -m 10 --resolve "$1:443:$EDGE" "https://$1/" || true; }

echo "Phase 27: the Box $PROJECT:$BOX at https://$HOST (Let's Encrypt staging)"

step "27c the Box carries its hostname"
record="$(box_json)"
[[ -n "$record" ]] || fail "sc ls lists no $BOX in $PROJECT"
IP="$(jq -r '.privateIP // empty' <<<"$record")"
[[ -n "$IP" ]] || fail "$BOX has no private address"
jq -e --arg h "$HOST" '.publicHostnames | index($h)' <<<"$record" >/dev/null || fail "$BOX does not carry $HOST: $record"
pass "$BOX carries $HOST, private address $IP"

step "27d sidecar routing and public DNS"
routing="$(sc project routing "$PROJECT" --json | jq -r .routing)"
[[ "$routing" == sidecar || "$routing" == sidecar-only ]] || fail "the Launch Project routes $routing; kitchen deploy --launch-domain sets sidecar"
wait_for "$DNS_TIMEOUT" "an A record for $HOST at $RESOLVER" bash -c "[[ -n \"\$(dig +short A '$HOST' '@$RESOLVER')\" ]]"
EDGE="$(dig +short A "$HOST" "@$RESOLVER" | tail -1)"
[[ "$EDGE" != "$IP" ]] || fail "$HOST resolves to the Box's own address $IP, not the sidecar's"
pass "the Launch Project routes $routing; $HOST resolves to the sidecar, $EDGE"

step "27e the Launch Project's certificate"
# The certificate is read whole before matching: a grep -q that exits early kills the writer with SIGPIPE,
# and pipefail would count that as a failed match (#373).
project_cert() { local cert; cert=$(served_cert "$HOST" "$EDGE"); grep -q "DNS:\*\.$DOMAIN" <<<"$cert"; }
wait_for "$CERT_TIMEOUT" "the certificate for *.$DOMAIN on $HOST" project_cert
cert=$(served_cert "$HOST" "$EDGE")
grep -q STAGING <<<"$cert" || fail "the certificate for $HOST is not from Let's Encrypt staging"
pass "$HOST is served with the staging certificate for *.$DOMAIN"

if [[ "${KITCHEN_E2E_T3:-}" != "1" ]]; then
  echo "SKIP: 27f and 27g need a Box whose Launch ended done (KITCHEN_E2E_T3=1); with simulated GitHub it stops in phase 4"
  exit 0
fi

step "27f T3 at the Box's hostname"
code="$(https_code "$HOST")"
[[ "$code" == 200 ]] || fail "https://$HOST answered $code, not T3's 200"
pass "T3 answers at https://$HOST"

step "27g a port the Box opened"
# On loopback: the forwarder passes a request to 127.0.0.1 or ::1, never to the Box's network address.
cleanup() {
  sc connect -q "$PROJECT:$BOX" -- 'pkill -f "http.server 8766" || true' >/dev/null 2>&1 || true
}
trap cleanup EXIT
sc connect -q "$PROJECT:$BOX" -- 'cd /tmp && nohup python3 -m http.server 8766 --bind 127.0.0.1 >/dev/null 2>&1 &' >/dev/null ||
  fail "could not start a server on port 8766 of $BOX"
port_answers() { [[ "$(https_code "8766-$HOST")" == 200 ]]; }
wait_for 60 "https://8766-$HOST to answer" port_answers
code="$(https_code "9766-$HOST")"
[[ "$code" != 200 ]] || fail "https://9766-$HOST answered 200; the Box did not open port 9766"
pass "port 8766 answers at https://8766-$HOST, port 9766 is closed ($code)"
