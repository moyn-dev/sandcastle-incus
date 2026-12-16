#!/usr/bin/env bash
# Runs on the box. The box's GitHub token, renewed when it is about to expire (README.md, "The GitHub token").
#   github-token.sh get     print the token; renew it first when it expires within 10 minutes. box/bin/gh calls this
#   github-token.sh renew   renew it now
#
# The token is the Kitchen's GitHub App token for this box's repository alone (ghs_, an hour), or, in the Kitchen's
# launcher mode, its launcher's own GitHub user token (ghu_, up to 8 hours). The box renews it from the Kitchen with
# its renewal secret, which GitHub does not know.
#
# Reads ~/.kitchen-setup/env (GH_TOKEN) and ~/.kitchen-setup/github-renewal (GH_TOKEN, GH_RENEWAL_SECRET,
# GH_RENEWAL_URL, GH_TOKEN_EXPIRES_AT), both written by `box.sh secrets` at a Launch. A box launched without a
# renewal secret has no github-renewal: `get` prints the token as handed over, `renew` is an error.
#
# github-renewal is the record: a renewal replaces it in one rename, then copies its token into env for new
# shells. `get` repairs an env that a crash left behind. A renewal does not end the token before it, so a process
# that read $GH_TOKEN earlier keeps a working token until that one expires.
set -euo pipefail

home=$HOME/.kitchen-setup
margin=600
die() { echo "github-token.sh: $*" >&2; exit 1; }

load() {
  GH_TOKEN='' GH_RENEWAL_SECRET='' GH_RENEWAL_URL='' GH_TOKEN_EXPIRES_AT=''
  [ -f "$home/env" ] || die "$home/env is missing. A Launch writes it"
  # shellcheck disable=SC1091 # written by box.sh secrets
  . "$home/env"
  [ -n "$GH_TOKEN" ] || die "$home/env holds no GH_TOKEN"
  env_token=$GH_TOKEN
  [ -f "$home/github-renewal" ] || return 0
  GH_TOKEN=''
  # shellcheck disable=SC1091
  . "$home/github-renewal"
  [[ -n $GH_TOKEN && -n $GH_RENEWAL_SECRET && -n $GH_RENEWAL_URL && $GH_TOKEN_EXPIRES_AT =~ ^[0-9]+$ ]] ||
    die "$home/github-renewal must hold GH_TOKEN, GH_RENEWAL_SECRET, GH_RENEWAL_URL and GH_TOKEN_EXPIRES_AT. Launch again to rewrite it"
}

# New shells read GH_TOKEN from env.
sync_env() {
  [ "$env_token" != "$GH_TOKEN" ] || return 0
  umask 077
  { grep -v '^GH_TOKEN=' "$home/env" || true; printf 'GH_TOKEN=%q\n' "$GH_TOKEN"; } > "$home/env.new"
  mv "$home/env.new" "$home/env"
  env_token=$GH_TOKEN
}

renewable() { [ -n "$GH_RENEWAL_SECRET" ]; }
due() { [ "$(date +%s)" -ge $((GH_TOKEN_EXPIRES_AT - margin)) ]; }

# A GitHub installation token, in either of GitHub's formats: `ghs_` and 36 letters and digits, or, since 2026,
# `ghs_<app id>_<JWT>` of about 520 characters with `.`, `-` and `_` in it. A Kitchen in launcher mode hands its
# launcher's GitHub App user token instead, `ghu_` and 36 letters and digits. GitHub says to treat a token as
# opaque, so the rule fixes no length: the prefix, 20 or more characters of base64 and of a JWT, at most 4096 in
# all. It is the Kitchen's rule (InstallationToken::PATTERN), which is also what the Kitchen removes from a
# transcript: an error page, an empty answer, two words or a token with a quote in it is none.
token_shaped() {
  local LC_ALL=C
  [[ ${#1} -le 4096 && $1 =~ ^gh[su]_[A-Za-z0-9._~+/=-]{20,}$ ]]
}

# The Kitchen answers 200 with two lines: access_token=, expires_at=. It answers 503 when it could not ask GitHub
# or its GitHub App lacks something for now: that is tried again, three times in all. Any other answer is final.
renew() {
  local answer status body line token='' expires='' try
  for try in 1 2 3; do
    [ "$try" = 1 ] || sleep 5
    status='' body=''
    if answer=$(printf '%s' "$GH_RENEWAL_SECRET" |
      curl -sS -m 30 -w '\n%{http_code}' --data-urlencode secret@- "$GH_RENEWAL_URL" 2>&1); then
      status=${answer##*$'\n'} body=${answer%$'\n'*}
    else
      body=$answer
    fi
    [[ $status == 503 || -z $status ]] || break
  done
  [ "$status" = 200 ] ||
    die "$GH_RENEWAL_URL did not renew the GitHub token: ${body:-no answer}
  The token on this box stays as it is until it expires. Launching again from the issue's link writes a new one."
  while IFS= read -r line; do
    case $line in access_token=*) token=${line#access_token=} ;; expires_at=*) expires=${line#expires_at=} ;; esac
  done <<<"$body"
  token_shaped "$token" && [[ $expires =~ ^[0-9]+$ ]] ||
    die "$GH_RENEWAL_URL answered something that is not a token. The token in $home/env stays as it is"

  umask 077
  printf 'GH_TOKEN=%q\nGH_RENEWAL_SECRET=%q\nGH_RENEWAL_URL=%q\nGH_TOKEN_EXPIRES_AT=%q\n' \
    "$token" "$GH_RENEWAL_SECRET" "$GH_RENEWAL_URL" "$expires" > "$home/github-renewal.new"
  mv "$home/github-renewal.new" "$home/github-renewal"
  GH_TOKEN=$token GH_TOKEN_EXPIRES_AT=$expires
  sync_env
}

# One at a time, so two renewals do not race over the files. `box.sh secrets` takes the same lock.
locked() {
  [ -d "$home" ] || die "$home is missing. A Launch writes it"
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
    renewable || die "this box has no renewal secret: it was launched with a GH_TOKEN alone. Launch again with a new GH_TOKEN"
    renew
    echo "renewed GH_TOKEN in $home/env. It expires $(date -d "@$GH_TOKEN_EXPIRES_AT" 2>/dev/null || echo "at $GH_TOKEN_EXPIRES_AT")."
    echo "Shells and programs started before now hold the old token in \$GH_TOKEN; gh and git read the new one."
    ;;
  *) die "usage: github-token.sh get | renew" ;;
esac
