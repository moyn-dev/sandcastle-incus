# The install the other steps stand on: Sandcastle in the VM with the simulate token and no public ingress, two
# people logged in from the client, and the Shared Tenant the Kitchen is deployed to.
# shellcheck shell=bash

setup_vm() {
  rc_of vmsh "incus query /1.0 | jq -r '.environment.server_version, .environment.driver'; incus network get incusbr0 ipv4.address; sc-adm --version; incus list -f csv -c ns client"
  same "$rc" 0 "the nested Incus answers"
  has "$out" "${E2E_VM_BRIDGE_ADDRESS}" "nested bridge"
  has "$out" "client,RUNNING" "client container"
  local built pushed
  built="$(sha256sum "$root/bin/linux-amd64/sandcastle" | cut -d' ' -f1)"
  pushed="$(vmsh "sha256sum /usr/local/bin/sandcastle | cut -d' ' -f1")"
  same "$pushed" "$built" "sc on the VM is bin/linux-amd64/sandcastle of this checkout"
  pushed="$(client "sha256sum /usr/local/bin/sandcastle | cut -d' ' -f1")"
  same "$pushed" "$built" "sc on the client"
  rc_of vmsh "test -x $SRC/bin/kitchen && $SRC/bin/kitchen --version"
  same "$rc" 0 "the Kitchen binary built in the VM runs"
}

# An install that is there already was made by an earlier build. Its appliances (the Auth App, the broker, every
# tenant's sidecar) keep the binary they were deployed with, and a step would then test last night's Auth App.
# A running executable cannot be overwritten, so the units stop, the binary is moved into place, and they start.
sync_appliances() {
  rc_of vmsh "
    want=\$(sha256sum /usr/local/bin/sandcastle | cut -d' ' -f1)
    bin=/usr/local/bin/sandcastle-admin
    for project in \$(incus project list -f csv -c n | sed 's/ (current)//' | grep '^$PREFIX-'); do
      for instance in \$(incus list --project \$project -f csv -c ns | sed -n 's/,RUNNING\$//p'); do
        have=\$(incus exec --project \$project \$instance -- sh -c \"[ -f \$bin ] && [ ! -L \$bin ] && sha256sum \$bin | cut -d' ' -f1\" 2>/dev/null) || continue
        [ \"\$have\" != \"\$want\" ] || { echo \"\$project/\$instance current\"; continue; }
        units=\$(incus exec --project \$project \$instance -- sh -c \"grep -ls \$bin /etc/systemd/system/*.service | xargs -r -n1 basename | tr '\\\\n' ' '\")
        incus file push -q --mode 0755 /usr/local/bin/sandcastle \$instance\$bin.new --project \$project
        incus exec --project \$project \$instance -- sh -c \"systemctl stop \$units; mv \$bin.new \$bin; systemctl start \$units && sha256sum \$bin | cut -d' ' -f1 | grep -qx \$want\" || { echo \"\$project/\$instance NOT UPDATED\"; exit 1; }
        echo \"\$project/\$instance updated (\$units)\"
      done
    done"
  same "$rc" 0 "every appliance of the install runs this checkout's binary"
  has "$out" "$PREFIX-infra/$PREFIX-auth-app" "the appliances looked at"
}

setup_install() {
  if vmsh "incus project show $PREFIX-infra >/dev/null 2>&1"; then
    echo "install $PREFIX is there already"
    sync_appliances
  else
    rc_of vmsh "sc-adm install --prefix $PREFIX --auth-hostname $AUTH_HOST --simulate-github-token $SIM_TOKEN --admin-github-users $OPERATOR --ingress none --cidr-pool $CIDR_POOL </dev/null"
    same "$rc" 0 "sc-adm install"
  fi
  # No public ingress: a proxy device on the VM's port 80 stands in for the edge (docs/e2e-sc2.md, Prerequisites).
  vmsh "incus config device show $PREFIX-auth-app --project $PREFIX-infra | grep -q '^e2eedge:' ||
    incus config device add $PREFIX-auth-app e2eedge proxy listen=tcp:0.0.0.0:80 connect=tcp:127.0.0.1:9444 --project $PREFIX-infra"
  rc_of vmsh "incus exec --project $PREFIX-infra $PREFIX-auth-app -- systemctl is-active sandcastle-auth-app"
  same "$out" active "sandcastle-auth-app"
  rc_of client "curl -s -o /dev/null -w '%{http_code}' http://$AUTH_HOST/healthz"
  same "$out" 200 "/healthz of the Auth App from the client"
  rc_of client "curl -s -o /dev/null -w '%{http_code}' 'http://$AUTH_HOST/oauth/github/simulate?token=wrong&username=$OPERATOR'"
  same "$out" 403 "the simulate endpoint with a wrong token"
}

login_as() { # <github login>
  E2E_AS="$1" client "test -f ~/.ssh/id_ed25519 || { mkdir -p ~/.ssh && ssh-keygen -q -t ed25519 -N '' -C $1@client -f ~/.ssh/id_ed25519; }"
  E2E_AS="$1" rc_of client "sc login http://$AUTH_HOST --simulate-token $SIM_TOKEN --as $1 --skip-setup --ssh-public-key ~/.ssh/id_ed25519.pub"
  same "$rc" 0 "sc login as $1"
  E2E_AS="$1" rc_of client "sc tenant list"
  same "$rc" 0 "sc tenant list as $1"
  has "$out" "$1" "tenants of $1"
}

setup_login() {
  login_as "$OPERATOR"
  login_as "$MEMBER"
  rc_of vmsh "incus project list -f csv -c n | sed 's/ (current)//' | sort | tr '\n' ' '"
  has "$out" "$PREFIX-$OPERATOR" "Incus projects"
  has "$out" "$PREFIX-$MEMBER" "Incus projects"
}

setup_shared_tenant() {
  if vmsh "incus project show $KT_INFRA >/dev/null 2>&1"; then
    echo "Shared Tenant $TENANT is there already"
  else
    # --member only: the tenant has no SSH key of its own, which 18q depends on.
    rc_of vmsh "SANDCASTLE_INCUS_PROJECT_PREFIX=$PREFIX sc-adm tenant create $TENANT --member $OPERATOR --member $MEMBER --cidr-pool $CIDR_POOL"
    same "$rc" 0 "sc-adm tenant create $TENANT"
    has "$out" "Member $OPERATOR granted" "tenant create"
  fi
  warm_image "$KT_INFRA-default" debian/13/cloud
  local who
  for who in "$OPERATOR" "$MEMBER"; do
    # A member enrols a Shared Tenant's remote at the sidecar's tailnet address, and there is no tailnet here.
    # The same certificate reaches the same Incus at the host's address, where the login enrolled the Personal
    # Tenant, so the remote is added there and recorded the way the switch records it.
    E2E_AS="$who" client "incus remote list -f csv | grep -q '^$TENANT[ ,]' || {
      url=\$(incus remote list -f csv | sed -n 's/^$who[^,]*,\\([^,]*\\),.*/\\1/p')
      incus remote add $TENANT \"\$url\" --auth-type=tls --accept-certificate --project $KT_INFRA-default
      sed -i 's/^remote_tenants:\$/remote_tenants:\\n  $TENANT: $TENANT/' ~/.config/sandcastle/config.yml
    }"
    E2E_AS="$who" rc_of client "sc tenant switch $TENANT && sc ls"
    same "$rc" 0 "sc tenant switch $TENANT and sc ls as $who"
  done
  rc_of vmsh "incus project get $KT_INFRA user.sandcastle.v2.sshkey"
  same "$out" "" "the Shared Tenant's own SSH key"
}

# Without a tailnet the client reaches a Machine through the VM, which routes between its bridges.
setup_connect() {
  client "sc delete probe0 --yes >/dev/null 2>&1 || true"
  rc_of client "sc create probe0"
  same "$rc" 0 "sc create probe0"
  rc_of client "sc connect probe0 -- 'echo reached-\$(hostname)'"
  same "$rc" 0 "sc connect probe0"
  has "$out" "reached-probe0" "the command's output"
  rc_of client "sc delete probe0 --yes"
  same "$rc" 0 "sc delete probe0"
}

step s1 "the VM, the nested Incus, the client and this checkout's binaries" setup_vm
step s2 "sc-adm install with the simulate token and --ingress none; /healthz from the client" setup_install
step s3 "sc login --simulate-token --skip-setup for an operator and a member" setup_login
step s4 "a Shared Tenant with both as members; sc tenant switch" setup_shared_tenant
step s5 "sc create, sc connect and sc delete from the client, no tailnet" setup_connect
