#!/usr/bin/env bash
# Runs on the box. The box's GitHub token, renewed when it is about to expire (docs/service.md, "Renewing the token").
#   github-token.sh get     print the token; renew it first when it expires within 10 minutes. box/bin/gh calls this
#   github-token.sh renew   renew it now
#
# Reads ~/.kitchen-setup/env (GH_TOKEN) and ~/.kitchen-setup/github-refresh (GH_TOKEN, GH_REFRESH_TOKEN,
# GH_REFRESH_URL, GH_TOKEN_EXPIRES_AT), both written by `kitchen-setup launch`. A box launched without a refresh
# token has no github-refresh: `get` prints the token as handed over, `renew` is an error.
#
# github-refresh is the record: a renewal replaces it in one rename, then copies its token into env for new
# shells. `get` repairs an env that a crash left behind.
#
# A renewal ends the old token at GitHub at once, so `get` renews late, never early: a process that read
# $GH_TOKEN before the renewal holds a dead token afterwards.
set -euo pipefail

home=$HOME/.kitchen-setup
margin=600
die() { echo "kitchen-setup: $*" >&2; exit 1; }

load() {
  GH_TOKEN='' GH_REFRESH_TOKEN='' GH_REFRESH_URL='' GH_TOKEN_EXPIRES_AT=''
  [ -f "$home/env" ] || die "$home/env is missing. \`kitchen-setup launch\` writes it"
  # shellcheck disable=SC1091 # written by `kitchen-setup launch`
  . "$home/env"
  [ -n "$GH_TOKEN" ] || die "$home/env holds no GH_TOKEN"
  env_token=$GH_TOKEN
  [ -f "$home/github-refresh" ] || return 0
  GH_TOKEN=''
  # shellcheck disable=SC1091
  . "$home/github-refresh"
  [[ -n $GH_TOKEN && -n $GH_REFRESH_TOKEN && -n $GH_REFRESH_URL && $GH_TOKEN_EXPIRES_AT =~ ^[0-9]+$ ]] ||
    die "$home/github-refresh must hold GH_TOKEN, GH_REFRESH_TOKEN, GH_REFRESH_URL and GH_TOKEN_EXPIRES_AT. Launch again to rewrite it"
}

# New shells read GH_TOKEN from env.
sync_env() {
  [ "$env_token" != "$GH_TOKEN" ] || return 0
  umask 077
  { grep -v '^GH_TOKEN=' "$home/env" || true; printf 'GH_TOKEN=%q\n' "$GH_TOKEN"; } > "$home/env.new"
  mv "$home/env.new" "$home/env"
  env_token=$GH_TOKEN
}

renewable() { [ -n "$GH_REFRESH_TOKEN" ]; }
due() { [ "$(date +%s)" -ge $((GH_TOKEN_EXPIRES_AT - margin)) ]; }

# The service answers three lines: access_token=, refresh_token=, expires_at=.
renew() {
  local answer key value token='' refresh='' expires=''
  answer=$(printf '%s' "$GH_REFRESH_TOKEN" |
    curl -sS -m 30 --fail-with-body --data-urlencode refresh_token@- "$GH_REFRESH_URL" 2>&1) ||
    die "$GH_REFRESH_URL did not renew the GitHub token: ${answer:-no answer}
  The token on this box stays as it is. If GitHub did renew and the answer was lost, that token has ended.
  Launching again from the issue's link writes a new one."
  while IFS='=' read -r key value; do
    case $key in access_token) token=$value ;; refresh_token) refresh=$value ;; expires_at) expires=$value ;; esac
  done <<<"$answer"
  [[ $token =~ ^[A-Za-z0-9_]+$ && $refresh =~ ^[A-Za-z0-9_]+$ && $expires =~ ^[0-9]+$ ]] ||
    die "$GH_REFRESH_URL answered something that is not a token. The token in $home/env stays as it is"

  umask 077
  printf 'GH_TOKEN=%q\nGH_REFRESH_TOKEN=%q\nGH_REFRESH_URL=%q\nGH_TOKEN_EXPIRES_AT=%q\n' \
    "$token" "$refresh" "$GH_REFRESH_URL" "$expires" > "$home/github-refresh.new"
  mv "$home/github-refresh.new" "$home/github-refresh"
  GH_TOKEN=$token GH_TOKEN_EXPIRES_AT=$expires
  sync_env
}

# One at a time: GitHub accepts a refresh token once. `box.sh secrets` takes the same lock.
locked() {
  [ -d "$home" ] || die "$home is missing. \`kitchen-setup launch\` writes it"
  exec 9> "$home/github-token.lock"
  flock 9
  load
}

case ${1:-} in
  get)
    locked
    ! renewable || ! due || renew
    sync_env
    printf '%s\n' "$GH_TOKEN"
    ;;
  renew)
    locked
    renewable || die "this box has no refresh token: it was launched with a GH_TOKEN alone. Launch again with a new GH_TOKEN"
    renew
    echo "renewed GH_TOKEN in $home/env. It expires $(date -d "@$GH_TOKEN_EXPIRES_AT" 2>/dev/null || echo "at $GH_TOKEN_EXPIRES_AT")."
    echo "Shells and programs started before now hold the old token in \$GH_TOKEN; gh and git read the new one."
    ;;
  *) die "usage: github-token.sh get | renew" ;;
esac
