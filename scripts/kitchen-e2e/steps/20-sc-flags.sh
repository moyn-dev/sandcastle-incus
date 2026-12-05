# docs/e2e-sc2.md Phase 17: what the Kitchen needs from `sc` (#254). Run as the operator on the client, in the
# default project of the Shared Tenant.
# shellcheck shell=bash

sc17a() {
  client "sc delete k1 --yes >/dev/null 2>&1 || true"
  rc_of client "sc create k1 --nesting --kvm --vsock"
  same "$rc" 0 "exit of sc create k1 --nesting --kvm --vsock"
  matches "$out" 'Host access: .*security\.nesting.*/dev/kvm' "create output"
  rc_of client "sc ls --json | jq -r '.machines[] | select(.name==\"k1\") | .state'"
  same "$out" running "state of k1 right after create"
  rc_of client "sc incus config get k1 security.nesting"
  same "$out" true "security.nesting"
  rc_of client "sc incus config device show k1"
  matches "$out" 'source: /dev/kvm' "devices"
  has "$out" 'mode: "0666"' "devices"
  for device in kvm vsock vhost-vsock vhost-net; do matches "$out" "^$device:" "devices"; done
  matches "$out" 'required: "false"' "devices"
  # The device's mode is 0666 in Incus. Inside, the image's udev rules decide: Debian 13 sets 0660 root:kvm.
  rc_of client "sc incus exec k1 -- sh -c 'stat -c \"%F %t:%T\" /dev/kvm && exec 3<>/dev/kvm && echo opened'"
  has "$out" "character special file a:e8" "/dev/kvm in k1"
  has "$out" opened "/dev/kvm in k1"
  rc_of client "sc incus info k1 --show-log | grep -c 'Starting container\\|lxc_start.*Started' || true"
  echo "start lines in the log: $out"
  # The Debian package gives root the ids 1000000 to 1001000000, which is the range the host's Incus gave this
  # Machine: a nested container asks for ids past its end and does not start. A smaller range fits.
  # A small image, for a slow link. incus launch reads a configuration from a stdin that is no terminal. `incus admin init --auto` finds no free subnet inside a Machine, so the bridge's address is named, as
  # scripts/kitchen-setup.sh does on a box.
  rc_of client "sc incus exec k1 -- sh -c '
    export DEBIAN_FRONTEND=noninteractive
    cloud-init status --wait >/dev/null 2>&1
    command -v incus >/dev/null || { apt-get update -q >/dev/null && apt-get install -y -q incus >/dev/null 2>&1; } || exit 1
    grep -q \"^root:1000000:65536\$\" /etc/subuid || { sed -i \"s/^root:.*/root:1000000:65536/\" /etc/subuid /etc/subgid; systemctl restart incus; }
    incus profile device get default root pool >/dev/null 2>&1 || printf \"%s\\n\" \\
      \"networks: [{name: incusbr0, type: bridge, config: {ipv4.address: 172.29.0.1/24, ipv4.nat: \\\"true\\\", ipv6.address: none}}]\" \\
      \"storage_pools: [{name: default, driver: dir}]\" \\
      \"profiles: [{name: default, devices: {root: {path: /, pool: default, type: disk}, eth0: {name: eth0, network: incusbr0, type: nic}}}]\" |
      incus admin init --preseed || exit 1
    incus info inner >/dev/null 2>&1 || incus launch -q images:alpine/edge inner </dev/null || exit 1
    sleep 3
    incus list -f csv -c ns'"
  same "$rc" 0 "a nested container in k1"
  matches "$out" 'inner,RUNNING' "nested container"
}

sc17b() {
  client "sc delete k2 --yes >/dev/null 2>&1 || true"
  rc_of client "sc create k2"
  same "$rc" 0 "exit of sc create k2"
  hasnt "$out" 'Host access:' "create output without flags"
  # 17c stops k2. A machine stopped during its first boot never installs its SSH server, so wait for cloud-init.
  client "sc incus exec k2 -- cloud-init status --wait >/dev/null 2>&1 || true"
  rc_of client "sc incus config get k2 security.nesting; sc incus config device show k2"
  hasnt "$out" 'true' "k2 security.nesting"
  for device in kvm vsock vhost-vsock vhost-net; do
    if grep -Eq "^$device:" <<<"$out"; then fail "k2 has the device $device"; fi
  done
  rc_of client "sc create k3 --vm --kvm"
  [ "$rc" -ne 0 ] || fail "sc create k3 --vm --kvm succeeded"
  has "$out" '--vm' "the refusal"
  rc_of client "sc ls --json | jq -r '.machines[].name'"
  hasnt "$out" k3 "machines after the refusal"
  rc_of client "sc incus storage volume list -f csv 2>/dev/null | grep k3-scratch || true"
  same "$out" "" "k3-scratch volumes"
  rc_of client "sc create k4 --kvm --dry-run --json"
  same "$rc" 0 "exit of the dry run"
  matches "$out" '"kvm": *true' "dry run JSON"
  rc_of client "sc ls --json | jq -r '.machines[].name'"
  hasnt "$out" k4 "machines after the dry run"
}

sc17c() {
  rc_of client "sc start k2 >/dev/null 2>&1; sc ls --json | jq -c '.machines[] | select(.name==\"k1\") | {state, running, ip: (.privateIP != \"\")}'"
  same "$out" '{"state":"running","running":true,"ip":true}' "k1 in the project listing"
  rc_of client "sc ls --json . | jq -c '.listings[0].entries[] | select(.name==\"k1\") | {state, same: (.privateIP == .fields[3]), n: (.fields | length)}'"
  same "$out" '{"state":"running","same":true,"n":6}' "k1 in the path listing"
  rc_of client "sc stop k2"
  same "$rc" 0 "sc stop k2"
  rc_of client "sc ls --json | jq -c '.machines[] | select(.name==\"k2\") | {state, running: has(\"running\"), privateIP}'"
  same "$out" '{"state":"stopped","running":false,"privateIP":""}' "stopped k2 in the project listing"
  rc_of client "sc ls --json . | jq -c '.listings[0].entries[] | select(.name==\"k2\") | {state, ip: has(\"privateIP\")}'"
  same "$out" '{"state":"stopped","ip":false}' "stopped k2 in the path listing"
  rc_of client "sc ls --json 'default:k*' | jq -c '[.. | objects | select(.name? == \"k1\" or .name? == \"k2\") | {name, state}] | unique'"
  same "$out" '[{"name":"k1","state":"running"},{"name":"k2","state":"stopped"}]' "the glob listing"
}

sc17d() {
  client "sc stop k2 >/dev/null 2>&1 || true"
  rc_of client "sc c -q --yes k2 -- 'printf \"%s\\n\" \"\$HOME\"' 2>/tmp/17d.err; echo \"--\"; cat /tmp/17d.err"
  same "$rc" 0 "sc c -q --yes k2"
  matches "$(sed -n 1p <<<"$out")" '^/home/' "first stdout line"
  same "$(sed -n 2p <<<"$out")" "--" "stdout is one line"
  matches "$out" 'Machine .* started\.' "stderr"
  client "sc stop k2 >/dev/null 2>&1"
  rc_of client "sc c --yes k2 -- 'printf \"%s\\n\" \"\$HOME\"' 2>/dev/null"
  same "$rc" 0 "sc c --yes k2"
  matches "$(sed -n 1p <<<"$out")" 'started\.' "stdout without -q"
  rc_of client "sc incus exec k1 -- head -c 50000000 /dev/zero | wc -c"
  same "$out" 50000000 "bytes through sc incus exec"
}

# This host has /dev/kvm. The step hides it from the nested Incus for one create and puts it back.
sc17e() {
  client "sc delete k5 --yes >/dev/null 2>&1 || true"
  vmsh "[ -e /dev/kvm ] || [ -e /dev/kvm.e2e-hidden ]" || skip "the VM has no /dev/kvm at all, so the nested Incus runs no --kvm machine either; 17a covers nothing here"
  vmsh "[ ! -e /dev/kvm ] || mv /dev/kvm /dev/kvm.e2e-hidden"
  trap 'vmsh "[ ! -e /dev/kvm.e2e-hidden ] || mv /dev/kvm.e2e-hidden /dev/kvm"' EXIT
  rc_of client "sc create k5 --kvm"
  [ "$rc" -ne 0 ] || fail "sc create k5 --kvm succeeded without /dev/kvm"
  has "$out" "The required device path doesn't exist" "the failure"
  same "$(last_line "$out")" "The machine k5 did not start and was removed, with the scratch volume k5-scratch this create made." "last line"
  rc_of client "sc ls --json | jq -r '.machines[].name'"
  hasnt "$out" k5 "machines after the failed create"
  rc_of client "sc incus storage volume list -f csv 2>/dev/null | grep k5-scratch || true"
  same "$out" "" "k5-scratch volumes"
  rc_of client "sc create k5"
  same "$rc" 0 "sc create k5 after the failed one"
  hasnt "$out" "already exists" "second create"
}

sc17f() {
  local machine
  for machine in k1 k2 k5; do
    rc_of client "sc delete $machine --yes"
    same "$rc" 0 "sc delete $machine --yes"
  done
  rc_of client "sc ls --json | jq -r '.machines[]?.name' | grep -E '^k[125]\$' || true"
  same "$out" "" "machines left"
  rc_of client "sc incus storage volume list -f csv 2>/dev/null | grep -E 'k[125]-scratch' || true"
  same "$out" "" "scratch volumes left"
}

step 17a "sc create --nesting --kvm --vsock: host access at creation, a nested container runs" sc17a
step 17b "host access is opt-in; --vm --kvm refused; --dry-run creates nothing" sc17b
step 17c "sc ls --json names state and privateIP in every shape" sc17c
step 17d "sc connect -q keeps stdout clean; sc incus exec delivers 50 MB" sc17d
step 17e "sc create --kvm without /dev/kvm removes what it made" sc17e
step 17f "sc delete removes the machines and their scratch volumes" sc17f
