#!/usr/bin/env bash
# End-to-end run of sidecar ingress (ADR-0036/0037/0038) on two disposable VMs of an Incus remote: a Sandcastle
# server VM and a client VM. No credentials: the Auth App runs with --ingress none and simulated GitHub, the
# client has no tailnet and reaches the tenant network through a static route via the server VM.
#
#   scripts/e2e-sidecar-ingress.sh            all phases
#   scripts/e2e-sidecar-ingress.sh 3 4        only the phases named (1 and 2 must have passed once)
#   E2E_ZONE=… E2E_CF_TOKEN_FILE=… scripts/e2e-sidecar-ingress.sh 10 11 12   the credentialed phases, only when named
#
# Each check prints `PASS|FAIL|SKIP|INFO <id> <assertion>` and the line it was judged on. A check whose id ends in
# `h` (8h1 …) runs a hand-wired setup, not the product path: see docs/e2e-sc2.md, Phase 35, "Run record and script".
# The run is converging: an install that is there is kept and its appliances get the binary under test
# (E2E_FRESH=1 removes it first), the test Machine is recreated, and every hand-wired file is rewritten.
# shellcheck disable=SC2329 # helpers are called by name, through run and want
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SC_BIN="${SC_BIN:-$ROOT/bin/linux-amd64/sandcastle}"
E2E_REMOTE="${E2E_REMOTE:-big}"
E2E_SRV="${E2E_SRV:-sc-e2e-srv}"
E2E_CLI="${E2E_CLI:-sc-e2e-cli}"
PREFIX="${E2E_PREFIX:-sc2}"
AUTH_HOST="${E2E_AUTH_HOST:-auth.sidecar-e2e.test}"
CIDR_POOL="${E2E_CIDR_POOL:-10.91.0.0/16}"
E2E_USER="${E2E_USER:-e2eside}"
MACHINE="${E2E_MACHINE:-fw1}"
PROJECT=default
# The hand-wired Project Domain of phase 8. It is never claimed in the Auth App and never resolves in DNS.
HAND_DOMAIN="${E2E_HAND_DOMAIN:-default.e2eside.sidecar-e2e.test}"
E2E_FRESH="${E2E_FRESH:-0}"

SRV="$E2E_REMOTE:$E2E_SRV"
CLI="$E2E_REMOTE:$E2E_CLI"
INFRA="$PREFIX-$E2E_USER"
MPROJ="$PREFIX-$E2E_USER-$PROJECT"
STATE_FILE=/root/.sidecar-ingress-e2e.env

STAMP="$(date -u +%Y%m%d-%H%M%S)"
LOG_DIR="$ROOT/logs/sidecar-ingress-e2e/$STAMP"
mkdir -p "$LOG_DIR"
LOG="$LOG_DIR/run.log"
RESULTS="$LOG_DIR/results.txt"
: >"$RESULTS"

die() { echo "e2e-sidecar-ingress: $*" >&2; exit 2; }

# Commands go to the VMs as argv, never through a local shell, so quoting is that of one bash -c.
srv() { printf '+ srv$ %s\n' "$1" >>"$LOG"; incus exec "$SRV" -- bash -c "set -o pipefail; $1" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }
cli() { printf '+ cli$ %s\n' "$1" >>"$LOG"; incus exec "$CLI" --env HOME=/root --cwd /root -- bash -c "set -o pipefail; $1" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }
mach() { printf '+ %s$ %s\n' "$MACHINE" "$1" >>"$LOG"; incus exec "$SRV" -- incus exec --project "$MPROJ" "$MACHINE" -- bash -c "set -o pipefail; $1" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }
side() { printf '+ sidecar$ %s\n' "$1" >>"$LOG"; incus exec "$SRV" -- incus exec --project "$INFRA" sidecar -- bash -c "set -o pipefail; $1" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }

# run <fn> <cmd>: leave the output in $out and the exit code in $rc, without stopping the run.
# A reset of this computer's own connection to the Incus remote is retried once; it says nothing about the VMs.
run() {
  local fn=$1; shift
  rc=0; out="$("$fn" "$@" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ] && grep -qE '^Error: (read|write|dial) tcp .*(connection reset|broken pipe|i/o timeout)' <<<"$out"; then
    echo "   (retry after: $(grep -m1 '^Error:' <<<"$out"))"
    rc=0; out="$("$fn" "$@" 2>&1)" || rc=$?
  fi
}

record() { # status id assertion evidence
  local evidence
  evidence="$(printf '%s' "$4" | tr '\n' ' ' | cut -c1-300)"
  printf '%-4s %-4s %s\n     seen: %s\n' "$1" "$2" "$3" "$evidence" | tee -a "$RESULTS"
}
pass() { record PASS "$@"; }
failed() { record FAIL "$@"; }
skip() { record SKIP "$@"; }
info() { record INFO "$@"; }
want() { # id assertion evidence condition…: PASS when the condition command succeeds
  local id=$1 what=$2 evidence=$3; shift 3
  if "$@"; then pass "$id" "$what" "$evidence"; else failed "$id" "$what" "$evidence"; fi
}
has() { case "$1" in *"$2"*) return 0 ;; *) return 1 ;; esac; }
hasnt() { ! has "$1" "$2"; }
eq() { [ "$1" = "$2" ]; }

machine_ip() { srv "incus list --project $MPROJ -f csv -c 4 '^$MACHINE\$' | tr ' ' '\n' | grep -E '^[0-9]+\\.[0-9]+\\.[0-9]+\\.[0-9]+\$' | sed -n 1p"; }
sidecar_ip() { srv "incus list --project $INFRA -f csv -c 4 '^sidecar\$' | tr ' ' '\n' | grep -E '^[0-9]+\\.[0-9]+\\.[0-9]+\\.3\$' | sed -n 1p"; }
# fwd <ip> <machine header> <port header>: one request to the forwarder from the tenant sidecar, the only peer it
# answers (ADR-0037 decision 6), as "<code> <marker>". fwd_from_srv sends it from the server VM.
fwd_via() { local via=$1; shift; "$via" "curl -s -m 10 -D /tmp/e2e-h -o /tmp/e2e-b -w '%{http_code}' -H 'X-Sandcastle-Machine: $2' -H 'X-Sandcastle-Port: $3' http://$1:61080/; echo \" \$(head -c 200 /tmp/e2e-b | tr '\\n' ' ') \$(grep -i '^x-sandcastle:' /tmp/e2e-h | tr -d '\\r')\""; }
fwd() { fwd_via side "$@"; }
fwd_from_srv() { fwd_via srv "$@"; }

phase0() {
  echo "== phase 0: the binary under test on both VMs"
  [ -x "$SC_BIN" ] || die "SC_BIN $SC_BIN is not an executable (build with: mise run build:linux-amd64)"
  local built vm have
  built="$(sha256sum "$SC_BIN" | cut -d' ' -f1)"
  for vm in "$SRV" "$CLI"; do
    have="$(incus exec "$vm" -- sh -c 'sha256sum /usr/local/bin/sandcastle 2>/dev/null | cut -d" " -f1')"
    if [ "$have" != "$built" ]; then
      incus file push -q --mode 0755 "$SC_BIN" "$vm/usr/local/bin/sandcastle.new"
      # shellcheck disable=SC2016 # expands on the VM
      incus exec "$vm" -- sh -c 'mv /usr/local/bin/sandcastle.new /usr/local/bin/sandcastle && for n in sc sc-adm sandcastle-admin; do ln -sf sandcastle /usr/local/bin/$n; done'
    fi
    have="$(incus exec "$vm" -- sh -c 'sha256sum /usr/local/bin/sandcastle | cut -d" " -f1')"
    want 0a "the binary on $vm is $SC_BIN" "$have" eq "$have" "$built"
  done
  SRV_IP="$(incus exec "$SRV" -- sh -c "ip -4 route get 1.1.1.1 | sed -n 's/.* src \\([0-9.]*\\).*/\\1/p'")"
  [ -n "$SRV_IP" ] || die "no address for $SRV"
  echo "   server VM address $SRV_IP"
}

remove_install() {
  run srv "
    export SANDCASTLE_INCUS_PROJECT_PREFIX=$PREFIX
    projects() { incus project list -f csv -c n | sed 's/ (current)//' | grep '^$PREFIX-' || true; }
    incus project show $INFRA >/dev/null 2>&1 && { sc-adm tenant delete $E2E_USER --yes --purge </dev/null || true; }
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
    for entry in \$(incus config trust list -f csv | grep '^sandcastle-' | cut -d, -f4); do incus config trust remove \$entry; done
    rm -rf /root/.config/sandcastle $STATE_FILE
    echo \"left: projects [\$(projects | tr '\\n' ' ')]\""
  run cli "rm -rf /root/.config/sandcastle /root/.config/incus /root/.sandcastle.yml /root/.ssh/known_hosts"
}

# Appliances keep the binary they were deployed with: move the binary under test into each of them.
sync_appliances() {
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
  want 1b "every appliance runs the binary under test" "$out" eq "$rc" 0
  if srv "incus project show $INFRA >/dev/null 2>&1" >/dev/null; then
    run srv "sc-adm tenant payload-sync $E2E_USER </dev/null"
    want 1b2 "sc-adm tenant payload-sync writes this binary's /.sc platform payload" "$out" eq "$rc" 0
    # What sc-adm update --all does after the binaries: without it a tenant made by an older release keeps
    # that release's Machine profile, with no NIC filters and no forwarder in cloud-init.
    run srv "sc-adm tenant rerender $E2E_USER </dev/null"
    want 1b3 "sc-adm tenant rerender brings the tenant's Machine profiles to this binary" "$(tail -n 1 <<<"$out")" eq "$rc" 0
  fi
}

phase1() {
  echo "== phase 1: install with --ingress none and simulated GitHub"
  [ "$E2E_FRESH" != 1 ] || remove_install
  srv "[ -s $STATE_FILE ] || echo SIM_TOKEN=e2e-sim-\$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \\n') >$STATE_FILE" >/dev/null
  SIM_TOKEN="$(srv ". $STATE_FILE; echo \$SIM_TOKEN")"
  if srv "incus project show $PREFIX-infra >/dev/null 2>&1" >/dev/null; then
    info 1a "install $PREFIX is there already; kept" "$PREFIX-infra exists"
    sync_appliances
  else
    run srv "sc-adm install --prefix $PREFIX --auth-hostname $AUTH_HOST --simulate-github-token $SIM_TOKEN --admin-github-users $E2E_USER --ingress none --cidr-pool $CIDR_POOL </dev/null"
    want 1a "sc-adm install --ingress none --simulate-github-token exits 0" "$(tail -n 3 <<<"$out")" eq "$rc" 0
  fi
  srv "incus config device show $PREFIX-auth-app --project $PREFIX-infra | grep -c '^e2eedge:' >/dev/null ||
    incus config device add $PREFIX-auth-app e2eedge proxy listen=tcp:0.0.0.0:80 connect=tcp:127.0.0.1:9444 --project $PREFIX-infra" >/dev/null
  run srv "incus exec --project $PREFIX-infra $PREFIX-auth-app -- systemctl is-active sandcastle-auth-app"
  want 1c "sandcastle-auth-app is active" "$out" eq "$out" active
  # Machines route 10.0.0.0/8 to the sidecar (DHCP option 121), so a reply to the client's 10.x address would go
  # there. Masquerading the client to the bridge gateway stands in for what the sidecar does for tailnet peers.
  CLI_IP="$(incus exec "$CLI" -- sh -c "ip -4 route get $SRV_IP | sed -n 's/.* src \\([0-9.]*\\).*/\\1/p'")"
  run srv "printf '%s\\n' 'table ip e2e-client' 'delete table ip e2e-client' 'table ip e2e-client {' \\
    ' chain postrouting { type nat hook postrouting priority srcnat; policy accept; ip saddr $CLI_IP ip daddr $CIDR_POOL masquerade; }' '}' |
    nft -f - && nft list table ip e2e-client | grep -c masquerade"
  want 1e "the server VM masquerades the client ($CLI_IP) towards $CIDR_POOL" "$out" eq "$(last "$out")" 1
  run cli "
    sed -i '/ $AUTH_HOST\$/d; / $E2E_SRV\$/d' /etc/hosts
    echo '$SRV_IP $AUTH_HOST' >>/etc/hosts; echo '$SRV_IP $E2E_SRV' >>/etc/hosts
    ip route replace $CIDR_POOL via $SRV_IP
    curl -s -o /dev/null -w '%{http_code}' http://$AUTH_HOST/healthz"
  want 1d "/healthz of the Auth App from the client is 200" "$out" eq "$(last "$out")" 200
}
last() { grep -v '^$' <<<"$1" | tail -n 1; }

phase2() {
  echo "== phase 2: login from the client, the tenant and a Machine"
  SIM_TOKEN="${SIM_TOKEN:-$(srv ". $STATE_FILE; echo \$SIM_TOKEN")}"
  cli "test -f /root/.ssh/id_ed25519 || { mkdir -p /root/.ssh && ssh-keygen -q -t ed25519 -N '' -C e2e@cli -f /root/.ssh/id_ed25519; }" >/dev/null
  run cli "sc login http://$AUTH_HOST --simulate-token $SIM_TOKEN --as $E2E_USER --skip-setup --ssh-public-key /root/.ssh/id_ed25519.pub"
  want 2a "sc login --simulate-token --skip-setup exits 0" "$(tail -n 2 <<<"$out")" eq "$rc" 0
  run cli "sc tenant list"
  want 2b "the tenant $E2E_USER exists" "$out" has "$out" "$E2E_USER"
  run cli "sc delete $MACHINE --yes >/dev/null 2>&1; sc create $MACHINE"
  want 2c "sc create $MACHINE (default image) exits 0" "$(tail -n 2 <<<"$out")" eq "$rc" 0
  run srv "n=0; until incus exec --project $MPROJ $MACHINE -- cloud-init status --wait >/dev/null 2>&1; do n=\$((n+1)); [ \$n -lt 60 ] || exit 1; sleep 5; done; incus list --project $MPROJ -f csv -c ns '^$MACHINE\$'"
  want 2d "the Machine is RUNNING and cloud-init is done" "$out" has "$out" "$MACHINE,RUNNING"
  MIP="$(machine_ip)"
  SIP="$(sidecar_ip)"
  info 2e "addresses" "machine $MIP, sidecar $SIP"
  run cli "sc connect $MACHINE -- 'echo reached-\$(hostname -s)'"
  want 2f "sc connect reaches the Machine (client route via the server VM)" "$(last "$out")" has "$out" "reached-$MACHINE"
}

phase3() {
  echo "== phase 3: forwarder, open list, sc port, sc-port"
  run mach "systemctl is-active sandcastle-forwarder.service"
  want 3a "sandcastle-forwarder.service is active" "$out" eq "$out" active
  run mach "ss -ltnH 'sport = :61080'"
  want 3b "the forwarder listens on 61080" "$out" has "$out" ":61080"
  run mach "ls /etc/sandcastle/ports.d; stat -c '%U %a' /etc/sandcastle/ports.d"
  want 3c "ports.d holds the default port 3000" "$out" grep -qx 3000 <<<"$out"
  run cli "sc port open $MACHINE 8123"
  want 3d "sc port open $MACHINE 8123 lists 8123" "$out" has "$out" "8123"
  run cli "sc port list $MACHINE"
  want 3e "sc port list shows 3000 and 8123" "$out" has "$out" "open ports 3000 8123"
  run cli "sc port close $MACHINE 8123"
  want 3f "sc port close removes 8123" "$out" hasnt "$out" "8123"
  run cli "sc port open $MACHINE 8123"
  run cli "sc connect $MACHINE -- 'command -v sc-port'"
  want 3g "a non-interactive ssh command (sc connect m -- cmd) finds sc-port on PATH" "$out" has "$out" "/sc-port"
  run mach "login=\$(getent passwd 2000 | cut -d: -f1); for shell in 'bash -c' 'bash -lc' 'bash -ic'; do printf '%s: %s; ' \"\$shell\" \"\$(su - \$login -c \"\$shell 'command -v sc-port || echo missing'\" 2>/dev/null | tail -n1)\"; done"
  info 3h "where the login user's shells find sc-port" "$out"
  run cli "sc connect $MACHINE -- '/.sc/platform/bin/sc-port open 8124 && /.sc/platform/bin/sc-port list'"
  want 3i "sc-port open 8124 (by path) as the login user, over ssh" "$out" grep -qx 8124 <<<"$out"
  run mach "cd /etc/sandcastle/ports.d && ls | tr '\\n' ' ' && [ \"\$(stat -c %U 8124)\" = \"\$(stat -c %U .)\" ] && echo owner-as-ports.d"
  want 3j "ports.d has 8124, owned like ports.d (the login user)" "$out" grep -q ' 8124 .*owner-as-ports.d' <<<" $out"
  run cli "sc connect $MACHINE -- '/.sc/platform/bin/sc-port url 8124'"
  want 3k "sc-port url 8124 without a Project Domain says there is no domain" "$out" has "$out" "has no domain"
  run cli "sc port default $MACHINE"
  want 3l "sc port default with no key prints 3000 as Sandcastle's default" "$out" has "$out" "default port 3000 (Sandcastle's default)"
  run cli "sc port default $MACHINE 8123"
  want 3m "sc port default $MACHINE 8123 reports 8123" "$out" has "$out" "default port 8123"
  run srv "incus config get --project $MPROJ $MACHINE user.sandcastle.v2.default-port; incus exec --project $MPROJ $MACHINE -- cat /etc/sandcastle/default-port"
  want 3n "the key and /etc/sandcastle/default-port both hold 8123" "$out" eq "$out" "$(printf '8123\n8123')"
  run cli "sc port default $MACHINE default"
  run srv "incus config get --project $MPROJ $MACHINE user.sandcastle.v2.default-port; incus exec --project $MPROJ $MACHINE -- sh -c 'test -e /etc/sandcastle/default-port && echo file-left || echo no-file'"
  want 3o "sc port default $MACHINE default unsets the key and removes the file" "$out" eq "$(printf '%s' "$out" | tr -d '\n')" "no-file"
}

phase4() {
  echo "== phase 4: data path through the forwarder"
  MIP="${MIP:-$(machine_ip)}"
  run mach "systemctl stop e2e-http-8123 2>/dev/null; systemctl reset-failed e2e-http-8123 2>/dev/null
    mkdir -p /tmp/e2e-www && echo e2e-marker-8123 >/tmp/e2e-www/index.html
    systemd-run --unit e2e-http-8123 python3 -m http.server 8123 --bind 127.0.0.1 --directory /tmp/e2e-www
    n=0; until ss -ltnH 'sport = :8123' | grep -c 127.0.0.1 >/dev/null; do n=\$((n+1)); [ \$n -lt 20 ] || exit 1; sleep 0.5; done; ss -ltnH 'sport = :8123'"
  want 4a "a test server listens on 127.0.0.1:8123 only" "$out" has "$out" "127.0.0.1:8123"
  run fwd "$MIP" "$MACHINE" 8123
  want 4b "header-addressed request from the sidecar to $MIP:61080 reaches 127.0.0.1:8123" "$out" has "$out" "200 e2e-marker-8123"
  run fwd_from_srv "$MIP" "$MACHINE" 8123
  want 4b2 "the same request from the server VM, not the sidecar, gets 403" "$out" has "$out" "403 "
  run fwd "$MIP" "$MACHINE" 8125
  want 4c "a closed port gives 404 with X-Sandcastle: port-closed" "$out" has "$out" "port-closed"
  want 4c2 "the closed-port 404 names sc-port open" "$out" has "$out" "sc-port open 8125"
  run fwd "$MIP" "not-$MACHINE" 8123
  want 4d "a wrong X-Sandcastle-Machine gives 421" "$out" has "$out" "421"
  run fwd "$MIP" "$MACHINE" 3000
  info 4e "the open default port with nothing listening" "$out"
}

phase5() {
  echo "== phase 5: NIC filtering"
  run srv "incus query '/1.0/instances/$MACHINE?project=$MPROJ' | jq -c '.expanded_devices.eth0'"
  want 5a "the Machine NIC sets security.ipv4_filtering" "$out" has "$out" '"security.ipv4_filtering":"true"'
  want 5b "the Machine NIC sets security.mac_filtering" "$out" has "$out" '"security.mac_filtering":"true"'
  run srv "incus query '/1.0/instances/sidecar?project=$INFRA' | jq -c '.expanded_devices | to_entries[] | select(.value.type==\"nic\") | .value'"
  want 5c "the sidecar NIC is not filtered" "$out" hasnt "$out" "filtering"
  MIP="${MIP:-$(machine_ip)}"
  SIP="${SIP:-$(sidecar_ip)}"
  local spoof="${MIP%.*}.250"
  run mach "curl -sk -m 5 -o /dev/null -w '%{http_code}' https://$SRV_IP:8443/1.0"
  want 5d "control: from its own address the Machine reaches the host's :8443" "$out" eq "$(last "$out")" 200
  run mach "ip addr add $spoof/32 dev eth0 2>/dev/null; curl -sk -m 5 --interface $spoof -o /dev/null -w '%{http_code}' https://$SRV_IP:8443/1.0; ip addr del $spoof/32 dev eth0"
  want 5e "spoofing the unused $spoof gets no answer" "$out" eq "$(last "$out")" 000
  run mach "ip addr add $SIP/32 dev eth0 2>/dev/null; curl -sk -m 5 --interface $SIP -o /dev/null -w '%{http_code}' https://$SRV_IP:8443/1.0; ip addr del $SIP/32 dev eth0"
  want 5f "spoofing the sidecar's $SIP gets no answer" "$out" eq "$(last "$out")" 000
  srv "ip neigh flush to $SIP; ip neigh flush to $spoof" >/dev/null
  run srv "incus exec --project $INFRA sidecar -- sh -c 'cat /proc/net/arp' ; ip neigh show to $SIP"
  info 5g "neighbour entries for the sidecar after the spoof" "$out"
}

phase6() {
  echo "== phase 6: sc host, and a restart keeps the DHCP address"
  MIP="${MIP:-$(machine_ip)}"
  run cli "sc host $MACHINE"
  want 6a "sc host $MACHINE prints the address $MIP" "$out" has "$out" "$MIP"
  run cli "sc host --ip $MACHINE"
  want 6b "sc host --ip $MACHINE prints only $MIP" "$out" eq "$(last "$out")" "$MIP"
  run cli "sc stop $MACHINE"
  run cli "sc host $MACHINE"
  want 6c "sc host on a stopped Machine prints no address" "$out" hasnt "$out" "$MIP"
  run cli "sc host --ip $MACHINE"
  want 6d "sc host --ip on a stopped Machine fails and says so" "$out (rc $rc)" has "$out" "has no address"
  run cli "sc start $MACHINE"
  run srv "n=0; until incus list --project $MPROJ -f csv -c 4 '^$MACHINE\$' | grep -c eth0 >/dev/null; do n=\$((n+1)); [ \$n -lt 60 ] || exit 1; sleep 2; done"
  local after; after="$(machine_ip)"
  want 6e "the Machine keeps its DHCP address $MIP after stop/start" "$after" eq "$after" "$MIP"
  run mach "n=0; until systemctl is-active -q sandcastle-forwarder; do n=\$((n+1)); [ \$n -lt 30 ] || break; sleep 2; done; systemctl is-active sandcastle-forwarder; systemctl restart e2e-http-8123 2>/dev/null || systemd-run --unit e2e-http-8123 python3 -m http.server 8123 --bind 127.0.0.1 --directory /tmp/e2e-www"
  run mach "mkdir -p /tmp/e2e-www; echo e2e-marker-8123 >/tmp/e2e-www/index.html; systemctl is-active e2e-http-8123 || { systemctl reset-failed e2e-http-8123; systemd-run --unit e2e-http-8123 python3 -m http.server 8123 --bind 127.0.0.1 --directory /tmp/e2e-www; }; sleep 1"
  run fwd "$MIP" "$MACHINE" 8123
  want 6f "after the restart the forwarder and open list still reach 8123" "$out" has "$out" "200 e2e-marker-8123"
}

phase7() {
  echo "== phase 7: project routing"
  run cli "sc project routing $PROJECT"
  want 7a "sc project routing $PROJECT reads machine" "$out" has "$out" "routing: machine"
  run cli "sc project routing $PROJECT sidecar"
  want 7b "setting sidecar without a Project Domain is refused" "$out (rc $rc)" test "$rc" -ne 0
  run cli "sc project routing $PROJECT"
  want 7c "the refused flip left routing at machine" "$out" has "$out" "routing: machine"
  run cli "sc project set-domain $PROJECT default.$E2E_USER.unzoned-e2e.test"
  info 7d "sc project set-domain without a Public DNS Zone (no Cloudflare)" "$out (rc $rc)"
}

# A chunked event stream of five ticks, one a second, on 127.0.0.1:8126 of the Machine.
STREAM_SERVER="$(cat <<'PY'
import http.server, time
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Transfer-Encoding', 'chunked')
        self.end_headers()
        for i in range(5):
            line = ('data: tick %d\n\n' % i).encode()
            self.wfile.write(b'%x\r\n%s\r\n' % (len(line), line))
            self.wfile.flush()
            time.sleep(1)
        self.wfile.write(b'0\r\n\r\n')
http.server.ThreadingHTTPServer(('127.0.0.1', 8126), H).serve_forever()
PY
)"

# The product path installs the proxy when a Project flips to sidecar routing, which needs a claimed Project
# Domain, which needs a Public DNS Zone (Cloudflare). Here the same binary runs on the sidecar by hand.
phase8() {
  echo "== phase 8: sidecar route proxy, hand-wired (self-signed certificate, hand-written Route Table)"
  MIP="${MIP:-$(machine_ip)}"
  SIP="${SIP:-$(sidecar_ip)}"
  local D="$HAND_DOMAIN"
  # Phase 9 of an earlier run leaves the product proxy on :443: a tenant flipped back to machine keeps its proxy.
  # The Auth App restarts a stopped product proxy on its next pass, so it is masked for this phase. Phase 9 starts
  # from an empty route directory and lets the Auth App start it again; a proxy running while that directory is
  # replaced keeps a read-only view of it.
  side "systemctl mask --runtime --now sandcastle-route.service >/dev/null 2>&1; true" >/dev/null
  run side "/usr/local/bin/sandcastle-admin sidecar route --help | sed -n 1p"
  want 8h1 "the sidecar's binary has sidecar route" "$out" has "$out" "HTTPS proxy"
  run side "command -v nft || { DEBIAN_FRONTEND=noninteractive apt-get install -y -q nftables >/dev/null 2>&1 || { apt-get update -q >/dev/null && DEBIAN_FRONTEND=noninteractive apt-get install -y -q nftables >/dev/null; }; command -v nft; }"
  want 8h2 "nft is on the sidecar" "$out" has "$out" "/nft"
  run srv "set -e; d=\$(mktemp -d); cd \$d
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 7 -subj '/CN=*.$D' -addext 'subjectAltName=DNS:*.$D,DNS:$D' -keyout key.pem -out cert.pem 2>/dev/null
    cp cert.pem /root/e2e-hand-ca.pem
    cat >table.json <<EOF
{\"version\": \"e2e-hand-$STAMP\", \"routes\": [
  {\"name\": \"$MACHINE.$D\", \"machine\": \"$MACHINE\", \"address\": \"$MIP\", \"port\": 8123, \"derived\": true},
  {\"name\": \"alias-$MACHINE.$D\", \"machine\": \"$MACHINE\", \"address\": \"$MIP\", \"port\": 8123}
]}
EOF
    cat >route.nft <<EOF
table ip sandcastle-route
delete table ip sandcastle-route
table ip sandcastle-route {
	chain prerouting {
		type nat hook prerouting priority dstnat; policy accept;
		ip daddr $SIP tcp dport 1024-32767 tcp dport != { 53, 9443 } dnat to $SIP:443
	}
}
EOF
    incus exec --project $INFRA sidecar -- mkdir -p /etc/sandcastle/route/certs/$D
    incus file push -q cert.pem key.pem sidecar/etc/sandcastle/route/certs/$D/ --project $INFRA
    incus file push -q table.json sidecar/etc/sandcastle/route/table.json --project $INFRA
    incus file push -q route.nft sidecar/etc/sandcastle-route.nft --project $INFRA
    rm -rf \$d; echo written"
  want 8h3 "certificate, Route Table and nft ruleset are on the sidecar" "$out" has "$out" written
  run side "nft -f /etc/sandcastle-route.nft && nft list table ip sandcastle-route | grep dnat
    systemctl stop e2e-sidecar-route 2>/dev/null; systemctl reset-failed e2e-sidecar-route 2>/dev/null
    ss -ltnH 'sport = :443' | grep -c . >/dev/null && { echo 'port 443 is taken:'; ss -ltnpH 'sport = :443'; exit 1; }
    systemd-run --unit e2e-sidecar-route /usr/local/bin/sandcastle-admin sidecar route --listen $SIP:443 --http-listen $SIP:80
    n=0; until [ \"\$(cat /etc/sandcastle/route/served-version 2>/dev/null)\" = e2e-hand-$STAMP ]; do n=\$((n+1)); [ \$n -lt 20 ] || exit 1; sleep 0.5; done
    echo served \$(cat /etc/sandcastle/route/served-version)"
  want 8h4 "the proxy runs on $SIP:443 and reports the table version it serves" "$out" has "$out" "served e2e-hand-$STAMP"
  local c="curl -s -m 10 --cacert /root/e2e-hand-ca.pem -o /tmp/e2e-b -D /tmp/e2e-h -w '%{http_code}'"
  local tail="; echo \" \$(head -c 200 /tmp/e2e-b | tr '\\n' ' ') \$(grep -i '^x-sandcastle:' /tmp/e2e-h | tr -d '\\r')\""
  run srv "$c --resolve $MACHINE.$D:443:$SIP https://$MACHINE.$D/ $tail"
  want 8h5 "https://$MACHINE.$D (TLS on the sidecar, verified) reaches 8123 via the forwarder" "$out" has "$out" "200 e2e-marker-8123"
  run srv "$c --resolve 8123-$MACHINE.$D:443:$SIP https://8123-$MACHINE.$D/ $tail"
  want 8h6 "the port name https://8123-$MACHINE.$D reaches 8123" "$out" has "$out" "200 e2e-marker-8123"
  run srv "$c --resolve $MACHINE.$D:8123:$SIP https://$MACHINE.$D:8123/ $tail"
  want 8h7 "the URL port https://$MACHINE.$D:8123 reaches 8123 through the nft dnat" "$out" has "$out" "200 e2e-marker-8123"
  run srv "$c --resolve ghost.$D:443:$SIP https://ghost.$D/ $tail"
  want 8h8 "an unknown name under the domain gets the proxy's 404" "$out" has "$out" "404 sandcastle: no route for this name"
  run srv "$c --resolve 8125-$MACHINE.$D:443:$SIP https://8125-$MACHINE.$D/ $tail"
  want 8h9 "a closed port name gets the forwarder's 404 port-closed" "$out" has "$out" "port-closed"
  run srv "curl -s -m 10 -o /dev/null -w '%{http_code} %{redirect_url}' --resolve $MACHINE.$D:80:$SIP http://$MACHINE.$D/x"
  want 8h10 "plain HTTP on :80 redirects to HTTPS" "$out" has "$out" "308 https://$MACHINE.$D/x"
  run srv "curl -s -m 10 -k -o /dev/null -w '%{http_code}' --resolve other.example.test:443:$SIP https://other.example.test/; echo \" rc=\$?\""
  info 8h11 "a name no certificate covers" "$out"
  run srv "$c --resolve alias-$MACHINE.$D:443:$SIP https://alias-$MACHINE.$D/ $tail"
  want 8h12 "an alias route reaches its port" "$out" has "$out" "200 e2e-marker-8123"
  run srv "$c --resolve 8123-alias-$MACHINE.$D:443:$SIP https://8123-alias-$MACHINE.$D/ $tail"
  want 8h13 "a port name on an alias is not routed (404)" "$out" has "$out" "404"
  run cli "curl -s -m 10 -k -o /dev/null -w '%{http_code}' --resolve $MACHINE.$D:443:$SIP https://$MACHINE.$D/"
  want 8h14 "the client VM reaches the same name through its route" "$out" eq "$(last "$out")" 200
  run mach "mkdir -p /etc/sandcastle && echo $D >/etc/sandcastle/project-domain; /.sc/platform/bin/sc-port url 8124 2>&1"
  want 8h15 "sc-port url 8124 prints https://8124-$MACHINE.$D once a domain file is there" "$out" has "$out" "https://8124-$MACHINE.$D"
  run mach "echo $(base64 -w0 <<<"$STREAM_SERVER") | base64 -d >/tmp/e2e-stream.py
    systemctl stop e2e-stream-8126 2>/dev/null; systemctl reset-failed e2e-stream-8126 2>/dev/null
    systemd-run --unit e2e-stream-8126 python3 /tmp/e2e-stream.py >/dev/null && /.sc/platform/bin/sc-port open 8126 >/dev/null && sleep 1 && echo started"
  run srv "curl -sN -m 20 --cacert /root/e2e-hand-ca.pem --resolve 8126-$MACHINE.$D:443:$SIP https://8126-$MACHINE.$D/ -o /tmp/e2e-stream -w '%{time_starttransfer} %{time_total}'; echo \" ticks=\$(grep -c tick /tmp/e2e-stream)\""
  # shellcheck disable=SC2016 # awk's own fields
  want 8h16 "an event stream through both hops arrives as written: first byte long before the 5 s end, 5 ticks" "$out" awk '{ exit !($1 < 2.5 && $2 >= 4 && $3 == "ticks=5") }' <<<"$out"
  mach "rm -f /etc/sandcastle/project-domain" >/dev/null
  side "systemctl stop e2e-sidecar-route; rm -rf /etc/sandcastle/route/certs/$D /etc/sandcastle/route/served-version /etc/sandcastle/route/table.json
    systemctl unmask --runtime sandcastle-route.service >/dev/null 2>&1; true" >/dev/null
}

# The product path of phase 8 with two seeded stand-ins for credentials: a Public DNS Zone row whose Cloudflare
# token is a dummy (so set-domain can claim), and a self-signed certificate in the sidecar's certificate
# directory (Let's Encrypt cannot issue without DNS). Everything else is the product: set-domain, the routing
# flip, the Auth App's push of the proxy, nft ruleset, Route Table and project-domain file.
SEED_ZONE="${E2E_SEED_ZONE:-sidecar-e2e.test}"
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

phase9() {
  echo "== phase 9: the product path of sidecar routing, with a seeded zone row and a self-signed certificate"
  MIP="${MIP:-$(machine_ip)}"
  SIP="${SIP:-$(sidecar_ip)}"
  local D="$HAND_DOMAIN"
  side "systemctl stop e2e-sidecar-route sandcastle-route.service 2>/dev/null; systemctl reset-failed e2e-sidecar-route 2>/dev/null; rm -rf /etc/sandcastle/route /etc/sandcastle-route.nft; nft delete table ip sandcastle-route 2>/dev/null; true" >/dev/null
  mach "rm -f /etc/sandcastle/project-domain" >/dev/null
  run seed_zone
  want 9s1 "[seeded] a Public DNS Zone row $SEED_ZONE with a dummy token" "$out" has "$out" "seeded-"
  run cli "sc project set-domain $PROJECT $D"
  want 9a "sc project set-domain $PROJECT $D claims the Project Domain" "$out (rc $rc)" eq "$rc" 0
  want 9a1 "set-domain prints the routing the fresh claim starts on (#376)" "$out" has "$out" "routing: "
  run cli "sc project routing $PROJECT sidecar"
  want 9b "sc project routing $PROJECT sidecar flips the Project" "$out (rc $rc)" eq "$rc" 0
  run cli "sc project routing $PROJECT"
  want 9c "sc project routing reads sidecar with the domain" "$out" has "$out" "routing: sidecar (project domain $D)"
  # The tenant's Projects share one bridge, so sidecar routing needs the NIC filters on all of them (ADR-0037
  # decision 7). $SIB stands for a Project that an older release left unfiltered, then for a hand-built profile.
  local SIB=nicsib SIBP="$INFRA-nicsib" unfilter filters
  unfilter="incus profile device unset default eth0 security.ipv4_filtering --project $SIBP && incus profile device unset default eth0 security.mac_filtering --project $SIBP"
  filters="incus profile show default --project $SIBP | grep -c '_filtering: \"true\"'"
  cli "sc project list | grep -cw $SIB >/dev/null || sc project create $SIB" >/dev/null
  run srv "$unfilter; $filters"
  want 9c1 "[hand] Project $SIB of the same tenant has an unfiltered Machine NIC, as an older release left it" "$out" eq "$(last "$out")" 0
  run cli "sc project routing $PROJECT sidecar"
  want 9c2 "setting sidecar again re-renders the sibling Project" "$out (rc $rc)" has "$out" "re-rendered the profiles of $SIB"
  run srv "$filters"
  want 9c3 "the sibling's Machine profile has both NIC filters" "$out" eq "$out" 2
  run srv "incus profile unset default user.sandcastle.kind --project $SIBP && $unfilter"
  run cli "sc project routing $PROJECT sidecar"
  want 9c4 "[hand] with a hand-built unfiltered profile in the sibling, sidecar routing is refused and names the fix" "$out (rc $rc)" has "$out" "incus profile device set default eth0 security.ipv4_filtering=true security.mac_filtering=true --project $SIBP"
  run srv "incus profile device set default eth0 security.ipv4_filtering=true security.mac_filtering=true --project $SIBP"
  run cli "sc project routing $PROJECT sidecar"
  want 9c5 "after the named fix, sidecar routing is accepted and renders nothing" "$out (rc $rc)" eq "$rc $(has "$out" re-rendered && echo rendered)" "0 "
  srv "incus profile set default user.sandcastle.kind=profile --project $SIBP" >/dev/null
  cli "sc project delete $SIB --yes" >/dev/null
  # Another Project of the tenant may be on the sidecar already, so a table is not enough: wait for this one's.
  run side "n=0; until systemctl is-active -q sandcastle-route.service && grep -qs '\"$MACHINE.$D\"' /etc/sandcastle/route/table.json && grep -qs \"\\\"\$(cat /etc/sandcastle/route/served-version)\\\"\" /etc/sandcastle/route/table.json; do n=\$((n+1)); [ \$n -lt 90 ] || { systemctl status sandcastle-route.service --no-pager | tail -n 5; exit 1; }; sleep 2; done
    echo unit=\$(systemctl is-active sandcastle-route.service) served=\$(cat /etc/sandcastle/route/served-version) table=\$(grep -o '\"version\": *\"[^\"]*\"' /etc/sandcastle/route/table.json)"
  want 9d "the Auth App installed sandcastle-route.service on the sidecar and it serves the pushed table" "$out" grep -qE 'unit=active served=([0-9a-f]+) table="version": *"\1"' <<<"$out"
  run side "cat /etc/sandcastle/route/table.json"
  want 9e "the pushed Route Table routes $MACHINE.$D to $MIP at the default port 3000, derived" "$out" grep -qzE "\"name\": \"$MACHINE.$D\",[^}]*\"address\": \"$MIP\",[^}]*\"port\": 3000,[^}]*\"derived\": true" <<<"$out"
  run side "nft list table ip sandcastle-route | grep dnat; ls /etc/sandcastle/route/certs 2>&1 | tr '\\n' ' '"
  want 9f "the pushed nft ruleset redirects URL ports to $SIP:443" "$out" has "$out" "dnat to $SIP:443"
  info 9g "certificates the Auth App pushed (none can be issued without DNS)" "$out"
  run mach "n=0; until [ -s /etc/sandcastle/project-domain ]; do n=\$((n+1)); [ \$n -lt 30 ] || break; sleep 2; done; cat /etc/sandcastle/project-domain; su - \$(stat -c %U /etc/sandcastle/ports.d) -c '/.sc/platform/bin/sc-port url 8124'"
  want 9h "the Auth App pushed the Project Domain to the Machine and sc-port url 8124 prints its port name" "$out" has "$out" "https://8124-$MACHINE.$D"
  run mach "systemctl stop e2e-http-3000 2>/dev/null; systemctl reset-failed e2e-http-3000 2>/dev/null
    mkdir -p /tmp/e2e-www3000 && echo e2e-marker-3000 >/tmp/e2e-www3000/index.html
    systemd-run --unit e2e-http-3000 python3 -m http.server 3000 --bind 127.0.0.1 --directory /tmp/e2e-www3000
    systemctl is-active e2e-http-8123 || { systemctl reset-failed e2e-http-8123; systemd-run --unit e2e-http-8123 python3 -m http.server 8123 --bind 127.0.0.1 --directory /tmp/e2e-www; }
    sleep 1; ss -ltnH | grep -c '127.0.0.1:\\(3000\\|8123\\)'"
  want 9i "test servers on 127.0.0.1:3000 and :8123" "$out" eq "$(last "$out")" 2
  run srv "set -e; rm -rf /root/e2e-hand && mkdir /root/e2e-hand && cd /root/e2e-hand
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 7 -subj '/CN=*.$D' -addext 'subjectAltName=DNS:*.$D,DNS:$D' -keyout key.pem -out cert.pem 2>/dev/null
    cp cert.pem /root/e2e-hand-ca.pem; echo made"
  want 9h1 "[hand] a self-signed *.$D certificate stands in for the Project Certificate" "$out" has "$out" made
  # A push prunes certificate directories the Auth App does not know, so each request puts it back first; the
  # proxy rescans its certificate directory every 2 s.
  local place="incus exec --project $INFRA sidecar -- mkdir -p /etc/sandcastle/route/certs/$D && incus file push -q /root/e2e-hand/cert.pem /root/e2e-hand/key.pem sidecar/etc/sandcastle/route/certs/$D/ --project $INFRA && sleep 3;"
  # Right after the flip the Auth App pushes several times, each pruning the certificate: up to three tries.
  local c="req() { for i in 1 2 3; do rm -f /tmp/e2e-b /tmp/e2e-h; $place code=\$(curl -s -m 10 --cacert /root/e2e-hand-ca.pem -o /tmp/e2e-b -D /tmp/e2e-h -w '%{http_code}' \"\$@\") && break; done; printf %s \"\$code\"; }; req"
  local tail="; echo \" \$(head -c 200 /tmp/e2e-b | tr '\\n' ' ') \$(grep -i '^x-sandcastle:' /tmp/e2e-h | tr -d '\\r')\""
  run srv "$c --resolve $MACHINE.$D:443:$SIP https://$MACHINE.$D/ $tail"
  want 9j "https://$MACHINE.$D through the product proxy reaches the default port 3000" "$out" has "$out" "200 e2e-marker-3000"
  run srv "$c --resolve 8123-$MACHINE.$D:443:$SIP https://8123-$MACHINE.$D/ $tail"
  want 9k "the port name https://8123-$MACHINE.$D reaches 8123" "$out" has "$out" "200 e2e-marker-8123"
  run srv "$c --resolve $MACHINE.$D:8123:$SIP https://$MACHINE.$D:8123/ $tail"
  want 9l "the URL port https://$MACHINE.$D:8123 reaches 8123 through the pushed nft dnat" "$out" has "$out" "200 e2e-marker-8123"
  run srv "$c --resolve ghost.$D:443:$SIP https://ghost.$D/ $tail"
  want 9m "an unknown name gets the proxy's 404" "$out" has "$out" "404 sandcastle: no route for this name"
  run srv "$c --resolve 8125-$MACHINE.$D:443:$SIP https://8125-$MACHINE.$D/ $tail"
  want 9n "a closed port gets the forwarder's 404 port-closed" "$out" has "$out" "port-closed"
  run srv "$place echo placed"
  run cli "curl -s -m 10 -k -o /dev/null -w '%{http_code}' --resolve 8123-$MACHINE.$D:443:$SIP https://8123-$MACHINE.$D/"
  want 9o "the client VM reaches the port name through its route" "$out" eq "$(last "$out")" 200
  run srv "incus exec --project $INFRA sidecar -- sh -c 'sleep 90; ls /etc/sandcastle/route/certs'"
  info 9p "certificate directories on the sidecar 90 s later (a push prunes those the Auth App does not know)" "$out"
  run cli "sc project routing $PROJECT machine && sc project unset-domain $PROJECT"
  want 9q "flip back to machine and release the domain" "$out (rc $rc)" eq "$rc" 0
  run cli "sc project routing $PROJECT"
  want 9r "routing reads machine without a domain again" "$out" has "$out" "routing: machine (no project domain)"
}

# Phases 10 to 12 run only when they are named and only with credentials: E2E_ZONE (a Cloudflare zone, the Public
# DNS Zone) and E2E_CF_TOKEN_FILE (a file in the client VM holding a token with Zone:Read and DNS:Edit on it).
# E2E_TS_KEY_FILE (a file in the client VM holding a reusable tag:sandcastle Tailscale auth key) lets phase 10 join
# the sidecar and the client to the tailnet; without it both must be on the tailnet already. No secret is passed as
# an argument: the token goes to --token-file, the key to `file:` (read by tailscale in the sidecar and the client).
LE_STAGING=https://acme-staging-v02.api.letsencrypt.org/directory
CRED_STATE=/root/.sidecar-ingress-cred.env
CP="${E2E_CRED_PROJECT:-p35e2e}"
CPROJ="$PREFIX-$E2E_USER-$CP"
cred_setup() {
  [ -n "${E2E_ZONE:-}" ] && [ -n "${E2E_CF_TOKEN_FILE:-}" ] || return 1
  cli "test -s $E2E_CF_TOKEN_FILE" >/dev/null || die "E2E_CF_TOKEN_FILE $E2E_CF_TOKEN_FILE is not a file in $E2E_CLI"
  [ -n "${E2E_RUN:-}" ] || E2E_RUN="$(cli "[ -s $CRED_STATE ] || echo RUN=r\$(date -u +%m%d%H%M) >$CRED_STATE; . $CRED_STATE; echo \$RUN")"
  D="e2e-$E2E_RUN.$E2E_ZONE"
  MIP="${MIP:-$(machine_ip)}"
  SIP="${SIP:-$(sidecar_ip)}"
}
# The run's records in the zone as "<name> <content> <created_on>" lines, read from the Cloudflare API.
cf_records() {
  cli "set -e; auth() { printf 'Authorization: Bearer %s\\n' \"\$(cat $E2E_CF_TOKEN_FILE)\"; }
    zid=\$(auth | curl -s -H @- 'https://api.cloudflare.com/client/v4/zones?name=$E2E_ZONE' | jq -r '.result[0].id')
    auth | curl -s -H @- \"https://api.cloudflare.com/client/v4/zones/\$zid/dns_records?per_page=500\" |
      jq -r '.result[] | select(.name | contains(\"$E2E_RUN\")) | \"\\(.name) \\(.content) \\(.created_on)\"' | sort"
}
cmach() { local m=$1; printf '+ %s$ %s\n' "$m" "$2" >>"$LOG"; incus exec "$SRV" -- incus exec --project "$CPROJ" "$m" -- bash -c "set -o pipefail; $2" </dev/null 2>&1 | tee -a "$LOG"; return "${PIPESTATUS[0]}"; }
aj_since() { srv "incus exec --project $PREFIX-infra $PREFIX-auth-app -- journalctl -u sandcastle-auth-app --no-pager -o short-iso --since '$1' | grep 'zone reconcile'"; }
# until_ok <tries> <seconds> <fn> <cmd>: run until the command succeeds; the last output stays in $out.
until_ok() { local n=$1 s=$2 i; shift 2; for ((i = 0; i < n; i++)); do run "$@"; [ "$rc" -eq 0 ] && return 0; sleep "$s"; done; return 1; }

# The seeded row of phase 9 has a token that does not decrypt, which makes `sc-adm public-dns-zone list` and
# `remove` fail; with a real zone registered it has to go.
unseed_zone() {
  srv "a='incus exec --project $PREFIX-infra $PREFIX-auth-app --'
    db=/var/lib/sandcastle/auth/auth.db
    pull() { rm -rf /tmp/e2e-db && mkdir /tmp/e2e-db && for f in auth.db auth.db-wal auth.db-shm; do incus file pull -q --project $PREFIX-infra $PREFIX-auth-app/var/lib/sandcastle/auth/\$f /tmp/e2e-db/ 2>/dev/null; done; [ -s /tmp/e2e-db/auth.db ]; }
    q() { sqlite3 /tmp/e2e-db/auth.db \"\$1\"; }
    pull && [ \"\$(q \"select count(*) from public_dns_zones where zone='$SEED_ZONE'\")\" = 0 ] && { echo unseeded-before; exit 0; }
    \$a systemctl stop sandcastle-auth-app
    pull || { \$a systemctl start sandcastle-auth-app; exit 1; }
    q \"delete from public_dns_zones where zone='$SEED_ZONE' and encrypted_token='e2e-dummy-not-a-token'\"
    q 'pragma wal_checkpoint(TRUNCATE)' >/dev/null
    \$a sh -c \"cat >\$db && rm -f \$db-wal \$db-shm\" </tmp/e2e-db/auth.db
    \$a systemctl start sandcastle-auth-app
    n=0; until curl -s -o /dev/null -m 2 http://127.0.0.1:80/healthz; do n=\$((n+1)); [ \$n -lt 30 ] || exit 1; sleep 1; done
    echo unseeded-now"
}

phase10() {
  echo "== phase 10: credentials: Let's Encrypt staging, the Public DNS Zone, the client on the Tenant Tailnet"
  cred_setup || { skip 10 "phase 10 needs E2E_ZONE and E2E_CF_TOKEN_FILE (a token file in $E2E_CLI)" "unset"; return; }
  info 10r "run id and Project Domain" "$E2E_RUN $D"
  run srv "incus exec --project $PREFIX-infra $PREFIX-auth-app -- grep -c \"ACME_DIRECTORY='$LE_STAGING'\" /etc/sandcastle/auth-app/env"
  if [ "$(last "$out")" != 1 ]; then
    SIM_TOKEN="${SIM_TOKEN:-$(srv ". $STATE_FILE; echo \$SIM_TOKEN")}"
    run srv "SANDCASTLE_REMOTE=local sc-adm auth-app deploy --project $PREFIX-infra --instance $PREFIX-auth-app --bridge $PREFIX-net --auth-hostname $AUTH_HOST --simulate-github-token $SIM_TOKEN --admin-github-users $E2E_USER --ingress none --cidr-pool $CIDR_POOL --project-prefix $PREFIX --infra-project sc-infra --github-client-id '' --github-client-secret '' --acme-directory $LE_STAGING </dev/null >/dev/null"
    run srv "incus exec --project $PREFIX-infra $PREFIX-auth-app -- grep -c \"ACME_DIRECTORY='$LE_STAGING'\" /etc/sandcastle/auth-app/env"
  fi
  want 10a "the Auth App orders from Let's Encrypt staging" "$out" eq "$(last "$out")" 1
  run unseed_zone
  want 10b "the seeded zone row of phase 9 is gone" "$out" has "$out" "unseeded-"
  run cli "sc-adm public-dns-zone add $E2E_ZONE --token-file $E2E_CF_TOKEN_FILE 2>&1; sc-adm public-dns-zone list"
  want 10c "$E2E_ZONE is registered through sc-adm public-dns-zone add --token-file" "$out" grep -qE "^${E2E_ZONE}[[:space:]]" <<<"$out"
  if [ -n "${E2E_TS_KEY_FILE:-}" ]; then
    SIM_TOKEN="${SIM_TOKEN:-$(srv ". $STATE_FILE; echo \$SIM_TOKEN")}"
    incus exec "$CLI" -- cat "$E2E_TS_KEY_FILE" | incus exec "$SRV" -- incus exec --project "$INFRA" sidecar -- sh -c 'umask 077; cat >/root/.e2e-ts-key'
    run cli "tailscale ip -4 >/dev/null 2>&1 || tailscale up --auth-key file:$E2E_TS_KEY_FILE --accept-routes --accept-dns=false --hostname $E2E_CLI-sidecar-e2e --timeout 60s; tailscale ip -4"
    want 10d "the client is on the tailnet" "$out" grep -qE '^100\.' <<<"$out"
    run cli "sc login http://$AUTH_HOST --force --simulate-token $SIM_TOKEN --as $E2E_USER --tailscale-auth-key file:/root/.e2e-ts-key --ssh-public-key /root/.ssh/id_ed25519.pub"
    want 10e "sc login --tailscale-auth-key file:… joins the sidecar and verifies the route over the tailnet" "$(grep -E 'served by peer|probe' <<<"$out")" has "$out" "via this machine's tailnet address"
    side "shred -u /root/.e2e-ts-key" >/dev/null
  fi
  srv "nft delete table ip e2e-client 2>/dev/null; true" >/dev/null
  run cli "ip route del $CIDR_POOL via $SRV_IP 2>/dev/null; ip route get $SIP"
  want 10f "the client reaches the sidecar over tailscale0, not the static route of phase 1" "$out" has "$out" "dev tailscale0"
}

phase11() {
  echo "== phase 11: sidecar routing with a real zone, Let's Encrypt staging and the tailnet"
  cred_setup || { skip 11 "phase 11 needs E2E_ZONE and E2E_CF_TOKEN_FILE" "unset"; return; }
  local c="curl -sk -m 10 -D /tmp/e2e-h -o /tmp/e2e-b -w '%{http_code} %{remote_ip}'"
  local tail="; echo \" \$(head -c 120 /tmp/e2e-b | tr '\\n' ' ') \$(grep -i '^x-sandcastle:' /tmp/e2e-h | tr -d '\\r')\""
  local i records=""
  # A fresh Project with a domain starts on sidecar-only routing (#376): a new Machine is served through the
  # sidecar, which holds the Project Certificate already, without a certificate copy and the five-minute pass.
  run cli "sc delete $CP:m1 --yes >/dev/null 2>&1; sc project delete $CP --yes >/dev/null 2>&1; sc project create $CP --domain $D"
  want 11a "sc project create $CP --domain $D starts on sidecar-only routing" "$(tail -n 3 <<<"$out") (rc $rc)" has "$out" "routing: sidecar-only"
  for ((i = 0; i < 60; i++)); do records="$(cf_records)"; grep -q "^\\*\\.$D $SIP " <<<"$records" && break; sleep 10; done
  want 11a1 "*.$D is at the sidecar $SIP before the Project has a Machine" "$records" grep -q "^\\*\\.$D $SIP " <<<"$records"
  until_ok 30 10 side "test -s /etc/sandcastle/route/certs/$D/cert.pem && echo sidecar-has-cert"
  want 11a2 "the sidecar holds the Project Certificate of $D" "$out" has "$out" sidecar-has-cert
  run cli "sc create $CP:m1 --port 8080"
  srv "incus exec --project $CPROJ m1 -- cloud-init status --wait >/dev/null 2>&1" >/dev/null
  cmach m1 "mkdir -p /tmp/w && echo m1-8080 >/tmp/w/index.html && systemd-run --unit e2e-8080 python3 -m http.server 8080 --bind 127.0.0.1 --directory /tmp/w >/dev/null; mkdir -p /tmp/v && echo m1-9100-v6 >/tmp/v/index.html && systemd-run --unit e2e-9100 python3 -m http.server 9100 --bind ::1 --directory /tmp/v >/dev/null; su - \$(stat -c %U /etc/sandcastle/ports.d) -c 'sc-port open 9100'" >/dev/null
  local served_from waited
  served_from="$(date +%s)"
  until_ok 24 5 cli "curl -sk -m 10 -o /dev/null -w '%{http_code} %{remote_ip}' https://m1.$D/ | grep -cx '200 $SIP' >/dev/null && echo served-by-sidecar"
  waited=$(($(date +%s) - served_from))
  want 11a3 "https://m1.$D answers through the sidecar ${waited}s after m1 is up, well inside the five-minute pass" "$out (rc $rc)" test "$rc" -eq 0 -a "$waited" -lt 120
  # Checked over 40 s, past the reconciler's settle passes after m1 came up: a certificate pushed and then
  # retired would be missed by a single look.
  local seen=no-cert
  for ((i = 0; i < 8; i++)); do
    run cmach m1 "test -e /etc/sandcastle/tls/$D && echo has-cert || echo no-cert"
    has "$out" has-cert && { seen=has-cert; break; }
    sleep 5
  done
  want 11a4 "m1 holds no certificate of $D under sidecar-only at any of 8 looks over 40s" "$seen" eq "$seen" no-cert
  # The rest of the phase starts from machine routing: through sidecar, then back to machine.
  run cli "sc project routing $CP sidecar && sc project routing $CP machine"
  want 11a5 "the Project moves to machine routing through sidecar" "$(tail -n 2 <<<"$out") (rc $rc)" eq "$rc" 0
  until_ok 30 10 cmach m1 "test -s /etc/sandcastle/tls/$D/cert.pem && echo has-cert"
  want 11b "under machine routing m1 receives the Project Certificate of $D" "$out" has "$out" has-cert
  for ((i = 0; i < 60; i++)); do records="$(cf_records)"; grep -q "^m1\\.$D " <<<"$records" && ! grep -q "^\\*\\.$D " <<<"$records" && break; sleep 10; done
  want 11b1 "under machine routing m1.$D points at m1 and *.$D is gone" "$records" eval 'grep -q "^m1\\.$D " <<<"$records" && ! grep -q "^\\*\\.$D " <<<"$records"'
  local flipped; flipped="$(date -u '+%Y-%m-%d %H:%M:%S')"
  run cli "sc project routing $CP sidecar"
  want 11c "sc project routing $CP sidecar" "$out" has "$out" "routing changed from machine to sidecar"
  for ((i = 0; i < 60; i++)); do records="$(cf_records)"; grep -q "^\\*\\.$D $SIP " <<<"$records" && ! grep -q "^m1\\.$D " <<<"$records" && break; sleep 10; done
  want 11d "*.$D moves to the sidecar $SIP and the per-Machine record goes" "$records" grep -q "^\\*\\.$D $SIP " <<<"$records"
  run side "stat -c %.9Y /etc/sandcastle/route/served-version; cat /etc/sandcastle/route/served-version; grep -o '\"version\": *\"[^\"]*\"' /etc/sandcastle/route/table.json"
  local served_at wildcard_at wildcard_epoch
  served_at="$(head -n 1 <<<"$out")"; wildcard_at="$(awk -v n="*.$D" '$1 == n { print $3 }' <<<"$records")"
  wildcard_epoch="$(date -u -d "$wildcard_at" +%s.%N 2>/dev/null || echo 0)"
  want 11e "the served version was written (epoch $served_at) before *.$D was created ($wildcard_at, epoch $wildcard_epoch)" "$out" awk -v a="$served_at" -v b="$wildcard_epoch" 'BEGIN { exit !(a + 0 > 0 && a + 0 < b + 0) }'
  run side "openssl x509 -noout -issuer -ext subjectAltName -in /etc/sandcastle/route/certs/$D/cert.pem"
  want 11f "the sidecar holds the Project Certificate of $D from Let's Encrypt staging" "$out" has "$out" "(STAGING)"
  run cli "$c https://m1.$D/ $tail"
  want 11g "https://m1.$D answers from 8080 through the sidecar, over the tailnet" "$out" has "$out" "200 $SIP m1-8080"
  run cli "$c https://9100-m1.$D/ $tail"
  want 11h "the port name https://9100-m1.$D reaches the ::1-only 9100 server" "$out" has "$out" "200 $SIP m1-9100-v6"
  run cli "$c https://m1.$D:9100/ $tail"
  want 11i "the URL port https://m1.$D:9100 reaches 9100" "$out" has "$out" "200 $SIP m1-9100-v6"
  run cli "$c https://5432-m1.$D/ $tail"
  want 11j "a closed port is 404 port-closed" "$out" has "$out" "port-closed"
  run cli "$c https://ghost.$D/ $tail"
  want 11k "an unknown name is the proxy's 404" "$out" has "$out" "404 $SIP sandcastle: no route for this name"
  run cli "sc project routing $CP sidecar-only"
  until_ok 30 8 cmach m1 "test ! -e /etc/sandcastle/tls/$D && echo retired"
  want 11l "under sidecar-only m1 loses the certificate of $D" "$out" has "$out" retired
  run cli "$c https://m1.$D/ $tail"
  want 11m "https://m1.$D still answers through the sidecar" "$out" has "$out" "200 $SIP m1-8080"
  run cli "sc project routing $CP machine"
  want 11n "sidecar-only to machine is refused and names the step through sidecar" "$out (rc $rc)" has "$out" "sc project routing $CP sidecar"
  flipped="$(date -u '+%Y-%m-%d %H:%M:%S')"
  run cli "sc project routing $CP sidecar && sc project routing $CP machine"
  for ((i = 0; i < 60; i++)); do records="$(cf_records)"; grep -q "^m1\\.$D " <<<"$records" && ! grep -q "^\\*\\.$D " <<<"$records" && break; sleep 10; done
  want 11o "rolled back to machine: m1.$D returns to the Machine and *.$D goes" "$records" grep -q "^m1\\.$D " <<<"$records"
  run aj_since "$flipped"
  local installed set_at
  installed="$(grep -m1 "installed on $CPROJ/m1" <<<"$out" | cut -c1-19)"; set_at="$(grep -m1 'A record(s)' <<<"$out" | cut -c1-19)"
  want 11p "the certificate was installed on m1 ($installed) before the records returned ($set_at)" "$out" test -n "$installed" -a "$installed" \< "$set_at"
}

phase12() {
  echo "== phase 12: cleanup of the credentialed phases"
  cred_setup || { skip 12 "phase 12 needs E2E_ZONE and E2E_CF_TOKEN_FILE" "unset"; return; }
  run cli "sc project routing $CP machine >/dev/null 2>&1; for m in \$(sc ls --json $CP | jq -r '.machines[].name'); do sc delete $CP:\$m --yes; done; sc project delete $CP --yes"
  want 12a "the project and its Machines are deleted" "$(tail -n 2 <<<"$out")" eq "$rc" 0
  local i records=""
  for ((i = 0; i < 30; i++)); do records="$(cf_records)"; [ -z "$records" ] && break; sleep 10; done
  want 12b "no record of run $E2E_RUN is left in $E2E_ZONE (Cloudflare API)" "${records:-none}" test -z "$records"
  if [ "${E2E_ZONE_KEEP:-0}" != 1 ]; then
    run cli "sc-adm public-dns-zone remove $E2E_ZONE && sc-adm public-dns-zone list"
    want 12c "the zone registration is removed" "$out" hasnt "$out" "$E2E_ZONE "
  fi
  cli "rm -f $CRED_STATE" >/dev/null
}

summary() {
  local p f s
  p=$(grep -c '^PASS' "$RESULTS"); f=$(grep -c '^FAIL' "$RESULTS"); s=$(grep -c '^SKIP' "$RESULTS")
  printf '\n%s PASS, %s FAIL, %s SKIP. Results: %s\n' "$p" "$f" "$s" "$RESULTS"
  [ "$f" -eq 0 ]
}

main() {
  command -v incus >/dev/null || die "the incus client is needed"
  incus info "$SRV" >/dev/null 2>&1 || die "$SRV is not reachable"
  incus info "$CLI" >/dev/null 2>&1 || die "$CLI is not reachable"
  echo "logs: $LOG_DIR"
  phase0
  local phases=("$@") n
  [ ${#phases[@]} -gt 0 ] || phases=(1 2 3 4 5 6 7 8 9)
  for n in "${phases[@]}"; do
    case "$n" in
      1) phase1 ;;
      2) phase2 ;;
      3) phase3 ;;
      4) phase4 ;;
      5) phase5 ;;
      6) phase6 ;;
      7) phase7 ;;
      8) phase8 ;;
      9) phase9 ;;
      10) phase10 ;;
      11) phase11 ;;
      12) phase12 ;;
      *) die "no phase $n (1 to 12)" ;;
    esac
  done
  summary
}

# One line, so that bash has read all of it before it runs: the script can be edited during a run.
main "$@"; exit $?
