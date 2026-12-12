# Shared by scripts/kitchen-e2e.sh and its steps: where things are, how a command reaches the VM, the client and
# the Kitchen's Machine, and the step runner.
# shellcheck shell=bash

# The checkout that is built and tested. It is this one, unless KITCHEN_E2E_CHECKOUT names another: a local branch
# that merges slices which are not on this branch yet.
checkout="${KITCHEN_E2E_CHECKOUT:-$root}"
E2E_STATE="${KITCHEN_E2E_STATE:-$HOME/.local/state/kitchen-e2e}"
# A private Incus client config with the one remote `local`: the user's own config may default to a real install.
export INCUS_CONF="$E2E_STATE/incus"
E2E_PROJECT=kitchen-e2e
E2E_VM=kitchen-e2e
E2E_HOST_BRIDGE=incusbr0
E2E_HOST_BRIDGE_ADDRESS="${KITCHEN_E2E_BRIDGE_ADDRESS:-172.30.0.1/24}"
E2E_VM_BRIDGE_ADDRESS=172.31.0.1/24
E2E_VM_GATEWAY=172.31.0.1

PREFIX=sc2
AUTH_HOST=auth.kitchen-e2e.test
CIDR_POOL=10.90.0.0/16
OPERATOR=e2eadmin
MEMBER=e2emember
TENANT=kt
KT_INFRA="$PREFIX-$TENANT"
KT_SERVICES="$PREFIX-$TENANT-services"
KT_BOXES="$PREFIX-$TENANT-boxes"
# The Kitchen's Machine Private Hostname: with --no-publish it is the one name the tenant's Machines resolve and
# trust (the Machine's own Caddy serves it with a Tenant CA leaf), so a Box reaches APP_URL.
KITCHEN_HOST=kitchen.services.$TENANT
K="https://$KITCHEN_HOST"
# kitchen-mock's Machine Private Hostname: every Machine and Box of the tenant resolves and trusts it.
MOCK_HOST=github.default.$TENANT
GITHUB_ORG=acme
SRC=/root/src/sandcastle-incus
CLIENT_SRC=/srv/sandcastle-incus
E2E_OPERATOR_UID=2001
E2E_MEMBER_UID=2002

mkdir -p "$E2E_STATE"
if [ ! -f "$E2E_STATE/env" ]; then
  # Not credentials for anything real: the shared secrets of this VM's simulated GitHub modes.
  {
    echo "SIM_TOKEN=e2e-sim-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
    echo "KITCHEN_SIM_TOKEN=e2e-kitchen-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  } >"$E2E_STATE/env"
  chmod 600 "$E2E_STATE/env"
fi
# shellcheck disable=SC1091 # written above
. "$E2E_STATE/env"

die() { echo "kitchen-e2e: $*" >&2; exit 1; }

guard_local() {
  mkdir -p "$INCUS_CONF"
  [ "$(incus remote get-default)" = local ] || die "the private Incus config $INCUS_CONF does not default to local; refusing to go on"
}

# Every remote command is echoed first, so a step's log shows what ran. The echo goes to fd 9, which is stderr
# here and the step's log in a run, so it never lands in a captured output.
exec 9>&2
vm() {
  printf '+ vm: %s\n' "$*" >&9
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- "$@"
}
vmsh() {
  printf '+ vm$ %s\n' "$1" >&9
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- bash -c "set -o pipefail; $1"
}
# The client container: the operator's computer. HOME is that of the user named by E2E_AS (default: the operator).
client() {
  local user="${E2E_AS:-$OPERATOR}" uid="$E2E_OPERATOR_UID"
  [ "$user" = "$OPERATOR" ] || uid="$E2E_MEMBER_UID"
  printf '+ client(%s)$ %s\n' "$user" "$1" >&9
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- incus exec client --user "$uid" --group "$uid" \
    --env "HOME=/home/$user" --env "USER=$user" --cwd "/home/$user" -- bash -c "set -o pipefail; $1"
}
# The Kitchen's Machine, as root.
kitchen() {
  printf '+ kitchen$ %s\n' "$1" >&9
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- incus exec --project "$KT_SERVICES" kitchen -- bash -c "set -o pipefail; $1"
}
# `sc` on the Kitchen's Machine as the service user, which is how the Kitchen itself runs it.
kitchen_sc() {
  kitchen "cd /var/lib/kitchen && sudo -u kitchen -H sc $1"
}

# The browser: a Machine in the tenant's default project. It resolves the tenant's names and trusts the Tenant
# CA, as a person's computer on the tenant's network does. web.sh there has the helpers of steps/web.sh.
browser() {
  printf '+ browser$ %s\n' "$1" >&9
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- incus exec --project "$KT_INFRA-default" browser -- bash -c "set -o pipefail; . /root/e2e/web.sh; $1"
}
# The mock GitHub, model provider and brain: kitchen-mock on the Machine `github` of the default project.
mock() {
  printf '+ mock$ %s\n' "$1" >&9
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- incus exec --project "$KT_INFRA-default" github -- bash -c "set -o pipefail; $1"
}
# A Box, by its Machine name, as the operator on the client, without the lines sc itself writes to stderr: where
# it connects, and on a first connect or after a rebuild why it is slow and which host keys it replaced. rc_of
# joins stderr to the output, so such a line would be part of what a step compares.
box() { # <machine> <command>
  client "sc connect -q boxes:$1 -- $(printf '%q' "$2") 2> >(grep -v -e '^Connecting to ' -e '^sc: slow connect ' -e '^known_hosts: update ' >&2)"
}
# The journal mode of the Kitchen's database, from the file's header (the Machine has no sqlite3), and whether a
# -wal file is beside it: "wal 1" or "delete 0".
kitchen_journal_mode() {
  kitchen "case \"\$(od -An -tu1 -j18 -N2 /var/lib/kitchen/data/kitchen.sqlite | tr -d ' ')\" in 22) printf 'wal ' ;; 11) printf 'delete ' ;; *) printf 'unknown ' ;; esac; ls /var/lib/kitchen/data/ | grep -c '^kitchen.sqlite-wal\$' || true"
}
# kitchen_db <sql>: a query on a copy of the Kitchen's database, taken now. The Kitchen's Machine has no sqlite3.
kitchen_db() {
  vmsh "d=\$(mktemp -d); for s in '' -wal -shm; do incus file pull -q --project $KT_SERVICES kitchen/var/lib/kitchen/data/kitchen.sqlite\$s \$d/ 2>/dev/null || true; done
    sqlite3 \$d/kitchen.sqlite \"$1\"; rc=\$?; rm -rf \$d; exit \$rc"
}
# kitchen_command <command>: a console command of the Kitchen on its Machine, as the service user with the unit's
# environment, as deploy runs `migrate`.
kitchen_command() { kitchen "systemd-run --quiet --wait --collect --pipe -p User=kitchen -p Group=kitchen -p WorkingDirectory=/var/lib/kitchen -p EnvironmentFile=/etc/kitchen/env -p EnvironmentFile=/etc/kitchen/app.key /usr/local/bin/kitchen $1"; }
boxes() { client "SANDCASTLE_PROJECT=boxes sc ls --json | jq -r '.machines[]? | \"\(.name) \(.state)\"'"; }

# warm_image <incus project> <alias on images:>: put the image into the project as the admin, from another project
# of the nested Incus when one holds it. A create with a member's restricted certificate downloads the image
# again for its project, and `sc create` gives up after two minutes on a slow link.
warm_image() {
  vmsh "
    held() { incus image list --project \"\$1\" -f json | jq -r '.[] | select(.update_source.alias == \"$2\") | .fingerprint' | sed -n 1p; }
    [ -z \"\$(held $1)\" ] || exit 0
    for project in \$(incus project list -f csv -c n | sed 's/ (current)//'); do
      fingerprint=\$(held \"\$project\")
      [ -z \"\$fingerprint\" ] || { incus image copy \"\$fingerprint\" local: --project \"\$project\" --target-project $1 --copy-aliases=false -q; exit 0; }
    done
    for try in 1 2 3 4; do
      timeout 1800 incus image copy images:$2 local: --target-project $1 -q && exit 0
      echo \"download of images:$2 failed or stalled, try \$try\" >&2
    done
    exit 1
  "
}

# --- assertions: each prints what it looked for and exits the step on a miss.
fail() { echo "FAILED: $*"; exit 1; }
skip() { echo "$*" >"$STEP_SKIP_FILE"; exit 77; }
# recorded <what was seen>: the step judges nothing. Its result is `recorded`, never `ok`.
recorded() { echo "$*" >"$STEP_SKIP_FILE"; exit 78; }
has() { case "$1" in *"$2"*) echo "   has: $2" ;; *) fail "${3:-output} lacks: $2" ;; esac; }
hasnt() { case "$1" in *"$2"*) fail "${3:-output} has: $2" ;; *) echo "   lacks, as it should: $2" ;; esac; }
matches() { if grep -Eq -- "$2" <<<"$1"; then echo "   matches: $2"; else fail "${3:-output} does not match: $2"; fi; }
same() { if [ "$1" = "$2" ]; then echo "   same: ${3:-value}"; else fail "${3:-value} differs: [$1] against [$2]"; fi; }
differs() { if [ "$1" != "$2" ]; then echo "   differs: ${3:-value}"; else fail "${3:-value} is unchanged: [$1]"; fi; }
last_line() { grep -v '^$' <<<"$1" | tail -n 1; }
# rc_of <command…>: run without stopping the step, leave the code in $rc and the output in $out.
rc_of() {
  rc=0
  out="$("$@" 2>&1)" || rc=$?
  printf '%s\n   (exit %s)\n' "$out" "$rc"
}

# --- the step registry and the runner
STEP_IDS=()
declare -A STEP_NAME STEP_FN
step() { STEP_IDS+=("$1"); STEP_NAME[$1]="$2"; STEP_FN[$1]="$3"; }

e2e_list() {
  local id
  for id in "${STEP_IDS[@]}"; do printf '%-6s %s\n' "$id" "${STEP_NAME[$id]}"; done
}

# What each appliance of the install runs, against the binary this checkout built: an install that an earlier
# build made keeps that build's binary until s2 replaces it.
appliance_binaries() {
  local built
  built="$(sha256sum "$root/bin/linux-amd64/sandcastle" | cut -d' ' -f1)"
  printf '\nThe binary this checkout built: sha256 `%s`. What the appliances ran when the run ended:\n\n' "$built"
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- bash -c "
    for project in \$(incus project list -f csv -c n | sed 's/ (current)//' | grep '^$PREFIX-'); do
      for instance in \$(incus list --project \$project -f csv -c ns | sed -n 's/,RUNNING\$//p'); do
        for bin in /usr/local/bin/sandcastle-admin /usr/local/bin/sandcastle; do
          have=\$(incus exec --project \$project \$instance -- sh -c \"[ -f \$bin ] && [ ! -L \$bin ] && sha256sum \$bin | cut -d' ' -f1\" 2>/dev/null) || continue
          [ \"\$have\" = $built ] && verdict=same || verdict=DIFFERENT
          echo \"- \\\`\$project/\$instance\\\` \$bin: \\\`\$have\\\`, \$verdict\"
        done
      done
    done"
}

e2e_run() {
  guard_local
  local id want selected=() stamp dir ok=0 failed=0 skipped=0 noted=0 rc log began took
  if [ $# -eq 0 ]; then
    selected=("${STEP_IDS[@]}")
  else
    for want in "$@"; do
      local before=${#selected[@]}
      for id in "${STEP_IDS[@]}"; do
        case "$id" in "$want" | "$want"[a-z.-]*) selected+=("$id") ;; esac
      done
      [ ${#selected[@]} -gt "$before" ] || die "no step matches $want (scripts/kitchen-e2e.sh list)"
    done
  fi
  stamp="$(date -u +%Y%m%d-%H%M%S)"
  dir="$root/logs/kitchen-e2e/$stamp"
  mkdir -p "$dir"
  {
    echo "# Kitchen e2e run $stamp"
    echo
    echo "Built from \`$(git -C "$checkout" rev-parse --short HEAD)\` on \`$(git -C "$checkout" rev-parse --abbrev-ref HEAD)\`$(git -C "$checkout" diff --quiet HEAD -- || echo ', with uncommitted changes'); runner at \`$(git -C "$root" rev-parse --short HEAD)\`."
    echo "Box image tools: ${KITCHEN_E2E_BOX_TOOLS:-real}."
    echo
    echo "| Step | Result | What | Note |"
    echo "|---|---|---|---|"
  } >"$dir/results.md"
  for id in "${selected[@]}"; do
    log="$dir/$id.log"
    STEP_SKIP_FILE="$dir/$id.skip"
    began=$SECONDS
    set +e
    (
      set -e
      exec 9>&1
      "${STEP_FN[$id]}"
    ) >"$log" 2>&1
    rc=$?
    set -e
    took=$((SECONDS - began))
    case "$rc" in
      0)
        ok=$((ok + 1))
        printf 'ok %s %s (%ss)\n' "$id" "${STEP_NAME[$id]}" "$took"
        echo "| $id | ok | ${STEP_NAME[$id]} | |" >>"$dir/results.md"
        ;;
      77)
        skipped=$((skipped + 1))
        printf 'SKIP %s %s: %s\n' "$id" "${STEP_NAME[$id]}" "$(cat "$STEP_SKIP_FILE")"
        echo "| $id | SKIP | ${STEP_NAME[$id]} | $(cat "$STEP_SKIP_FILE") |" >>"$dir/results.md"
        ;;
      78)
        noted=$((noted + 1))
        printf 'recorded %s %s: %s\n' "$id" "${STEP_NAME[$id]}" "$(cat "$STEP_SKIP_FILE")"
        echo "| $id | recorded | ${STEP_NAME[$id]} | $(cat "$STEP_SKIP_FILE") |" >>"$dir/results.md"
        ;;
      *)
        failed=$((failed + 1))
        printf 'FAIL %s %s (%ss)\n' "$id" "${STEP_NAME[$id]}" "$took"
        tail -n "${KITCHEN_E2E_EVIDENCE_LINES:-25}" "$log" | sed 's/^/    /'
        echo "| $id | FAIL | ${STEP_NAME[$id]} | $(grep -m1 '^FAILED: ' "$log" | sed 's/|/\\|/g' | cut -c1-200) |" >>"$dir/results.md"
        ;;
    esac
  done
  printf '\n%s ok, %s FAIL, %s SKIP, %s recorded of %s steps. Logs: %s\n' "$ok" "$failed" "$skipped" "$noted" "${#selected[@]}" "$dir"
  printf '\n%s ok, %s FAIL, %s SKIP, %s recorded of %s steps. A recorded step judges nothing.\n' "$ok" "$failed" "$skipped" "$noted" "${#selected[@]}" >>"$dir/results.md"
  appliance_binaries >>"$dir/results.md" 2>/dev/null || echo "The appliances' binaries could not be read." >>"$dir/results.md"
  [ "$failed" -eq 0 ]
}
