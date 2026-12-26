#!/bin/bash
# A stand-in `git` for tests/keep_job.rs (KITCHEN_GIT_BIN), run as a real process under prlimit so
# that a test sees the arguments and the environment the Kitchen gives it. Its state is the
# directory it is linked into. Each call appends its arguments to `calls` and the names of its
# environment's variables to `env`, never their values. A push answers as GitHub would and
# changes nothing; on stderr it says the header a careless remote would echo, which the job's log
# must redact. `push-fails` makes the push fail. Every other command is the real git.
dir=$(dirname "$0")
printf '%s\n' "$*" >>"$dir/calls"
for name in $(compgen -e); do
    case "$name" in
    PWD | SHLVL | _ | OLDPWD) ;;
    *) printf '%s\n' "$name" >>"$dir/env" ;;
    esac
done

command=
for argument in "$@"; do
    case "$argument" in
    -*) ;;
    *)
        command=$argument
        break
        ;;
    esac
done

if [ "$command" = push ]; then
    for ((at = 0; at < ${GIT_CONFIG_COUNT:-0}; at++)); do
        key=GIT_CONFIG_KEY_$at
        value=GIT_CONFIG_VALUE_$at
        case "${!key}" in
        http.*.extraHeader) echo "remote: we were sent ${!value}" >&2 ;;
        esac
    done
    if [ -e "$dir/push-fails" ]; then
        echo "! [remote rejected] main -> main (permission denied)" >&2
        exit 1
    fi
    exit 0
fi

exec /usr/bin/git "$@"
