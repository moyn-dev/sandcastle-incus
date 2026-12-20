# shellcheck shell=bash
# The e2e target guard (#497), sourced by every e2e script that drives `sc` as an enrolled client. Such a script
# runs only against the sc remote SANDCASTLE_E2E_REMOTE names, and only when that name carries the e2e mark: `e2e`
# at the start of the name or right after a `-`, `.` or `_` (e2e, e2e-pdz, kitchen-e2e, tc_e2e2). The caller's
# default remote is never used: the guard exports SANDCASTLE_REMOTE, so every later `sc` call is pinned to the
# named remote whatever config.yml, a .sandcastle file or the caller's own SANDCASTLE_REMOTE selects.

# e2e_is_test_remote <name>: whether <name> carries the e2e mark.
e2e_is_test_remote() {
  [[ "$1" =~ (^|[-._])e2e ]]
}

# e2e_require_test_remote <phase>: refuse (exit 2) unless SANDCASTLE_E2E_REMOTE names a test install, then pin
# SANDCASTLE_REMOTE to it. No `sc` call, so a tier can refuse before it builds anything.
e2e_require_test_remote() {
  local phase="$1" remote="${SANDCASTLE_E2E_REMOTE:-}"
  if [[ -z "$remote" ]]; then
    echo "error: $phase refuses to run against the default sc remote, which can be a production install (#497)." >&2
    echo "  Set SANDCASTLE_E2E_REMOTE to the sc remote of a test install whose name carries 'e2e' (sc remote list)." >&2
    exit 2
  fi
  if ! e2e_is_test_remote "$remote"; then
    echo "error: $phase refuses SANDCASTLE_E2E_REMOTE=$remote: the name does not carry the e2e mark (#497)." >&2
    echo "  Name a test install's sc remote with 'e2e' at its start or after '-', '.' or '_', e.g. kitchen-e2e." >&2
    exit 2
  fi
  export SANDCASTLE_REMOTE="$remote"
}

# e2e_check_target <phase> <sc binary>: after e2e_require_test_remote, prove offline that sc resolves to the pinned
# remote and that it is an enrolled install with an Auth Hostname of its own, so no command falls back to another
# install's credentials. Prints the target.
e2e_check_target() {
  local phase="$1" bin="$2" listing row
  listing="$("$bin" remote list --long 2>&1)" || {
    echo "error: $phase: sc remote list failed: $listing" >&2
    exit 2
  }
  row="$(awk -v r="$SANDCASTLE_REMOTE" '$1 == "*" && $2 == r && NF == 4 { print $4 }' <<<"$listing")"
  if [[ -z "$row" || "$row" == "-" ]]; then
    echo "error: $phase: sc does not resolve SANDCASTLE_REMOTE=$SANDCASTLE_REMOTE to an enrolled install with an Auth Hostname (#497)." >&2
    echo "  Run sc login against the test install so it enrols that remote, then rerun. sc remote list --long said:" >&2
    printf '%s\n' "$listing" | sed 's/^/    /' >&2
    exit 2
  fi
  echo "e2e target: sc remote $SANDCASTLE_REMOTE, Auth App $row"
}
