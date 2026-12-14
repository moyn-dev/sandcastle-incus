#!/bin/bash
# A stand-in `sc` for tests/one_launch.rs and tests/one_password.rs, run as a real process so that
# a Launch can stall in it and die with it. Its state is the directory it is linked into: `created`
# once the Machine exists, `box-stdin` as what `box.sh secrets` read, `box-secret` as the Box's
# file with its renewal secret, and `stall` to hold the first `box.sh secrets` until `release`
# appears.
dir=$(dirname "$0")

case "$*" in
"ls --json "*)
    entries=
    if [ -e "$dir/created" ]; then
        entries='{"name":"bob-kitchen-7","kind":"machine","state":"running","privateIP":"10.0.0.5"}'
    fi
    printf '{"listings":[{"path":"/sc/acme/boxes","level":"project","entries":[%s]}]}\n' "$entries"
    ;;
"create "*)
    touch "$dir/created"
    echo "Machine created."
    ;;
*"box.sh secrets"*)
    cat >"$dir/box-stdin"
    secret=$(sed -n 's/^GH_RENEWAL_SECRET=//p' "$dir/box-stdin")
    if [ -e "$dir/stall" ] && mkdir "$dir/stalled" 2>/dev/null; then
        echo $$ >"$dir/stalled/pid.new"
        mv "$dir/stalled/pid.new" "$dir/stalled/pid"
        until [ -e "$dir/release" ]; do sleep 0.05; done
        touch "$dir/stalled/resumed"
    fi
    printf '%s' "$secret" >"$dir/box-secret"
    cat "$dir/box-output"
    ;;
*"tar -x"*)
    cat >/dev/null
    ;;
esac
