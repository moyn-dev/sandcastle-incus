# The Kitchen sends this script to a running Box on stdin with bash -s, after the lines
# revoke_pairings=... and revoke_sessions=... (ids T3 gave, checked by the Kitchen). It revokes
# them, then prints the Box's clock and T3's sessions and pairings, raw: no label is left out.
[ -r "$HOME/.kitchen-setup/shell.sh" ] && . "$HOME/.kitchen-setup/shell.sh"
set -eo pipefail
{
  for id in $revoke_pairings; do t3 auth pairing revoke "$id" >/dev/null 2>&1 || true; done
  for id in $revoke_sessions; do t3 auth session revoke "$id" >/dev/null 2>&1 || true; done
  now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
  sessions=$(t3 auth session list --json | jq -ce 'map({sessionId, issuedAt, scopes})')
  pairings=$(t3 auth pairing list --json | jq -ce 'map(.id)')
  printf 'Now: %s\nSessions: %s\nPairings: %s\n' "$now" "$sessions" "$pairings"
} </dev/null 2>/dev/null
