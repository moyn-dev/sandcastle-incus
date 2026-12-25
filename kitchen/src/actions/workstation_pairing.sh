# The Kitchen sends this script to a running Box on stdin with bash -s, after the lines label=...
# and scopes=(...). It makes one pairing code at those scopes and prints one JSON line: T3's id,
# scopes and code, and the pairing's createdAt and expiresAt as T3 lists them, in the Box's clock.
# Nothing is matched by label. A pairing whose window cannot be read is revoked again.
[ -r "$HOME/.kitchen-setup/shell.sh" ] && . "$HOME/.kitchen-setup/shell.sh"
set -eo pipefail
{
  created=$(t3 auth pairing create --ttl 2m --label "$label" "${scopes[@]}" --json)
  id=$(jq -er '.id' <<<"$created")
  window=$(t3 auth pairing list --json | jq -ce --arg id "$id" 'map(select(.id == $id))[0] | {createdAt, expiresAt}') || {
    t3 auth pairing revoke "$id" >/dev/null 2>&1 || true
    exit 1
  }
  jq -ce --argjson window "$window" '{id, scopes, credential, createdAt: $window.createdAt, expiresAt: $window.expiresAt}' <<<"$created"
} </dev/null 2>/dev/null
