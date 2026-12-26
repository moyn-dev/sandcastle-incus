# `up` and `build` of scripts/kitchen-e2e.sh. Every part skips what is there, so `up` repairs a half-made setup
# and brings one back after a reboot (the daemon is started, not enabled, and the firewall rules are not saved).
# shellcheck shell=bash

log() { printf '==> %s\n' "$*"; }

# The only parts that change this computer. docs/e2e-sc2.md lists them.
host_incus() {
  command -v incus >/dev/null || die "incus is not installed on this computer; this script installs no packages"
  if ! systemctl is-active -q incus; then
    log "start the Incus daemon (sudo; not enabled at boot)"
    sudo -n systemctl start incus.socket incus.service
  fi
  if ! incus query local:/1.0 >/dev/null 2>&1; then
    log "let $USER reach the daemon's socket (sudo setfacl; lasts until the daemon restarts)"
    sudo -n setfacl -m "u:$USER:rw" /var/lib/incus/unix.socket
  fi
  guard_local
  incus query local:/1.0 >/dev/null || die "the local Incus daemon does not answer"

  if ! incus storage show local:default >/dev/null 2>&1; then
    [ -z "$(incus storage list local: -f csv)" ] || die "this Incus has storage pools but none named default; not touching it"
    log "storage pool default (dir)"
    incus storage create local:default dir
    # A VM's disk is one big file that is rewritten in place: no copy-on-write for it on btrfs.
    sudo -n chattr +C /var/lib/incus/storage-pools/default 2>/dev/null || true
  fi
  if ! incus network show "local:$E2E_HOST_BRIDGE" >/dev/null 2>&1; then
    log "bridge $E2E_HOST_BRIDGE on $E2E_HOST_BRIDGE_ADDRESS"
    incus network create "local:$E2E_HOST_BRIDGE" "ipv4.address=$E2E_HOST_BRIDGE_ADDRESS" ipv4.nat=true ipv6.address=none
  fi
  if ! incus project show "local:$E2E_PROJECT" >/dev/null 2>&1; then
    log "project $E2E_PROJECT"
    incus project create "local:$E2E_PROJECT" -c features.images=true -c features.profiles=true -c features.storage.volumes=true
    incus profile device add local:default root disk path=/ pool=default --project "$E2E_PROJECT"
    incus profile device add local:default eth0 nic "network=$E2E_HOST_BRIDGE" name=eth0 --project "$E2E_PROJECT"
  fi
  host_firewall
}

# ufw's INPUT and FORWARD policies drop what Incus's own nftables table accepts. Three rules for the bridge, in
# ufw's user chains, at run time only: `ufw reload` or a reboot removes them, and `up` puts them back.
host_firewall() {
  sudo -n iptables -S ufw-user-input >/dev/null 2>&1 || return 0
  local rule
  for rule in \
    "ufw-user-input -i $E2E_HOST_BRIDGE -p udp -m multiport --dports 53,67 -j ACCEPT" \
    "ufw-user-input -i $E2E_HOST_BRIDGE -p tcp --dport 53 -j ACCEPT" \
    "ufw-user-forward -i $E2E_HOST_BRIDGE -j ACCEPT"; do
    # shellcheck disable=SC2086 # the rule is words
    if ! sudo -n iptables -C $rule 2>/dev/null; then
      log "firewall: iptables -I $rule"
      sudo -n iptables -I $rule
    fi
  done
}

host_vm() {
  if ! incus info "local:$E2E_VM" --project "$E2E_PROJECT" >/dev/null 2>&1; then
    log "VM $E2E_VM: 4 CPUs, 10 GiB, 80 GiB disk"
    incus launch images:debian/13/cloud "local:$E2E_VM" --project "$E2E_PROJECT" --vm \
      -c limits.cpu=4 -c limits.memory=10GiB -d root,size=80GiB
  elif [ "$(incus list "local:" --project "$E2E_PROJECT" -f csv -c s "^$E2E_VM\$")" != RUNNING ]; then
    log "start VM $E2E_VM"
    incus start "local:$E2E_VM" --project "$E2E_PROJECT"
  fi
  log "wait for the VM's agent, cloud-init and an address"
  local n=0
  until incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- sh -c 'cloud-init status --wait >/dev/null 2>&1; ip -4 -br addr show scope global | grep -c . >/dev/null' 2>/dev/null; do
    n=$((n + 1))
    [ "$n" -lt 120 ] || die "the VM did not come up with an address in 10 minutes"
    sleep 5
  done
}

# The VM is the Sandcastle host: Incus from Zabbly as `sc-adm install-incus` sets it up, with incusbr0 on a subnet
# of its own choosing so it can never land in the tenant pool.
vm_host() {
  log "VM: packages, nested Incus"
  vmsh "
    set -eu
    export DEBIAN_FRONTEND=noninteractive
    command -v jq >/dev/null && command -v cc >/dev/null && command -v sqlite3 >/dev/null || {
      apt-get update -q
      apt-get install -y -q curl ca-certificates git jq make gnupg build-essential pkg-config libssl-dev sqlite3 dnsutils
    }
    command -v incus >/dev/null || sc-adm install-incus
    [ \"\$(incus network get incusbr0 ipv4.address)\" = $E2E_VM_BRIDGE_ADDRESS ] || {
      incus network set incusbr0 ipv4.address=$E2E_VM_BRIDGE_ADDRESS ipv6.address=none
    }
    [ -n \"\$(incus config get core.https_address)\" ] || incus config set core.https_address=:8443
    incus info | grep -c 'driver: .*qemu' >/dev/null && echo 'nested Incus can run VMs' || echo 'nested Incus: containers only'
    ls -l /dev/kvm
  "
}

vm_toolchains() {
  local channel
  channel="$(sed -n 's/^channel *= *"\(.*\)"$/\1/p' "$checkout/kitchen/rust-toolchain.toml")"
  log "VM: Rust $channel and Node, for the Kitchen build"
  vmsh "
    set -eu
    export PATH=/root/.cargo/bin:/root/.local/bin:\$PATH
    command -v rustup >/dev/null || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none
    rustup toolchain list | grep -c '^$channel' >/dev/null || rustup toolchain install $channel --profile minimal
    command -v mise >/dev/null || curl -fsSL https://mise.run | sh
    mise use -g -q node@22
    mise x -- node --version
  "
}

# The client container is the operator's computer: sc, the Incus client sc login shells out to, and what
# `mise run image:box:*` needs (mise, make, and Go from the repository's mise.toml).
vm_client() {
  log "client container"
  vmsh "
    set -eu
    incus info client >/dev/null 2>&1 || incus launch images:debian/13/cloud client
    [ \"\$(incus list -f csv -c s '^client\$')\" = RUNNING ] || incus start client
    n=0; until incus exec client -- sh -c 'cloud-init status --wait >/dev/null 2>&1; ip -4 -br addr show scope global | grep -c . >/dev/null' 2>/dev/null; do n=\$((n+1)); [ \$n -lt 60 ] || exit 1; sleep 3; done
    incus exec client -- bash -c '
      set -eu
      export DEBIAN_FRONTEND=noninteractive
      command -v incus >/dev/null && command -v make >/dev/null && command -v jq >/dev/null || {
        apt-get update -q
        apt-get install -y -q incus-client openssh-client curl ca-certificates git jq make dnsutils python3 zstd
      }
      command -v /root/.local/bin/mise >/dev/null || HOME=/root sh -c \"curl -fsSL https://mise.run | sh\"
      install -m 0755 /root/.local/bin/mise /usr/local/bin/mise
      # Two people with a home each. ssh reads known_hosts from the passwd home, so they are real users.
      id $OPERATOR >/dev/null 2>&1 || useradd -m -u $E2E_OPERATOR_UID -s /bin/bash $OPERATOR
      id $MEMBER >/dev/null 2>&1 || useradd -m -u $E2E_MEMBER_UID -s /bin/bash $MEMBER
      grep -q \" $AUTH_HOST\$\" /etc/hosts || echo \"$E2E_VM_GATEWAY $AUTH_HOST\" >>/etc/hosts
      # sc login enrols the Incus remote under the host name. Without this line each API call waits 8 s on DNS.
      grep -q \" $E2E_VM\$\" /etc/hosts || echo \"$E2E_VM_GATEWAY $E2E_VM\" >>/etc/hosts
    '
  "
}

e2e_up() {
  host_incus
  host_vm
  e2e_build sc-vm
  vm_host
  vm_toolchains
  vm_client
}

# A running sc keeps its file busy, so the new one is moved into place.
push_sc() { # vm | client
  log "push sc to $1"
  local place='mv /usr/local/bin/sandcastle.new /usr/local/bin/sandcastle && for n in sc sc-adm sandcastle-admin; do ln -sf sandcastle /usr/local/bin/$n; done'
  case "$1" in
    vm)
      incus file push -q --mode 0755 "$root/bin/linux-amd64/sandcastle" "local:$E2E_VM/usr/local/bin/sandcastle.new" --project "$E2E_PROJECT"
      vmsh "$place"
      ;;
    client)
      vmsh "incus file push -q --mode 0755 /usr/local/bin/sandcastle client/usr/local/bin/sandcastle.new && incus exec client -- sh -c '$place'"
      ;;
  esac
}

# The checkout as it is, uncommitted changes included, as a small git repository: the Kitchen build and the
# mise tasks ask git for a version.
push_src() {
  log "push the checkout to the VM ($SRC) and the client ($CLIENT_SRC)"
  local unpack="
    set -eu
    mkdir -p $SRC && cd $SRC
    find . -mindepth 1 -maxdepth 1 ! -name kitchen ! -name bin ! -name .git -exec rm -rf {} +
    [ ! -d kitchen ] || find kitchen -mindepth 1 -maxdepth 1 ! -name target ! -name node_modules -exec rm -rf {} +
    # -m: extraction time as mtime, or cargo takes a changed build.rs with an older date for built
    tar -x -m -f -
    git init -q 2>/dev/null; git add -A >/dev/null; git -c user.name=e2e -c user.email=e2e@example.invalid commit -q --allow-empty -m e2e >/dev/null
  "
  (cd "$checkout" && git ls-files -co --exclude-standard -z | tar --null -T - --ignore-failed-read -c -f - 2>/dev/null) |
    incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- bash -c "$unpack"
  vmsh "tar -C $SRC --exclude=./kitchen/target --exclude=./kitchen/node_modules --exclude=./.git -c -f - . | incus exec client -- bash -c '
    rm -rf $CLIENT_SRC && mkdir -p $CLIENT_SRC && cd $CLIENT_SRC && tar -x -f - &&
    git init -q && git add -A >/dev/null && git -c user.name=e2e -c user.email=e2e@example.invalid commit -q -m e2e >/dev/null &&
    chown -R $OPERATOR: $CLIENT_SRC'"
}

# kitchen-mock and the terminal probe are on a checkout that has their slices, and are not part of the release.
# kitchen-mock answers as GitHub, as the model provider and as the brain (internal/e2e/kitchenmock/README.md).
build_mock() {
  local tool
  for tool in cmd/kitchen-mock internal/e2e/kitchenterminal; do
    [ -d "$checkout/$tool" ] || { log "this checkout has no $tool; the steps that need it will say so"; continue; }
    log "build ${tool##*/} and push it to the VM"
    (cd "$checkout" && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o "$root/bin/linux-amd64/${tool##*/}" "./$tool")
    incus file push -q --mode 0755 "$root/bin/linux-amd64/${tool##*/}" "local:$E2E_VM/usr/local/bin/${tool##*/}" --project "$E2E_PROJECT"
  done
}

build_sc() {
  log "build sc (static, linux-amd64)"
  (cd "$checkout" && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o "$root/bin/linux-amd64/sandcastle" ./cmd/sandcastle)
}

# In the VM, on Debian 13: a binary linked against this computer's glibc may not start on the Kitchen's Machine.
build_kitchen() {
  local version commit
  version="$(git -C "$checkout" describe --tags --always --dirty)"
  commit="$(git -C "$checkout" rev-parse HEAD)"
  log "build the Kitchen in the VM ($SRC/bin/kitchen), CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-3}"
  vmsh "
    set -eu
    export PATH=/root/.cargo/bin:/root/.local/bin:\$PATH CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-3}
    export KITCHEN_VERSION=${version#v} KITCHEN_COMMIT=$commit
    cd $SRC && mise x node@22 -- scripts/kitchen-build.sh 2>&1 | tail -n 15
    ls -l $SRC/bin/kitchen
  "
}

e2e_build() {
  guard_local
  case "$1" in
    sc-vm) build_sc; push_sc vm ;;
    sc) build_sc; push_sc vm; push_sc client ;;
    src) push_src ;;
    kitchen) push_src; build_kitchen ;;
    mock) build_mock ;;
    all) build_sc; push_sc vm; push_sc client; build_mock; push_src; build_kitchen ;;
    *) die "build what? sc, mock, src, kitchen or all" ;;
  esac
}
