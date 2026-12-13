#!/usr/bin/env bash
# End-to-end run of Kitchen Boxes across the PR #364 upgrade (docs/e2e-sc2.md Phase 36): Boxes launched by the
# Kitchen of origin/main, then the install and the Kitchen moved to this checkout, as production will do it.
# Same VMs and the same credential-free stand-ins as scripts/e2e-sidecar-ingress.sh: --ingress none, simulated
# GitHub for the install, kitchen-mock as GitHub for the Kitchen, a seeded Public DNS Zone row and a self-signed
# certificate in the sidecar instead of Let's Encrypt, curl --resolve instead of public DNS.
#
#   scripts/e2e-kitchen-boxes.sh build        sc, kitchen-mock and the Kitchen of both checkouts
#   scripts/e2e-kitchen-boxes.sh              phases 1 to 8
#   scripts/e2e-kitchen-boxes.sh 5 6          only the phases named (the earlier ones must have passed once)
#
# Phase 1 REMOVES the install on the server VM and installs origin/main: the old state must be main's.
# E2E_MAIN_CHECKOUT is a checkout of origin/main (default /tmp/kitchen-e2e-main, made with git worktree add).
# Each check prints `PASS|FAIL|SKIP|INFO <id> <assertion>` and the line it was judged on.
# shellcheck disable=SC2329 # helpers are called by name, through run and want
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MAIN_CO="${E2E_MAIN_CHECKOUT:-/tmp/kitchen-e2e-main}"
CACHE="${E2E_KITCHEN_CACHE:-$HOME/.cache/kitchen-e2e-musl}"
SC_MAIN="$MAIN_CO/bin/linux-amd64/sandcastle"
SC_NEW="$ROOT/bin/linux-amd64/sandcastle"
KITCHEN_MAIN="$CACHE/main-kitchen"
KITCHEN_NEW="$CACHE/branch-kitchen"
MOCK_BIN="$ROOT/bin/linux-amd64/kitchen-mock"

E2E_REMOTE="${E2E_REMOTE:-big}"
SRV="$E2E_REMOTE:${E2E_SRV:-sc-e2e-srv}"
CLI="$E2E_REMOTE:${E2E_CLI:-sc-e2e-cli}"
PREFIX=sc2
AUTH_HOST=auth.sidecar-e2e.test
CIDR_POOL=10.91.0.0/16
TENANT=e2eside
INFRA="$PREFIX-$TENANT"
BOXES_P="$INFRA-boxes"
SERVICES_P="$INFRA-services"
DEFAULT_P="$INFRA-default"
SEED_ZONE=sidecar-e2e.test
DOMAIN="boxes.$TENANT.$SEED_ZONE"
KITCHEN_HOST="kitchen.services.$TENANT"
K="https://$KITCHEN_HOST"
MOCK_HOST="github.default.$TENANT"
ORG=acme
REPO=acme/widgets
OLD1=alice-widgets-1    # issue 1: updated in place with sc port default, then launched again
OLD2=alice-widgets-pr2  # pull request 2: launched again without the update (state c)
NEW=alice-widgets       # the repository: launched only by the new Kitchen
STATE_FILE=/root/.kitchen-boxes-e2e.env

STAMP="$(date -u +%Y%m%d-%H%M%S)"
LOG_DIR="$ROOT/logs/kitchen-boxes-e2e/$STAMP"
LOG="$LOG_DIR/run.log"
RESULTS="$LOG_DIR/results.txt"

die() { echo "e2e-kitchen-boxes: $*" >&2; exit 2; }

srv() { printf '+ srv$ %s\n' "$1" >>"$LOG"; incus exec "$SRV" -- bash -c "set -o pipefail; $1" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }
cli() { printf '+ cli$ %s\n' "$1" >>"$LOG"; incus exec "$CLI" --env HOME=/root --cwd /root -- bash -c "set -o pipefail; $1" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }
in_p() { # <incus project> <instance> <command>: as root in an instance of the install
  printf '+ %s/%s$ %s\n' "$1" "$2" "$3" >>"$LOG"
  incus exec "$SRV" -- incus exec --project "$1" "$2" -- bash -c "set -o pipefail; $3" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"
}
kitchen() { in_p "$SERVICES_P" kitchen "$1"; }
mock() { in_p "$DEFAULT_P" github "$1"; }
browser() { in_p "$DEFAULT_P" browser ". /root/e2e/web.sh; $1"; }
boxroot() { in_p "$BOXES_P" "$1" "$2"; }
# boxuser <box> <command>: as the Box's user, through sc connect, as the Kitchen reaches it.
boxuser() { cli "sc connect -q boxes:$1 -- $(printf '%q' "$2") 2> >(grep -v -e '^Connecting to ' -e '^sc: slow connect ' -e '^known_hosts: update ' >&2)"; }

run() {
  local fn=$1; shift
  rc=0; out="$("$fn" "$@" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ] && grep -qE '^Error: (read|write|dial) tcp .*(connection reset|broken pipe|i/o timeout)' <<<"$out"; then
    rc=0; out="$("$fn" "$@" 2>&1)" || rc=$?
  fi
}
record() {
  local evidence
  evidence="$(printf '%s' "$4" | tr '\n' ' ' | cut -c1-300)"
  printf '%-4s %-5s %s\n      seen: %s\n' "$1" "$2" "$3" "$evidence" | tee -a "$RESULTS"
}
pass() { record PASS "$@"; }
failed() { record FAIL "$@"; }
info() { record INFO "$@"; }
want() { local id=$1 what=$2 evidence=$3; shift 3; if "$@"; then pass "$id" "$what" "$evidence"; else failed "$id" "$what" "$evidence"; fi; }
has() { case "$1" in *"$2"*) return 0 ;; *) return 1 ;; esac; }
hasnt() { ! has "$1" "$2"; }
eq() { [ "$1" = "$2" ]; }
last() { grep -v '^$' <<<"$1" | tail -n 1; }

build() {
  [ -d "$MAIN_CO/.git" ] || [ -f "$MAIN_CO/.git" ] || git -C "$ROOT" worktree add -q --detach "$MAIN_CO" origin/main
  local co name
  for co in "$MAIN_CO" "$ROOT"; do
    (cd "$co" && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o bin/linux-amd64/sandcastle ./cmd/sandcastle) || die "go build in $co"
  done
  (cd "$ROOT" && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o bin/linux-amd64/kitchen-mock ./cmd/kitchen-mock) || die "kitchen-mock"
  # A static musl Kitchen, as the release builds it: a binary linked against this computer's glibc may not start
  # on the Kitchen's Debian 13 Machine.
  for name in main branch; do
    co="$ROOT"; [ "$name" = main ] && co="$MAIN_CO"
    (cd "$co/kitchen" && npm ci --no-audit --no-fund >/dev/null && npm run build >/dev/null) || die "npm build in $co"
    mkdir -p "$CACHE/registry" "$CACHE/target-$name"
    local version commit
    version="$(git -C "$co" describe --tags --always --dirty)"; commit="$(git -C "$co" rev-parse HEAD)"
    docker run --rm -v "$co":/src -v "$CACHE/registry":/usr/local/cargo/registry -v "$CACHE/target-$name":/target \
      -e CARGO_TARGET_DIR=/target -e KITCHEN_VERSION="${version#v}" -e KITCHEN_COMMIT="$commit" rust:alpine \
      sh -c "apk add -q musl-dev >/dev/null && cd /src/kitchen && RUSTUP_TOOLCHAIN=\$(rustup default | cut -d' ' -f1) cargo build -q --release --locked --features embed-assets; rc=\$?; chown -R $(id -u):$(id -g) /target; exit \$rc" ||
      die "the Kitchen of $co"
    install -m 0755 "$CACHE/target-$name/release/kitchen" "$CACHE/$name-kitchen"
    echo "built $CACHE/$name-kitchen from $commit"
  done
}

# put_sc <binary>: the sandcastle binary on both VMs.
put_sc() {
  local bin=$1 sum vm have
  sum="$(sha256sum "$bin" | cut -d' ' -f1)"
  for vm in "$SRV" "$CLI"; do
    incus file push -q --mode 0755 "$bin" "$vm/usr/local/bin/sandcastle.new"
    # shellcheck disable=SC2016 # expands on the VM
    incus exec "$vm" -- sh -c 'mv /usr/local/bin/sandcastle.new /usr/local/bin/sandcastle && for n in sc sc-adm sandcastle-admin; do ln -sf sandcastle /usr/local/bin/$n; done'
    have="$(incus exec "$vm" -- sh -c 'sha256sum /usr/local/bin/sandcastle | cut -d" " -f1')"
    want "$2" "the binary on $vm is $bin" "$have" eq "$have" "$sum"
  done
}

remove_install() {
  run srv "
    export SANDCASTLE_INCUS_PROJECT_PREFIX=$PREFIX
    projects() { incus project list -f csv -c n | sed 's/ (current)//' | grep '^$PREFIX-' || true; }
    incus project show $INFRA >/dev/null 2>&1 && { sc-adm tenant delete $TENANT --yes --purge </dev/null || true; }
    for project in \$(projects); do
      for instance in \$(incus list --project \$project -f csv -c n); do incus delete -f \$instance --project \$project; done
      for image in \$(incus image list --project \$project -f csv -c f); do incus image delete \$image --project \$project; done
      for profile in \$(incus profile list --project \$project -f csv -c n); do
        for device in \$(incus query \"/1.0/profiles/\$profile?project=\$project\" | jq -r '.devices | keys[]'); do incus profile device remove \$profile \$device --project \$project; done
        [ \$profile = default ] || incus profile delete \$profile --project \$project
      done
      for volume in \$(incus storage volume list default --project \$project -f csv -c tn | sed -n 's/^custom,//p'); do incus storage volume delete default \$volume --project \$project; done
      incus project delete \$project
    done
    for network in \$(incus network list -f csv -c n | grep '^$PREFIX-' || true); do incus network delete \$network; done
    for entry in \$(incus config trust list -f csv | grep -e '^sandcastle-' -e '^kitchen-' | cut -d, -f4); do incus config trust remove \$entry; done
    rm -rf /root/.config/sandcastle /root/.sidecar-ingress-e2e.env $STATE_FILE
    echo \"left: projects [\$(projects | tr '\\n' ' ')]\""
  want 1r "the earlier install is removed" "$out" has "$out" "left: projects []"
  cli "rm -rf /root/.config/sandcastle /root/.config/incus /root/.sandcastle.yml /root/.ssh/known_hosts" >/dev/null
}

# The seeded stand-in for a Cloudflare credential, as phase 9 of scripts/e2e-sidecar-ingress.sh: a zone row whose
# token is a dummy, so that a Project Domain can be claimed under it.
seed_zone() {
  srv "command -v sqlite3 >/dev/null || { apt-get update -q >/dev/null; DEBIAN_FRONTEND=noninteractive apt-get install -y -q sqlite3 >/dev/null; }
    a='incus exec --project $PREFIX-infra $PREFIX-auth-app --'
    db=/var/lib/sandcastle/auth/auth.db
    pull() { rm -rf /tmp/e2e-db && mkdir /tmp/e2e-db && for f in auth.db auth.db-wal auth.db-shm; do incus file pull -q --project $PREFIX-infra $PREFIX-auth-app/var/lib/sandcastle/auth/\$f /tmp/e2e-db/ 2>/dev/null; done; [ -s /tmp/e2e-db/auth.db ]; }
    q() { sqlite3 /tmp/e2e-db/auth.db \"\$1\"; }
    pull && [ \"\$(q \"select count(*) from public_dns_zones where zone='$SEED_ZONE'\")\" = 1 ] && { echo seeded-before; exit 0; }
    \$a systemctl stop sandcastle-auth-app
    pull || { \$a systemctl start sandcastle-auth-app; exit 1; }
    now=\$(date -u +%Y-%m-%dT%H:%M:%SZ)
    q \"insert into public_dns_zones (zone, cloudflare_zone, cloudflare_zone_id, encrypted_token, created_by, created_at, updated_at) values ('$SEED_ZONE', '', 'e2e-dummy-zone-id', 'e2e-dummy-not-a-token', 'e2e', '\$now', '\$now')\"
    q 'pragma wal_checkpoint(TRUNCATE)' >/dev/null
    \$a sh -c \"cat >\$db && rm -f \$db-wal \$db-shm\" </tmp/e2e-db/auth.db
    \$a systemctl start sandcastle-auth-app
    n=0; until curl -s -o /dev/null -m 2 http://127.0.0.1:80/healthz; do n=\$((n+1)); [ \$n -lt 30 ] || exit 1; sleep 1; done
    echo seeded-now"
}

load_state() { eval "$(srv "cat $STATE_FILE 2>/dev/null")"; }
# need_sc <binary>: refuse a phase whose install runs another build. Phases 2 and 3 need origin/main, so that the
# old Boxes are made by main; a run stopped after phase 4 has to start again at phase 1.
need_sc() {
  local have
  have="$(incus exec "$SRV" -- sha256sum /usr/local/bin/sandcastle | cut -d' ' -f1)"
  [ "$have" = "$(sha256sum "$1" | cut -d' ' -f1)" ] || die "the server VM does not run $1; start again at phase 1"
}

phase1() {
  echo "== phase 1: a fresh install of origin/main"
  put_sc "$SC_MAIN" 1a
  remove_install
  srv "echo SIM_TOKEN=e2e-sim-\$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \\n') >$STATE_FILE; echo KITCHEN_SIM_TOKEN=e2e-kitchen-\$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \\n') >>$STATE_FILE; chmod 600 $STATE_FILE" >/dev/null
  load_state
  run srv "sc-adm install --prefix $PREFIX --auth-hostname $AUTH_HOST --simulate-github-token $SIM_TOKEN --admin-github-users $TENANT --ingress none --cidr-pool $CIDR_POOL </dev/null"
  want 1b "sc-adm install (origin/main) exits 0" "$(tail -n 3 <<<"$out")" eq "$rc" 0
  srv "incus config device show $PREFIX-auth-app --project $PREFIX-infra | grep -c '^e2eedge:' >/dev/null ||
    incus config device add $PREFIX-auth-app e2eedge proxy listen=tcp:0.0.0.0:80 connect=tcp:127.0.0.1:9444 --project $PREFIX-infra" >/dev/null
  local srv_ip cli_ip
  srv_ip="$(incus exec "$SRV" -- sh -c "ip -4 route get 1.1.1.1 | sed -n 's/.* src \\([0-9.]*\\).*/\\1/p'")"
  cli_ip="$(incus exec "$CLI" -- sh -c "ip -4 route get $srv_ip | sed -n 's/.* src \\([0-9.]*\\).*/\\1/p'")"
  run srv "printf '%s\\n' 'table ip e2e-client' 'delete table ip e2e-client' 'table ip e2e-client {' \\
    ' chain postrouting { type nat hook postrouting priority srcnat; policy accept; ip saddr $cli_ip ip daddr $CIDR_POOL masquerade; }' '}' |
    nft -f - && nft list table ip e2e-client | grep -c masquerade
    sed -i '/ $AUTH_HOST\$/d' /etc/hosts; echo '127.0.0.1 $AUTH_HOST' >>/etc/hosts"
  run cli "sed -i '/ $AUTH_HOST\$/d' /etc/hosts; echo '$srv_ip $AUTH_HOST' >>/etc/hosts; ip route replace $CIDR_POOL via $srv_ip
    # A tailnet the client is on may carry a stale subnet route for the pool (table 52); the static route wins.
    ip rule show | grep -c 'to $CIDR_POOL lookup main' >/dev/null || ip rule add to $CIDR_POOL lookup main priority 5200
    curl -s -o /dev/null -w '%{http_code}' http://$AUTH_HOST/healthz"
  want 1c "/healthz of the Auth App from the client is 200" "$out" eq "$(last "$out")" 200
  local where
  for where in cli srv; do
    "$where" "test -f /root/.ssh/id_ed25519 || { mkdir -p /root/.ssh && ssh-keygen -q -t ed25519 -N '' -C e2e@$where -f /root/.ssh/id_ed25519; }" >/dev/null
    run "$where" "sc login http://$AUTH_HOST --simulate-token $SIM_TOKEN --as $TENANT --skip-setup --ssh-public-key /root/.ssh/id_ed25519.pub"
    want "1d-$where" "sc login as $TENANT on $where" "$(tail -n 1 <<<"$out")" eq "$rc" 0
  done
  # sc login makes the tenant's restricted remote the default of root's Incus client; the operator's commands on
  # the server VM need the local admin socket.
  srv "incus remote switch local && sc config set admin_remote local" >/dev/null
  run seed_zone
  want 1e "[seeded] a Public DNS Zone row $SEED_ZONE with a dummy token" "$out" has "$out" "seeded-"
}

web_helpers() {
  echo "K=$K ORG=$ORG TOKEN=$KITCHEN_SIM_TOKEN MOCK=http://$MOCK_HOST:3000"
  cat <<'EOF'
cd /root/e2e
page() {
  curl -sS -b "$1" "$K$2" | python3 -c '
import re, sys
found = re.search(r"<script data-page=\"app\" type=\"application/json\">(.*?)</script>", sys.stdin.read(), re.S)
print(found.group(1) if found else "{}")'
}
post() { curl -sS -b "$1" -c "$1" -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' "${@:3}" "$K$2"; }
job_end() {
  local n=0 json
  while :; do
    json=$(page "$1" "$2")
    case $(jq -r '.props.job.state // empty' <<<"$json") in done | failed) break ;; esac
    n=$((n + 1)); [ "$n" -lt "${3:-360}" ] || break
    sleep 5
  done
  printf '%s\n' "$json"
}
mockctl() { curl -sS -H 'Content-Type: application/json' "${@:2}" "$MOCK/_mock/$1"; }
signin() { mockctl default-user -d "{\"login\": \"$2\"}" >/dev/null; rm -f "$1"; curl -sS -L -c "$1" -b "$1" -o /dev/null -w '%{http_code} %{url_effective}\n' "$K/auth/github/redirect"; }
EOF
}

# deploy_kitchen <binary on the server VM>: the Kitchen against kitchen-mock, with --launch-domain.
deploy_kitchen() {
  srv "umask 077; printf '%s' kitchenmock-secret >/root/kitchen-e2e-client-secret
    printf '%s\n' 'KITCHEN_PROXY_URL=http://$MOCK_HOST:3000' 'KITCHEN_PROXY_API_KEY=e2e-proxy-key' >/root/kitchen-e2e.env" >/dev/null
  srv "sc-adm kitchen deploy --tenant $TENANT --hostname $KITCHEN_HOST --launch-project boxes --github-org $ORG \
    --auth-hostname $AUTH_HOST --kitchen-binary $1 --admins alice --no-publish --launch-domain $DOMAIN \
    --github-client-id Iv1.kitchenmock --github-client-secret-file /root/kitchen-e2e-client-secret \
    --github-url https://$MOCK_HOST --env-file /root/kitchen-e2e.env </dev/null"
}

phase2() {
  echo "== phase 2: kitchen-mock, the Kitchen of origin/main, its GitHub App and the Box image"
  need_sc "$SC_MAIN"
  load_state
  local m
  for m in github browser; do cli "sc ls --json | jq -e '.machines[]? | select(.name==\"$m\")' >/dev/null || sc create $m" >/dev/null; done
  incus file push -q --mode 0755 "$MOCK_BIN" "$SRV/usr/local/bin/kitchen-mock"
  srv "incus exec --project $DEFAULT_P github -- cloud-init status --wait >/dev/null 2>&1; incus exec --project $DEFAULT_P browser -- cloud-init status --wait >/dev/null 2>&1
    incus exec --project $DEFAULT_P github -- bash -c 'command -v git >/dev/null || { export DEBIAN_FRONTEND=noninteractive; apt-get update -q >/dev/null && apt-get install -y -q git >/dev/null; }; systemctl stop kitchen-mock 2>/dev/null; mkdir -p /var/lib/kitchen-mock'
    incus exec --project $DEFAULT_P browser -- bash -c 'command -v jq >/dev/null || { export DEBIAN_FRONTEND=noninteractive; apt-get update -q >/dev/null && apt-get install -y -q jq >/dev/null; }; mkdir -p /root/e2e'
    incus file push -q /usr/local/bin/kitchen-mock github/usr/local/bin/kitchen-mock --project $DEFAULT_P --mode 0755" >/dev/null
  mock "printf '%s\n' '[Unit]' 'Description=kitchen-mock' '[Service]' 'ExecStart=/usr/local/bin/kitchen-mock -no-tls -listen :3000 -data /var/lib/kitchen-mock' 'Restart=on-failure' '[Install]' 'WantedBy=multi-user.target' >/etc/systemd/system/kitchen-mock.service
    systemctl daemon-reload && systemctl enable -q kitchen-mock && systemctl restart kitchen-mock" >/dev/null
  web_helpers | incus exec "$SRV" -- incus exec --project "$DEFAULT_P" browser -- tee /root/e2e/web.sh >/dev/null
  run browser "n=0; until [ \"\$(curl -s -o /dev/null -w '%{http_code}' https://$MOCK_HOST/_mock/requests)\" = 200 ]; do n=\$((n+1)); [ \$n -lt 30 ] || break; sleep 2; done; mockctl reset -X POST -o /dev/null -w '%{http_code}'"
  want 2a "kitchen-mock answers at https://$MOCK_HOST and resets" "$out" eq "$(last "$out")" 200
  [ -x "$KITCHEN_MAIN" ] || die "$KITCHEN_MAIN is missing: scripts/e2e-kitchen-boxes.sh build"
  incus file push -q --mode 0755 "$KITCHEN_MAIN" "$SRV/root/kitchen-main"
  run deploy_kitchen /root/kitchen-main
  want 2b "sc-adm kitchen deploy (origin/main) with --launch-domain $DOMAIN exits 0" "$(tail -n 4 <<<"$out")" eq "$rc" 0
  # main's caddy-setup leaves a Machine without Caddy, while cloud-init reports success, when the download from
  # cloudsmith fails on first boot (an empty keyring is left behind). That is older than PR #364; it is recorded
  # and repaired so that the steps after it can run.
  local m p
  for m in "$SERVICES_P/kitchen" "$DEFAULT_P/github" "$DEFAULT_P/browser"; do
    p=${m%/*}
    if ! in_p "$p" "${m#*/}" "systemctl is-active -q caddy" >/dev/null 2>&1; then
      run in_p "$p" "${m#*/}" "rm -f /usr/share/keyrings/caddy-stable-archive-keyring.gpg; sh /usr/local/sbin/sandcastle-caddy-setup >/dev/null 2>&1; systemctl is-active caddy"
      info 2b3 "Caddy was missing on $m after its first boot; sandcastle-caddy-setup run again" "$out"
    fi
  done
  # A restricted certificate names the projects that existed at its login: the Launch Project is newer.
  run cli "sc login http://$AUTH_HOST --simulate-token $SIM_TOKEN --as $TENANT --skip-setup --force --ssh-public-key /root/.ssh/id_ed25519.pub && SANDCASTLE_PROJECT=boxes sc ls"
  want 2b2 "after a new sc login the client reaches the Launch Project" "$(tail -n 1 <<<"$out")" eq "$rc" 0
  # With --no-publish nothing listens where the Machine's Caddy proxies its private name to (port 3000).
  kitchen "printf '%s\n' '[Socket]' 'ListenStream=127.0.0.1:3000' '[Install]' 'WantedBy=sockets.target' >/etc/systemd/system/kitchen-e2e-edge.socket
    printf '%s\n' '[Unit]' 'Requires=kitchen-e2e-edge.socket' '[Service]' 'ExecStart=/usr/lib/systemd/systemd-socket-proxyd 127.0.0.1:8080' >/etc/systemd/system/kitchen-e2e-edge.service
    systemctl daemon-reload && systemctl enable -q --now kitchen-e2e-edge.socket" >/dev/null
  run cli "sc project routing boxes"
  info 2c "routing of the Launch Project under origin/main (main has no routing command)" "$out"
  run browser "n=0; until [ \"\$(curl -s -o /dev/null -w '%{http_code}' $K/healthz)\" = 200 ]; do n=\$((n+1)); [ \$n -lt 30 ] || break; sleep 2; done
    signin alice alice
    page alice '/setup/github-app?replace=true' >offer.json; jq -r .props.manifest offer.json >manifest.json
    back=\$(curl -sS -o /dev/null -w '%{redirect_url}' --data-urlencode manifest@manifest.json \"\$(jq -r .props.action offer.json)\")
    curl -sS -b alice -c alice -o /dev/null \"\$back\"; mockctl apps | jq -c '[.[] | select(.installations | length > 0) | .app.owner]'"
  want 2d "the Kitchen's GitHub App is installed on $ORG at the mock" "$out" has "$out" "[\"$ORG\"]"
  run cli "SANDCASTLE_PROJECT=boxes sc incus image alias list --format csv --columns a | grep -c '^kitchen-box-latest\$'"
  if [ "$(last "$out")" = 1 ]; then
    info 2e "kitchen-box-latest is in the Launch Project already; kept" "$out"
  else
    cli "command -v git >/dev/null || { export DEBIAN_FRONTEND=noninteractive; apt-get update -q >/dev/null && apt-get install -y -q git >/dev/null; }" >/dev/null
    # The Box image of origin/main's images/box, built and promoted by the documented script, on the client.
    (cd "$MAIN_CO" && tar -c images/box scripts/box-image.sh) | incus exec "$CLI" -- sh -c 'rm -rf /root/box-src && mkdir /root/box-src && tar -x -C /root/box-src && cd /root/box-src && git init -q && git add -A && git -c user.name=e2e -c user.email=e2e@example.invalid commit -q -m main'
    run cli "cd /root/box-src && SC=sc bash scripts/box-image.sh build --project boxes && SC=sc bash scripts/box-image.sh promote --project boxes"
    want 2e "the Box image of origin/main is built and promoted to kitchen-box-latest" "$(tail -n 3 <<<"$out")" has "$out" "kitchen-box-latest names"
  fi
}

# launch <path> <box>: alice's Launch through the Kitchen, to its end; the job JSON is left in /root/e2e/<box>.json.
launch() {
  browser "signin alice alice >/dev/null; r=\$(post alice $1); job=\$(sed -n 's|^30[23] $K\\(/jobs/[0-9]*\\)\$|\\1|p' <<<\"\$r\")
    [ -n \"\$job\" ] || { echo \"no job: \$r\"; exit 1; }
    job_end alice \$job 360 >$2.json; jq -r '.props.job.state, (.props.job.failure // empty)' $2.json; jq -c .props.links $2.json"
}
box_ip() { srv "incus list --project $BOXES_P -f csv -c 4 '^$1\$' | tr ' ' '\n' | grep -E '^[0-9]+\\.[0-9]+\\.[0-9]+\\.[0-9]+\$' | sed -n 1p"; }
sidecar_ip() { srv "incus list --project $INFRA -f csv -c 4 '^sidecar\$' | tr ' ' '\n' | grep -E '^[0-9]+\\.[0-9]+\\.[0-9]+\\.3\$' | sed -n 1p"; }
# The Box's router (main's box.sh) and T3, as "router=<state> t3=<state> listen=<ports>".
# shellcheck disable=SC2016 # expands on the Box
box_units() {
  boxuser "$1" 'echo "router=$(systemctl --user is-active kitchen-router 2>/dev/null || true) t3=$(systemctl --user is-active kitchen-t3 2>/dev/null || true) listen=$(ss -ltnH | awk "{print \$4}" | grep -E ":(3000|3773)\$" | sort | tr "\n" ,)"'
}
default_key() { srv "echo key=\$(incus config get --project $BOXES_P $1 user.sandcastle.v2.default-port) file=\$(incus exec --project $BOXES_P $1 -- cat /etc/sandcastle/default-port 2>/dev/null)"; }
# ls_default <box>: defaultPort in the path listing, which the Kitchen reads, and in the project:machine form.
ls_default() {
  cli "one=\$(sc ls --json boxes:$1); dir=\$(jq -r '.machines[0].path' <<<\"\$one\" | xargs dirname)
    echo path=\$(sc ls --json \$dir | jq -r '.listings[].entries[] | select(.name==\"$1\") | .defaultPort // \"none\"') machine=\$(jq -r '.machines[0].defaultPort // \"none\"' <<<\"\$one\")"
}
# A test server on the Box's loopback, on <port>, that says e2e-marker-<port>.
test_server() { boxuser "$1" "mkdir -p /tmp/e2e-www$2 && echo e2e-marker-$2 >/tmp/e2e-www$2/index.html; systemctl --user is-active -q e2e-http-$2 || { systemctl --user reset-failed e2e-http-$2 2>/dev/null; systemd-run --user -q --unit e2e-http-$2 python3 -m http.server $2 --bind 127.0.0.1 --directory /tmp/e2e-www$2; }; sleep 1; curl -s -m 5 http://127.0.0.1:$2/"; }
# t3_title: the <title> T3 serves at 127.0.0.1:3773 on the Box, to recognise T3 behind a name.
t3_title() { boxuser "$1" "curl -s -m 10 http://127.0.0.1:3773/ | grep -o '<title>[^<]*</title>' | sed -n 1p"; }

# edge <name> [port]: one HTTPS request to the tenant sidecar for <name>, as "<code> <title or body> <x-sandcastle>".
# A self-signed *.$DOMAIN certificate stands in for the Project Certificate; a push prunes certificate directories
# the Auth App does not know, so it is put back before each try.
edge() {
  local name=$1 port=${2:-443}
  SIP="${SIP:-$(sidecar_ip)}"
  srv "[ -s /root/e2e-boxes/cert.pem ] || { mkdir -p /root/e2e-boxes && cd /root/e2e-boxes && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 7 -subj '/CN=*.$DOMAIN' -addext 'subjectAltName=DNS:*.$DOMAIN,DNS:$DOMAIN' -keyout key.pem -out cert.pem 2>/dev/null; }
    for i in 1 2 3; do
      incus exec --project $INFRA sidecar -- mkdir -p /etc/sandcastle/route/certs/$DOMAIN && incus file push -q /root/e2e-boxes/cert.pem /root/e2e-boxes/key.pem sidecar/etc/sandcastle/route/certs/$DOMAIN/ --project $INFRA && sleep 3
      rm -f /tmp/e2e-b /tmp/e2e-h; code=\$(curl -sk -m 15 -o /tmp/e2e-b -D /tmp/e2e-h -w '%{http_code}' --resolve $name:$port:$SIP https://$name:$port/) && [ \"\$code\" != 000 ] && break
    done
    echo \"\$code \$( (grep -o '<title>[^<]*</title>' /tmp/e2e-b || head -c 120 /tmp/e2e-b) | sed -n 1p | tr '\\n' ' ') \$(grep -i '^x-sandcastle:' /tmp/e2e-h | tr -d '\\r')\""
}
# kitchen_link <box>: the T3 address in a new pairing link the Kitchen gives alice for the Box.
kitchen_link() { browser "signin alice alice >/dev/null; post alice /boxes/$1/pairing >/dev/null; page alice /boxes/$1/pairing | jq -r '.props.links.pairing_url // \"none\"' | sed 's/#.*//'"; }

phase3() {
  echo "== phase 3: two old Boxes, launched by the Kitchen of origin/main"
  need_sc "$SC_MAIN"
  load_state
  local box target
  for box in $OLD1 $OLD2; do
    target="/$REPO/issues/1"; [ "$box" = "$OLD2" ] && target="/$REPO/pull/2"
    cli "sc delete boxes:$box --yes >/dev/null 2>&1 || true" >/dev/null
    run launch "$target" "$box"
    want "3a-$box" "the Launch of $target (origin/main) ends done" "$out" eq "$(sed -n 1p <<<"$out")" "done"
    info "3b-$box" "the Kitchen's links on the job page" "$(last "$out")"
    run default_key "$box"
    want "3c-$box" "an old Box has no default-port key and no /etc/sandcastle/default-port" "$out" eq "$out" "key= file="
    run box_units "$box"
    want "3d-$box" "the router runs on 3000 and T3 on 3773" "$out" router_runs "$out"
    run ls_default "$box"
    info "3e-$box" "sc ls --json defaultPort (origin/main)" "$out"
    test_server "$box" 8123 >/dev/null
    local ip title
    ip="$(box_ip "$box")"
    title="$(t3_title "$box")"
    run browser "curl -s -m 10 http://$ip:3773/ | grep -o '<title>[^<]*</title>' | sed -n 1p"
    want "3f-$box" "T3 answers on the private address http://$ip:3773 ($title)" "$out" eq "$out" "$title"
    run boxuser "$box" "curl -s -m 10 -H 'Host: $box.$DOMAIN' http://127.0.0.1:3000/ | grep -o '<title>[^<]*</title>' | sed -n 1p; curl -s -m 10 -H 'Host: 8123.$box.$DOMAIN' http://127.0.0.1:3000/"
    want "3g-$box" "the router sends $box.$DOMAIN to T3 and 8123.$box.$DOMAIN to port 8123" "$out" eq "$(tr '\n' ' ' <<<"$out")" "$title e2e-marker-8123 "
    run kitchen_link "$box"
    info "3h-$box" "the T3 link on the Kitchen's Box list (origin/main)" "$out"
  done
}

phase4() {
  echo "== phase 4: the install moves to this checkout (state a)"
  load_state
  put_sc "$SC_NEW" 4a
  # sc-adm update installs a GitHub release; there is none of this checkout, so the binary goes into each
  # appliance as scripts/e2e-sidecar-ingress.sh does it.
  run srv "
    want=\$(sha256sum /usr/local/bin/sandcastle | cut -d' ' -f1)
    bin=/usr/local/bin/sandcastle-admin
    for project in \$(incus project list -f csv -c n | sed 's/ (current)//' | grep '^$PREFIX-'); do
      for instance in \$(incus list --project \$project -f csv -c ns | sed -n 's/,RUNNING\$//p'); do
        have=\$(incus exec --project \$project \$instance -- sh -c \"[ -f \$bin ] && [ ! -L \$bin ] && sha256sum \$bin | cut -d' ' -f1\" 2>/dev/null) || continue
        [ \"\$have\" != \"\$want\" ] || { echo \"\$project/\$instance current\"; continue; }
        units=\$(incus exec --project \$project \$instance -- sh -c \"grep -ls \$bin /etc/systemd/system/*.service | xargs -r -n1 basename | tr '\\n' ' '\")
        incus file push -q --mode 0755 /usr/local/bin/sandcastle \$instance\$bin.new --project \$project
        incus exec --project \$project \$instance -- sh -c \"systemctl stop \$units; mv \$bin.new \$bin; systemctl start \$units && sha256sum \$bin | cut -d' ' -f1 | grep -cx \$want >/dev/null\" || { echo \"\$project/\$instance NOT UPDATED\"; exit 1; }
        echo \"\$project/\$instance updated (\$units)\"
      done
    done"
  want 4b "every appliance runs this checkout's binary" "$out" eq "$rc" 0
  run srv "sc-adm tenant payload-sync $TENANT </dev/null"
  want 4c "sc-adm tenant payload-sync $TENANT" "$(tail -n 2 <<<"$out")" eq "$rc" 0
  # sc-adm update --all re-renders every tenant's profiles after the binaries; this is that step.
  run srv "sc-adm tenant rerender $TENANT </dev/null"
  want 4c2 "sc-adm tenant rerender $TENANT" "$(tail -n 1 <<<"$out")" eq "$rc" 0
  run srv "for p in $BOXES_P $SERVICES_P $DEFAULT_P; do incus profile show default --project \$p | grep -c 'security\.[a-z0-9_]*_filtering: \"true\"'; done | tr '\n' ' '"
  want 4c3 "the Machine profile of every Project filters the NIC" "$out" eq "$out" "2 2 2 "
  run srv "incus query '/1.0/instances/$OLD1?project=$BOXES_P' | jq -r '.expanded_devices.eth0 | .[\"security.ipv4_filtering\"] + \" \" + .[\"security.mac_filtering\"]'"
  want 4c4 "$OLD1, running since before the upgrade, has the NIC filters" "$out" eq "$out" "true true"
  run cli "sc project routing boxes"
  # A baseline whose claims start on sidecar-only (#376 on main) leaves the Launch Project there; an older
  # baseline leaves it on machine. Either way the upgrade must not move it.
  want 4d "the Launch Project is still on the routing the baseline gave it (machine, or sidecar-only from #376)" "$out" \
    eval 'has "$out" "routing: machine (project domain $DOMAIN)" || has "$out" "routing: sidecar-only (project domain $DOMAIN)"'
  local box ip title
  for box in $OLD1 $OLD2; do
    ip="$(box_ip "$box")"; title="$(t3_title "$box")"
    run browser "curl -s -m 10 http://$ip:3773/ | grep -o '<title>[^<]*</title>' | sed -n 1p"
    want "4e-$box" "T3 still answers on the private address" "$out" eq "$out" "$title"
    run boxuser "$box" "curl -s -m 10 -H 'Host: $box.$DOMAIN' http://127.0.0.1:3000/ | grep -o '<title>[^<]*</title>' | sed -n 1p"
    want "4f-$box" "the router still sends $box.$DOMAIN to T3" "$out" eq "$out" "$title"
    run ls_default "$box"
    want "4g-$box" "sc ls --json <project path> (the Kitchen's) reports defaultPort 3000 for a Box without the key" "$out" has "$out" "path=3000"
    info "4h-$box" "sc ls --json <project>:<machine> for the same Box" "$out"
  done
}

phase5() {
  echo "== phase 5: kitchen deploy of this checkout moves the Launch Project to the sidecar (state b)"
  need_sc "$SC_NEW"
  load_state
  SIP="$(sidecar_ip)"
  [ -x "$KITCHEN_NEW" ] || die "$KITCHEN_NEW is missing: scripts/e2e-kitchen-boxes.sh build"
  incus file push -q --mode 0755 "$KITCHEN_NEW" "$SRV/root/kitchen-new"
  local before
  run cli "sc project routing boxes"
  before="$out"
  run deploy_kitchen /root/kitchen-new
  want 5a "sc-adm kitchen deploy (this checkout) exits 0" "$(tail -n 3 <<<"$out")" eq "$rc" 0
  if has "$before" "routing: machine"; then
    want 5b "the deploy says it routes the Launch Project through the tenant sidecar" "$(grep -i routing <<<"$out")" has "$out" "through the tenant sidecar"
  else
    info 5b "the Launch Project already routed through the sidecar before the deploy, which leaves it" "$before"
  fi
  run cli "sc project routing boxes"
  # The deploy moves machine to sidecar and leaves sidecar-only, where a baseline with #376 starts the claim.
  want 5c "the Launch Project routes through the sidecar (sidecar, or sidecar-only from #376)" "$out" \
    eval 'has "$out" "routing: sidecar (project domain $DOMAIN)" || has "$out" "routing: sidecar-only (project domain $DOMAIN)"'
  run srv "incus exec --project $INFRA sidecar -- sh -c 'n=0; until grep -q \"$OLD1.$DOMAIN\" /etc/sandcastle/route/table.json 2>/dev/null && grep -q \"$OLD2.$DOMAIN\" /etc/sandcastle/route/table.json; do n=\$((n+1)); [ \$n -lt 90 ] || break; sleep 2; done; systemctl is-active sandcastle-route; grep -c \"$DOMAIN\" /etc/sandcastle/route/table.json'"
  want 5d "the sidecar's Route Table holds both old Boxes" "$out" has "$out" active
  local box title ports
  for box in $OLD1 $OLD2; do
    run boxroot "$box" "n=0; until systemctl is-active -q sandcastle-forwarder; do n=\$((n+1)); [ \$n -lt 60 ] || break; sleep 2; done; systemctl is-active sandcastle-forwarder; ls /etc/sandcastle/ports.d | tr '\\n' ' '"
    ports="$out"
    want "5e-$box" "the pass installed the forwarder with 3000 the only open port" "$ports" grep -qzE '^active\s+3000\s*$' <<<"$ports"
    title="$(t3_title "$box")"
    run edge "$box.$DOMAIN"
    want "5f-$box" "https://$box.$DOMAIN reaches T3 through the sidecar and the router" "$out" has "$out" "200 $title"
    run edge "8123.$box.$DOMAIN"
    want "5g-$box" "the old link https://8123.$box.$DOMAIN fails at the sidecar (no certificate or route for two labels)" "$out" hasnt "$out" "e2e-marker-8123"
    run srv "curl -sk -m 10 --resolve 8123.$box.$DOMAIN:443:$SIP https://8123.$box.$DOMAIN/ 2>&1 >/dev/null; curl -s -m 10 -o /dev/null -w '%{http_code}' --resolve 8123.$box.$DOMAIN:443:$SIP https://8123.$box.$DOMAIN/ 2>&1; echo \" exit=\$?\""
    info "5g-$box" "what the old link answers" "$out"
    run edge "8123-$box.$DOMAIN"
    want "5h-$box" "https://8123-$box.$DOMAIN is 404 port-closed: only 3000 is open" "$out" has "$out" "port-closed"
    run kitchen_link "$box"
    want "5i-$box" "the new Kitchen links the private address http://<ip>:3773 (defaultPort is 3000)" "$out" has "$out" ":3773"
  done
}

phase6() {
  echo "== phase 6: $OLD2 is launched again without the update (state c)"
  load_state
  local title
  run launch "/$REPO/pull/2" "$OLD2"
  want 6a "the Launch (this checkout) ends done" "$out" eq "$(sed -n 1p <<<"$out")" "done"
  run browser "jq -r '.props.phases[].lines[]' $OLD2.json | grep -E 'router stays|default port'"
  want 6b "the step ports says the router stays" "$out" has "$out" "the router stays"
  run box_units "$OLD2"
  want 6c "the router still runs on 3000" "$out" router_runs "$out"
  title="$(t3_title "$OLD2")"
  run edge "$OLD2.$DOMAIN"
  want 6d "https://$OLD2.$DOMAIN reaches T3 through the router" "$out" has "$out" "200 $title"
  test_server "$OLD2" 8123 >/dev/null
  run edge "8123-$OLD2.$DOMAIN"
  want 6e "https://8123-$OLD2.$DOMAIN reaches port 8123" "$out" has "$out" "200 e2e-marker-8123"
  run edge "3773-$OLD2.$DOMAIN"
  want 6f "https://3773-$OLD2.$DOMAIN reaches T3" "$out" has "$out" "200 $title"
  run kitchen_link "$OLD2"
  want 6g "the Kitchen still links the private address" "$out" has "$out" ":3773"
}

router_runs() { has "$1" "router=active t3=active" && has "$1" "127.0.0.1:3000," && has "$1" ":3773,"; }
router_gone() { hasnt "$1" "router=active" && hasnt "$1" ":3000," && has "$1" "t3=active"; }
# checks_updated <box> <id prefix>: a Box whose default port is T3's, after a Launch of this checkout.
checks_updated() {
  local box=$1 id=$2 title
  run box_units "$box"
  want "$id-1" "the router is gone, nothing listens on 3000, and T3 runs" "$out" router_gone "$out"
  title="$(t3_title "$box")"
  run edge "$box.$DOMAIN"
  want "$id-2" "https://$box.$DOMAIN reaches T3 directly" "$out" has "$out" "200 $title"
  if ! has "$out" "200 $title"; then
    # A default-port change starts a pass, so this wait is not expected to run; it records how late the route was.
    local start=$SECONDS
    while ! has "$out" "200 $title" && [ $((SECONDS - start)) -lt 330 ]; do sleep 15; run edge "$box.$DOMAIN"; done
    want "$id-2b" "https://$box.$DOMAIN reaches T3 after the next pass, $((SECONDS - start)) s later" "$out" has "$out" "200 $title"
  fi
  test_server "$box" 8123 >/dev/null
  run edge "8123-$box.$DOMAIN"
  want "$id-3" "https://8123-$box.$DOMAIN reaches a test server on 8123" "$out" has "$out" "200 e2e-marker-8123"
  run edge "$box.$DOMAIN" 8123
  want "$id-4" "https://$box.$DOMAIN:8123 reaches the same server" "$out" has "$out" "200 e2e-marker-8123"
  run edge "9123-$box.$DOMAIN"
  want "$id-5" "a port outside 8000 to 8999 is closed" "$out" has "$out" "port-closed"
  run ls_default "$box"
  want "$id-6" "sc ls --json reports defaultPort 3773 in both forms" "$out" eq "$out" "path=3773 machine=3773"
  run kitchen_link "$box"
  want "$id-7" "the Kitchen links https://$box.$DOMAIN" "$out" has "$out" "https://$box.$DOMAIN"
}

phase7() {
  echo "== phase 7: $OLD1 is updated in place: sc port default, then a Launch"
  load_state
  run cli "sc port default boxes:$OLD1 3773"
  want 7a "sc port default boxes:$OLD1 3773 exits 0" "$out" eq "$rc" 0
  run default_key "$OLD1"
  want 7b "the key and /etc/sandcastle/default-port say 3773" "$out" eq "$out" "key=3773 file=3773"
  run launch "/$REPO/issues/1" "$OLD1"
  want 7c "the Launch (this checkout) ends done" "$out" eq "$(sed -n 1p <<<"$out")" "done"
  info 7d "the Launch's links" "$(last "$out")"
  checks_updated "$OLD1" 7e
}

phase8() {
  echo "== phase 8: a new Box, launched by the Kitchen of this checkout"
  load_state
  cli "sc delete boxes:$NEW --yes >/dev/null 2>&1 || true" >/dev/null
  run launch "/$REPO" "$NEW"
  want 8a "the Launch of the repository ends done" "$out" eq "$(sed -n 1p <<<"$out")" "done"
  info 8b "the Launch's links" "$(last "$out")"
  run default_key "$NEW"
  want 8c "a new Box is created with the key 3773" "$out" has "$out" "key=3773"
  checks_updated "$NEW" 8d
}

summary() {
  local p f
  p=$(grep -c '^PASS' "$RESULTS"); f=$(grep -c '^FAIL' "$RESULTS")
  printf '\n%s PASS, %s FAIL. Results: %s\n' "$p" "$f" "$RESULTS"
  [ "$f" -eq 0 ]
}

main() {
  if [ "${1:-}" = build ]; then build; exit $?; fi
  mkdir -p "$LOG_DIR"; : >"$RESULTS"
  for f in "$SC_MAIN" "$SC_NEW" "$MOCK_BIN"; do [ -x "$f" ] || die "$f is missing: scripts/e2e-kitchen-boxes.sh build"; done
  incus info "$SRV" >/dev/null 2>&1 || die "$SRV is not reachable"
  incus info "$CLI" >/dev/null 2>&1 || die "$CLI is not reachable"
  echo "logs: $LOG_DIR"
  echo "main $(git -C "$MAIN_CO" rev-parse --short HEAD), this checkout $(git -C "$ROOT" rev-parse --short HEAD)" | tee -a "$RESULTS"
  local phases=("$@") n
  [ ${#phases[@]} -gt 0 ] || phases=(1 2 3 4 5 6 7 8)
  for n in "${phases[@]}"; do
    case "$n" in
      [1-8]) "phase$n" ;;
      *) die "no phase $n (1 to 8)" ;;
    esac
  done
  summary
}

main "$@"; exit $?
