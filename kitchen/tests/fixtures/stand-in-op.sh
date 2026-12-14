#!/bin/bash
# A stand-in `op` for tests/one_password.rs, run as a real process so that a test sees the
# environment the Kitchen gives it. Its state is the directory it is linked into: `items.json` is
# what `op item list` prints and `item-<id>.json` what `op item get <id>` prints. `fail` makes every
# call fail as `op` does, with the file's text and the token in its error, and `stall` makes every
# call wait a minute first. Each call appends its arguments to `calls` and the names of its
# environment's variables to `env`.
dir=$(dirname "$0")
printf '%s\n' "$*" >>"$dir/calls"
for name in $(compgen -e); do
    case "$name" in
    PWD | SHLVL | _ | OLDPWD) ;;
    *) printf '%s\n' "$name" >>"$dir/env" ;;
    esac
done

if [ -e "$dir/stall" ]; then
    sleep 60
fi
if [ -e "$dir/fail" ]; then
    echo "Using configuration at non-standard location \"$OP_CONFIG_DIR\"" >&2
    echo "[ERROR] 2026/12/14 12:00:00 $(cat "$dir/fail") for the token $OP_SERVICE_ACCOUNT_TOKEN" >&2
    exit 1
fi

case "$1 $2" in
"item list")
    [ "$*" = "item list --vault $(cat "$dir/vault") --format json" ] || exit 2
    cat "$dir/items.json"
    ;;
"item get")
    [ "$*" = "item get $3 --vault $(cat "$dir/vault") --reveal --format json" ] || exit 2
    cat "$dir/item-$3.json"
    ;;
*) exit 2 ;;
esac
