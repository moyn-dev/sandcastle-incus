#!/usr/bin/env bash
# The Kitchen's end-to-end proof: one throwaway VM on this computer's own Incus, Sandcastle installed inside it
# on a nested Incus, a client container beside it, and every step of docs/e2e-sc2.md Phase 17, 8f and 18 plus
# the Kitchen's own flows. No Tailscale key, Cloudflare token or GitHub credential is read: what needs one is
# reported as SKIP with the reason. See scripts/kitchen-e2e/README.md.
#
#   scripts/kitchen-e2e.sh up            the VM, the nested Incus, the client, the toolchains, then build
#   scripts/kitchen-e2e.sh build [what]  build this checkout and push it: sc, kitchen, src (default: all)
#   scripts/kitchen-e2e.sh run [step…]   every step, or the named ones (an id, or a prefix such as 18)
#   scripts/kitchen-e2e.sh list          the steps
#   scripts/kitchen-e2e.sh shell [where] a shell on the vm (default), the client or the kitchen
#   scripts/kitchen-e2e.sh down          delete the Incus project kitchen-e2e with everything in it
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
here="$root/scripts/kitchen-e2e"
# shellcheck source=scripts/kitchen-e2e/lib.sh
. "$here/lib.sh"

usage() { sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }

cmd="${1:-}"
[ $# -gt 0 ] && shift
case "$cmd" in
  up)
    # shellcheck source=scripts/kitchen-e2e/up.sh
    . "$here/up.sh"
    e2e_up
    e2e_build all
    ;;
  build)
    # shellcheck source=scripts/kitchen-e2e/up.sh
    . "$here/up.sh"
    e2e_build "${1:-all}"
    ;;
  run | list)
    for f in "$here"/steps/*.sh; do
      # shellcheck disable=SC1090 # every file in steps/ registers its steps
      . "$f"
    done
    if [ "$cmd" = list ]; then e2e_list; else e2e_run "$@"; fi
    ;;
  shell)
    guard_local
    case "${1:-vm}" in
      vm) exec incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- bash -l ;;
      client) exec incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -t -- incus exec client -- bash -l ;;
      kitchen) exec incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -t -- incus exec --project "$KT_SERVICES" kitchen -- bash -l ;;
      *) usage >&2; exit 2 ;;
    esac
    ;;
  down)
    guard_local
    incus delete --force "local:$E2E_VM" --project "$E2E_PROJECT" 2>/dev/null || true
    for image in $(incus image list "local:" --project "$E2E_PROJECT" -f csv -c f 2>/dev/null); do
      incus image delete "local:$image" --project "$E2E_PROJECT"
    done
    incus project delete "local:$E2E_PROJECT"
    echo "deleted the Incus project $E2E_PROJECT. The daemon, the pool default and incusbr0 stay; scripts/kitchen-e2e/README.md says how to remove them."
    ;;
  -h | --help | help | "") usage ;;
  *) usage >&2; exit 2 ;;
esac
