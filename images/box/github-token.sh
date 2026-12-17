#!/usr/bin/env bash
# Runs on the box. The box's GitHub token, renewed when it is about to expire (README.md, "The GitHub token").
#   github-token.sh get                     print the token; renew it first when it expires within 10 minutes.
#                                           box/bin/gh calls this
#   github-token.sh get <owner/name>        the grant's token for that repository when the box holds one, asked
#                                           again when it expires within 10 minutes; else the same as get
#   github-token.sh renew                   renew it now
#   github-token.sh ask <repository> <name:level>...
#                                           ask the Kitchen for a grant: a token of its own for one more repository,
#                                           which the default branch of the box's repository approves
#   github-token.sh grants                  the grants the box holds
#
# The token is the Kitchen's GitHub App token for this box's repository alone (ghs_, an hour), or, in the Kitchen's
# launcher mode, its launcher's own GitHub user token (ghu_, up to 8 hours). The box renews it from the Kitchen with
# its renewal secret, which GitHub does not know.
#
# Reads ~/.kitchen-setup/env (GH_TOKEN) and ~/.kitchen-setup/github-renewal (GH_TOKEN, GH_RENEWAL_SECRET,
# GH_RENEWAL_URL, GH_TOKEN_EXPIRES_AT), both written by `box.sh secrets` at a Launch. A box launched without a
# renewal secret has no github-renewal: `get` prints the token as handed over, `renew` is an error.
#
# A grant is in ~/.kitchen-setup/github-grants/<owner>__<name> (GRANT_REPOSITORY, GRANT_PERMISSIONS, GRANT_TOKEN,
# GRANT_EXPIRES_AT), named for the repository as GitHub named it, in lower case. box/bin/git-credential-kitchen and
# box/bin/gh hand its token to git and gh for that repository.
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

# post <url> [<curl argument>...]: POSTs the renewal secret, off the command line, and the arguments to url. Sets
# status (empty without an answer) and body. The Kitchen answers 503 when it could not ask GitHub or its GitHub App
# lacks something for now: that is tried again, three times in all. Any other answer is final.
post() {
  local url=$1 answer try
  shift
  for try in 1 2 3; do
    [ "$try" = 1 ] || sleep 5
    status='' body=''
    if answer=$(printf '%s' "$GH_RENEWAL_SECRET" |
      curl -sS -m 30 -w '\n%{http_code}' --data-urlencode secret@- "$@" "$url" 2>&1); then
      status=${answer##*$'\n'} body=${answer%$'\n'*}
    else
      body=$answer
    fi
    [[ $status == 503 || -z $status ]] || break
  done
}

# The Kitchen answers 200 with two lines: access_token=, expires_at=.
renew() {
  local status body line token='' expires=''
  post "$GH_RENEWAL_URL"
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

grants=$home/github-grants
# A repository as GitHub spells one: owner/name. The Kitchen checks more; this keeps a path out of the file names.
repository_shaped() { [[ $1 =~ ^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$ && ${1#*/} != . && ${1#*/} != .. ]]; }
grant_file() { local r=${1,,}; echo "$grants/${r%%/*}__${r#*/}"; }

# load_grant <file>: GRANT_REPOSITORY, GRANT_PERMISSIONS, GRANT_TOKEN, GRANT_EXPIRES_AT from a grant file.
load_grant() {
  GRANT_REPOSITORY='' GRANT_PERMISSIONS='' GRANT_TOKEN='' GRANT_EXPIRES_AT=''
  # shellcheck disable=SC1090 # written by ask_grant
  . "$1"
  [[ -n $GRANT_REPOSITORY && -n $GRANT_PERMISSIONS && -n $GRANT_TOKEN && $GRANT_EXPIRES_AT =~ ^[0-9]+$ ]] ||
    die "$1 must hold GRANT_REPOSITORY, GRANT_PERMISSIONS, GRANT_TOKEN and GRANT_EXPIRES_AT. Remove it and ask again"
}

# union <name:level>...: each permission once, at the highest level asked; write is above read.
union() {
  local -A level=()
  local p name
  for p in "$@"; do
    name=${p%%:*}
    [ "${level[$name]:-}" = write ] || level[$name]=${p#*:}
  done
  for name in "${!level[@]}"; do echo "$name:${level[$name]}"; done | LC_ALL=C sort | xargs
}

# ask_grant <repository> <space-separated name:level>: the Kitchen's grant, written to its file. The Kitchen answers
# 200 with four lines: access_token=, expires_at=, repository= (as GitHub names it now) and permissions= (what the
# token may do, implied permissions included). Any other answer is the Kitchen's sentence on why not. A 403 stands
# until a person changes something, so it takes a grant for the repository off the box.
ask_grant() {
  local url=${GH_RENEWAL_URL%/}/grants status body line token='' expires='' named='' minted='' file
  renewable || die "this box has no renewal secret: it was launched with a GH_TOKEN alone, and the Kitchen grants nothing to it"
  post "$url" --data-urlencode "repository=$1" --data-urlencode "permissions=$2"
  if [ "$status" != 200 ]; then
    if [ "$status" = 403 ] && repository_shaped "$1" && [ -f "$(grant_file "$1")" ]; then
      rm -f "$(grant_file "$1")"
      echo "github-token.sh: removed the grant for $1: git and gh use the box's own token for it again" >&2
    fi
    die "the Kitchen did not grant $2 on $1: ${body:-no answer}"
  fi
  while IFS= read -r line; do
    case $line in
      access_token=*) token=${line#access_token=} ;;
      expires_at=*) expires=${line#expires_at=} ;;
      repository=*) named=${line#repository=} ;;
      permissions=*) minted=${line#permissions=} ;;
    esac
  done <<<"$body"
  token_shaped "$token" && [[ $expires =~ ^[0-9]+$ ]] && repository_shaped "$named" &&
    [[ $minted =~ ^[a-z_]+:(read|write)( [a-z_]+:(read|write))*$ ]] ||
    die "$url answered something that is not a grant. The box holds what it held before"

  umask 077
  mkdir -p "$grants"
  file=$(grant_file "$named")
  printf 'GRANT_REPOSITORY=%q\nGRANT_PERMISSIONS=%q\nGRANT_TOKEN=%q\nGRANT_EXPIRES_AT=%q\n' \
    "$named" "$minted" "$token" "$expires" > "$file.new"
  mv "$file.new" "$file"
  load_grant "$file"
}

until_date() { date -d "@$1" 2>/dev/null || echo "at $1"; }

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
    if [ $# -ge 2 ]; then
      repository_shaped "$2" || die "$2 is no repository: name it as owner/name"
      if [ -f "$(grant_file "$2")" ]; then
        load_grant "$(grant_file "$2")"
        [ "$(date +%s)" -lt $((GRANT_EXPIRES_AT - margin)) ] || ask_grant "$GRANT_REPOSITORY" "$GRANT_PERMISSIONS"
        printf '%s\n' "$GRANT_TOKEN"
        exit 0
      fi
    fi
    ! renewable || ! due || renew
    sync_env
    printf '%s\n' "$GH_TOKEN"
    ;;
  renew)
    locked
    renewable || die "this box has no renewal secret: it was launched with a GH_TOKEN alone. Launch again with a new GH_TOKEN"
    renew
    echo "renewed GH_TOKEN in $home/env. It expires $(until_date "$GH_TOKEN_EXPIRES_AT")."
    echo "Shells and programs started before now hold the old token in \$GH_TOKEN; gh and git read the new one."
    ;;
  ask)
    [ $# -ge 3 ] || die "usage: github-token.sh ask <repository> <name:level>..., as in: ask moyn-dev/studio-next workflows:write"
    repository=$2
    shift 2
    [[ $repository =~ ^[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)?$ ]] ||
      die "$repository is no repository: name it as owner/name, or by its name alone in the box's own owner"
    for p in "$@"; do
      [[ $p =~ ^[a-z_]+:(read|write)$ ]] || die "$p is no permission: write it as name:level, as in workflows:write"
    done
    locked
    # A second ask for a repository the box holds asks for both: the new token replaces the one before.
    held=()
    if [[ $repository == */* ]]; then
      repository_shaped "$repository" || die "$repository is no repository: name it as owner/name"
      [ ! -f "$(grant_file "$repository")" ] || held=("$(grant_file "$repository")")
    else
      for f in "$grants"/*__"${repository,,}"; do [ ! -f "$f" ] || held+=("$f"); done
      [ "${#held[@]}" -le 1 ] || die "the box holds grants for $repository of more than one owner: name it as owner/name"
    fi
    asked=("$@")
    if [ "${#held[@]}" = 1 ]; then
      load_grant "${held[0]}"
      read -ra had <<<"$GRANT_PERMISSIONS"
      asked+=("${had[@]}")
    fi
    ask_grant "$repository" "$(union "${asked[@]}")"
    echo "granted $GRANT_PERMISSIONS on $GRANT_REPOSITORY until $(until_date "$GRANT_EXPIRES_AT"). git and gh use it for $GRANT_REPOSITORY; it is asked again before it expires."
    ;;
  grants)
    found=''
    for f in "$grants"/*; do
      [ -f "$f" ] && [[ $f != *.new ]] || continue
      load_grant "$f"
      printf '%s\t%s\t%s\n' "$GRANT_REPOSITORY" "$GRANT_PERMISSIONS" "$(until_date "$GRANT_EXPIRES_AT")"
      found=1
    done
    [ -n "$found" ] || echo "this box holds no grant. github-token.sh ask <repository> <name:level> asks for one"
    ;;
  *) die "usage: github-token.sh get [<owner/name>] | renew | ask <repository> <name:level>... | grants" ;;
esac
