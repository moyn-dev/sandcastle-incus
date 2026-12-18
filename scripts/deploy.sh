#!/usr/bin/env bash
# Update a Sandcastle install (its global components and its Kitchen) to a release, through its Auth App:
# `sc-adm update --via-auth`, as moyn-dev/infra-test's `mise run update` does. No Incus certificate and no secret:
# the person who approves the device login must be a Sandcastle admin of the install.
#
#   scripts/deploy.sh login  [<sc login options>]    sign in to the install once; prints a link to approve
#   scripts/deploy.sh check                          the install's fleet table and its latest release; changes nothing
#   scripts/deploy.sh status                         the install's last update job
#   scripts/deploy.sh update [<sc-adm update options>]   e.g. --yes --version v0.57.0
#   scripts/deploy.sh kitchen organization|network [--yes] [--tenant T]   who the Kitchen lets in
#
#   DEPLOY_AUTH   the install's Auth App, default https://gutemine.moyn.dev
#
# The login is sc's own, in ~/.config/sandcastle/config.yml under auth_tokens, keyed by the Auth App: other logins on
# this computer, the e2e's, leave it alone. The client is this checkout's bin/sandcastle (`make build` when it is
# missing), so it is never older than the code here. The update installs a release from GitHub, never this checkout:
# tag one first.
set -euo pipefail
cd "$(dirname "$0")/.."

auth=${DEPLOY_AUTH:-https://gutemine.moyn.dev}
config=$HOME/.config/sandcastle/config.yml
die() { echo "deploy: $*" >&2; exit 1; }

[ -x bin/sandcastle ] || make build >/dev/null
bin=$PWD/bin/sandcastle
# The binary picks its role from argv[0].
sc() { (exec -a sc "$bin" "$@"); }

# token   the CLI Auth Token sc login saved for the install
token() { awk -v k="$auth:" '/^auth_tokens:/ { on = 1; next } on && /^[^ ]/ { on = 0 } on && $1 == k { print $2 }' "$config" 2>/dev/null | tr -d "\"'" || true; }
sc_adm() {
  local t
  t=$(token)
  [ -n "$t" ] || die "not signed in to $auth: scripts/deploy.sh login (mise run deploy:login)"
  (SANDCASTLE_AUTH_HOSTNAME=$auth SANDCASTLE_AUTH_TOKEN=$t exec -a sc-adm "$bin" "$@")
}

command=${1:-}
[ $# -eq 0 ] || shift
case $command in
  login)
    # stdin closed: the project prompt takes its default. --no-ssh-key: this computer's key goes to no machine.
    sc login "$auth" --skip-setup --no-ssh-key "$@" </dev/null
    ;;
  check) sc_adm update --via-auth --check ;;
  status) sc_adm update --via-auth --status ;;
  update)
    [ $# -gt 0 ] || set -- --check
    sc_adm update --via-auth "$@"
    ;;
  kitchen) sc_adm kitchen admission --via-auth "$@" ;;
  *) die "usage: scripts/deploy.sh login|check|status|update|kitchen [options]  (DEPLOY_AUTH=$auth)" ;;
esac
