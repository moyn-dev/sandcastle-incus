# docs/e2e-sc2.md Phase 18: `sc-adm kitchen deploy`, status, update, destroy (#256). The operator's admin side is
# root on the VM, which has the admin Incus socket and no `sc login`.
# shellcheck shell=bash

# deploy [extra flags…]: the Phase 18 command. KITCHEN_DEPLOY_SETTINGS replaces the simulated-GitHub settings
# once a later step points the Kitchen at the mock GitHub.
deploy_flags() {
  printf '%s ' --tenant "$TENANT" --hostname "$KITCHEN_HOST" --launch-project boxes --github-org "$GITHUB_ORG" \
    --auth-hostname "$AUTH_HOST" --kitchen-binary "$SRC/bin/kitchen"
  # A checkout without the pages slice has no such flag.
  ! vmsh "sc-adm kitchen deploy --help 2>&1 | grep -c -- --herdr-links >/dev/null" 9>/dev/null || printf '%s ' --herdr-links
}
deploy() { # <admins> [extra flags…]
  local admins="$1"
  shift
  vmsh "sc-adm kitchen deploy $(deploy_flags) --admins $admins --simulate-github-token $KITCHEN_SIM_TOKEN $* </dev/null"
}
# deploy_mock [extra flags…]: the Kitchen against the mock, with its GitHub App, the proxy and the brain.
deploy_mock() {
  vmsh "umask 077; printf '%s' kitchenmock-secret >/root/kitchen-e2e-client-secret
    printf '%s\n' 'KITCHEN_JOT_URL=https://$MOCK_HOST' 'KITCHEN_PROXY_URL=http://$MOCK_HOST:3000' 'KITCHEN_PROXY_API_KEY=e2e-proxy-key' ${KITCHEN_E2E_ENV_EXTRA:-} >/root/kitchen-e2e.env"
  # The brain and the summary model are the mock too, where the checkout has the brain slice.
  local brain=""
  if vmsh "sc-adm kitchen deploy --help 2>&1 | grep -c -- --brain-url >/dev/null" 9>/dev/null; then
    vmsh "umask 077; printf '%s' e2e-brain-token >/root/kitchen-e2e-brain-token; printf '%s' e2e-model-key >/root/kitchen-e2e-model-key"
    brain="--brain-url http://$MOCK_HOST:3000 --brain-token-file /root/kitchen-e2e-brain-token --summary-model-url http://$MOCK_HOST:3000 --summary-model-key-file /root/kitchen-e2e-model-key --brain-page-url 'http://$MOCK_HOST:3000/_mock/pages?slug='"
  fi
  vmsh "sc-adm kitchen deploy $(deploy_flags) --admins alice --no-publish --github-client-id Iv1.kitchenmock --github-client-secret-file /root/kitchen-e2e-client-secret --github-url https://$MOCK_HOST --env-file /root/kitchen-e2e.env $brain $* </dev/null" >/dev/null
}
# kitchen_mode simulated|mock: deploy the Kitchen for the steps that follow, when it is in another mode. The third
# mode, a Kitchen that set up its own GitHub App, is what steps/70-github-app.sh leaves behind.
kitchen_mode() {
  local now=app
  if kitchen "grep -q '^KITCHEN_SIMULATE_GITHUB_TOKEN=\"..*\"' /etc/kitchen/env"; then
    now=simulated
  elif kitchen "grep -q '^GITHUB_CLIENT_ID=\"..*\"' /etc/kitchen/env"; then
    now=mock
  fi
  [ "$now" != "$1" ] || return 0
  if [ "$1" = simulated ]; then
    deploy "$OPERATOR" --no-publish >/dev/null
  else
    deploy_mock
  fi
  local n=0
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do
    n=$((n + 1))
    [ "$n" -lt 30 ] || fail "the Kitchen did not come back after the deploy"
    sleep 1
  done
}

web_started() { kitchen "systemctl show -p ActiveEnterTimestamp --value kitchen-web"; }
key_sums() { kitchen "sha256sum /etc/kitchen/app.key /var/lib/kitchen/.config/sandcastle/incus/client.crt | cut -d' ' -f1 | tr '\n' ' '"; }
fingerprint_of() { sed -n 's/^Credential: certificate \([0-9a-f]\{12\}\).*/\1/p' <<<"$1" | sed -n 1p; }
healthz() { kitchen "curl -s -o /dev/null -w '%{http_code}' ${1:+-H 'Host: $1'} http://127.0.0.1:8080/healthz"; }

k18a() {
  rc_of vmsh "incus project get $KT_INFRA user.sandcastle.v2.sshkey"
  local key_before="$out"
  rc_of deploy "$OPERATOR" --no-publish
  same "$rc" 0 "exit of the deploy"
  has "$out" "Kitchen: machine kitchen in project services of tenant $TENANT (Incus project $KT_SERVICES)" "deploy output"
  matches "$out" "Launch Project: .*$TENANT/boxes \(Incus project $KT_BOXES\)" "deploy output"
  matches "$out" "Credential: certificate [0-9a-f]{12}, restricted to $KT_BOXES" "deploy output"
  matches "$out" "^Health: " "deploy output"
  matches "$out" "^Not reachable by name\. Run this command again without --no-publish " "deploy output"
  matches "$out" "^(Changed: |Nothing changed\.)" "deploy output"
  matches "$out" "WARNING: simulated GitHub mode ENABLED for the Kitchen at $KITCHEN_HOST\..*DO NOT run this in production\." "deploy stderr"
  hasnt "$out" "$KITCHEN_SIM_TOKEN" "deploy output"
  rc_of vmsh "incus project list -f csv -c n"
  has "$out" "$KT_SERVICES" "Incus projects"
  has "$out" "$KT_BOXES" "Incus projects"
  rc_of vmsh "incus project get $KT_INFRA user.sandcastle.v2.kitchen | jq -c '{project, machine, hostname, fp: (.fingerprint | length > 0), key: (.sshKey | startswith(\"ssh-ed25519 \"))}'"
  same "$out" "{\"project\":\"services\",\"machine\":\"kitchen\",\"hostname\":\"$KITCHEN_HOST\",\"fp\":true,\"key\":true}" "the Kitchen record"
  rc_of vmsh "incus project get $KT_INFRA user.sandcastle.v2.sshkey"
  same "$out" "$key_before" "the tenant's own SSH key after the deploy"
}

k18b() {
  same "$(healthz "$KITCHEN_HOST")" 200 "/healthz with the Kitchen's Host"
  same "$(healthz)" 400 "/healthz without the Host header"
}

k18c() {
  rc_of kitchen "systemctl is-active kitchen-web kitchen-queue kitchen-bake kitchen-scheduler.timer | tr '\n' ' '"
  same "$out" "active active active active " "the units"
  rc_of kitchen "systemctl show -p ExecStart --value kitchen-bake"
  has "$out" "queue:work --queue=bakes" "the bake worker takes the bakes queue"
  rc_of kitchen "stat -c '%a %U:%G' /etc/kitchen/env /etc/kitchen/app.key | tr '\n' ' '"
  same "$out" "600 root:root 600 root:root " "modes of env and app.key"
  rc_of kitchen "stat -c '%a %U' /var/lib/kitchen/.config/sandcastle/incus/client.key"
  same "$out" "600 kitchen" "mode of the Incus client key"
  rc_of kitchen "journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager | grep -c -F -e '$KITCHEN_SIM_TOKEN' -e \"\$(cat /etc/kitchen/app.key)\" || true"
  same "$out" 0 "secrets in the journal"
}

k18d() {
  local started sums env_sum
  started="$(web_started)"
  sums="$(key_sums)"
  env_sum="$(kitchen "sha256sum /etc/kitchen/env | cut -d' ' -f1")"
  rc_of deploy "$OPERATOR" --no-publish
  same "$rc" 0 "exit of the second deploy"
  same "$(last_line "$out")" "Nothing changed." "last line"
  same "$(key_sums)" "$sums" "app key and certificate"
  same "$(kitchen "sha256sum /etc/kitchen/env | cut -d' ' -f1")" "$env_sum" "/etc/kitchen/env"
  same "$(web_started)" "$started" "kitchen-web start time (no restart)"
  rc_of kitchen "test ! -e /etc/kitchen/restart-pending && echo gone"
  same "$out" gone "/etc/kitchen/restart-pending"
}

k18e() {
  warm_image "$KT_BOXES" debian/13/cloud
  kitchen_sc "delete probe --yes >/dev/null 2>&1 || true"
  rc_of kitchen_sc "list"
  same "$rc" 0 "sc list as kitchen"
  rc_of kitchen_sc "create probe"
  same "$rc" 0 "sc create probe as kitchen"
  rc_of vmsh "incus list --project $KT_BOXES -f csv -c ns probe"
  has "$out" "probe,RUNNING" "the probe is in the Launch Project"
  rc_of kitchen_sc "connect probe -- true"
  same "$rc" 0 "sc connect probe -- true as kitchen"
  rc_of kitchen_sc "connect -q probe -- 'echo over-ssh-\$(whoami)'"
  matches "$out" "^over-ssh-" "a command over the Kitchen's SSH key"
  rc_of kitchen_sc "delete probe --yes"
  same "$rc" 0 "sc delete probe as kitchen"
}

k18f() {
  rc_of kitchen_sc "ls 'services:*'"
  [ "$rc" -ne 0 ] || fail "sc ls 'services:*' succeeded as kitchen"
  has "$out" "project services not found in tenant $TENANT" "the refusal"
  rc_of kitchen_sc "create services:intruder"
  [ "$rc" -ne 0 ] || fail "sc create services:intruder succeeded as kitchen"
  has "$out" 'project "services" not found' "the refusal"
  rc_of vmsh "incus list --project $KT_SERVICES -f csv -c n"
  same "$out" kitchen "Machines in the services project"
  rc_of vmsh "incus config trust list --format json | jq -c '.[] | select(.name==\"kitchen-$KT_INFRA\") | {restricted, projects}'"
  same "$out" "{\"restricted\":true,\"projects\":[\"$KT_BOXES\"]}" "the trust entry"
  rc_of vmsh "sc-adm kitchen status"
  has "$out" "restricted to $KT_BOXES" "status"
}

k18g() {
  local started sums
  started="$(web_started)"
  sums="$(key_sums)"
  rc_of deploy "$OPERATOR,other" --no-publish
  same "$rc" 0 "exit of the deploy with another admin"
  same "$(last_line "$out")" "Changed: /etc/kitchen/env, restart of the units" "last line"
  differs "$(web_started)" "$started" "kitchen-web start time"
  same "$(key_sums)" "$sums" "app key and certificate"
  same "$(healthz "$KITCHEN_HOST")" 200 "/healthz after the restart"
}

k18h() { skip "needs a Cloudflare token and a Public DNS Zone: a Machine Tunnel cannot be published without them"; }

k18i() {
  rc_of deploy "$OPERATOR,other"
  [ "$rc" -ne 0 ] || fail "the deploy without --no-publish succeeded with no sc login and no zone"
  has "$out" "the Kitchen is deployed and answers /healthz, but https://$KITCHEN_HOST does not reach it" "the error"
  has "$out" "--no-publish" "the error"
  same "$(healthz "$KITCHEN_HOST")" 200 "/healthz after the failed publish"
}

k18j() {
  rc_of vmsh "sc-adm kitchen status"
  same "$rc" 0 "sc-adm kitchen status"
  local want
  for want in "$KT_SERVICES" kitchen running "$KITCHEN_HOST" boxes "GitHub: SIMULATED." "DO NOT run this in production." \
    kitchen-web kitchen-queue kitchen-bake kitchen-scheduler "Health:" "Machine Tunnel:" "Credential:"; do
    has "$out" "$want" "status"
  done
}

k18k() {
  rc_of vmsh "sc-adm update --check"
  matches "$out" "kitchen" "the fleet table"
  matches "$out" "$KT_SERVICES/kitchen|kitchen .*$KT_SERVICES" "the Kitchen's row"
  echo "NOT RUN: sc-adm update --yes with a release that carries kitchen-linux-<arch>.tar.gz. No such release exists, and the updater reads api.github.com only."
}

k18m() {
  kitchen "touch /etc/kitchen/restart-pending"
  local started
  started="$(web_started)"
  rc_of deploy "$OPERATOR,other" --no-publish
  same "$rc" 0 "exit of the deploy after an interrupted one"
  same "$(last_line "$out")" "Changed: restart of the units" "last line"
  differs "$(web_started)" "$started" "kitchen-web start time"
  rc_of kitchen "test ! -e /etc/kitchen/restart-pending && echo gone"
  same "$out" gone "the mark"
  rc_of deploy "$OPERATOR,other" --no-publish
  same "$(last_line "$out")" "Nothing changed." "last line of one more deploy"
}

k18n() {
  local flags
  for flags in "--machine kitchen2" "--project tools"; do
    rc_of deploy "$OPERATOR,other" --no-publish "$flags"
    [ "$rc" -ne 0 ] || fail "the deploy with $flags succeeded"
    has "$out" "machine kitchen in project services" "the refusal of $flags"
    has "$out" "sc-adm kitchen destroy --tenant $TENANT" "the refusal of $flags"
  done
  rc_of vmsh "incus list --project $KT_SERVICES -f csv -c n"
  same "$out" kitchen "Machines in the services project"
  rc_of vmsh "incus project list -f csv -c n"
  hasnt "$out" "$KT_INFRA-tools" "Incus projects"
  echo "NOT RUN: the refusal of a new --hostname while the old one is published. It needs the tunnel of 18h."
}

k18o() {
  client "sc delete fake --yes >/dev/null 2>&1 || true"
  rc_of client "sc create fake && sc incus config set fake user.sandcastle.kind kitchen"
  same "$rc" 0 "a member's Machine that calls itself a Kitchen"
  rc_of vmsh "sc-adm update --check"
  same "$(grep -c "kitchen" <<<"$(grep -i 'kitchen' <<<"$out" | grep -v fake)")" 1 "kitchen rows in the fleet table"
  hasnt "$out" "default/fake" "the fleet table"
  rc_of vmsh "sc-adm kitchen status"
  same "$(grep -c '^Kitchen' <<<"$out")" 1 "Kitchens in status"
  # The question is asked on a terminal only.
  rc_of vmsh "(sleep 2; echo no) | script -qec 'sc-adm kitchen destroy' /dev/null"
  has "$out" "Delete the Kitchen $KT_SERVICES/kitchen with its database?" "what destroy would remove"
  has "$out" "delete canceled" "the answer no"
  rc_of vmsh "sc-adm kitchen destroy </dev/null"
  has "$out" "refusing to destroy the Kitchen without --yes" "destroy without a terminal"
  local record
  record="$(vmsh "incus project get $KT_INFRA user.sandcastle.v2.kitchen")"
  rc_of client "sc incus project set $KT_INFRA user.sandcastle.v2.kitchen '{}'"
  [ "$rc" -ne 0 ] || fail "a member wrote the Kitchen record"
  same "$(vmsh "incus project get $KT_INFRA user.sandcastle.v2.kitchen")" "$record" "the Kitchen record"
  rc_of client "sc delete fake --yes"
  same "$rc" 0 "sc delete fake"
}

# The accepted limit of #278. It is recorded, not judged.
k18p() {
  E2E_AS="$MEMBER" rc_of client "sc connect services:kitchen -- 'sudo cat /etc/kitchen/env | grep -c KITCHEN_'"
  # The count is the last line: sc writes where it connects, and why a connect is slow, before it.
  if [ "$rc" -eq 0 ] && [ "$(last_line "$out")" -gt 0 ] 2>/dev/null; then
    recorded "the limit of #278 still holds: a member who is not an operator reads /etc/kitchen/env"
  else
    recorded "the limit of #278 no longer holds here: close #278 if this is the intended boundary"
  fi
}

k18q() {
  echo "NOT RUN: the refusal while a tunnel is published. It needs the tunnel of 18h."
  local sums
  sums="$(key_sums)"
  # The Machine goes with its journal: what the Kitchen logged up to here is kept on the VM.
  vmsh "incus exec --project $KT_SERVICES kitchen -- journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake --no-pager -o short-iso >/root/kitchen-journal-before-destroy.txt" >/dev/null
  rc_of kitchen_journal_mode
  local kitchen_key
  kitchen_key="$(vmsh "incus project get $KT_INFRA user.sandcastle.v2.kitchen | jq -r .sshKey | cut -d' ' -f2")"
  rc_of vmsh "sc-adm kitchen destroy --yes"
  same "$rc" 0 "sc-adm kitchen destroy --yes"
  rc_of vmsh "incus list --project $KT_SERVICES -f csv -c n"
  same "$out" "" "Machines in the services project"
  rc_of vmsh "incus config trust list --format json | jq -r '.[].name' | grep -c '^kitchen-$KT_INFRA\$' || true"
  same "$out" 0 "trust entries of the Kitchen"
  rc_of vmsh "incus project get $KT_INFRA user.sandcastle.v2.kitchen"
  same "$out" "" "the Kitchen record"
  rc_of vmsh "incus profile show default --project $KT_BOXES | grep -c -F '$kitchen_key' || true"
  same "$out" 0 "the Kitchen's key in the Launch Project's profile"
  rc_of vmsh "incus project show $KT_BOXES >/dev/null && echo there"
  same "$out" there "the Launch Project"
  rc_of vmsh "sc-adm kitchen destroy --yes"
  has "$out" "no Kitchen is deployed on this install" "a second destroy"
  # 18l: an install without a Kitchen.
  rc_of vmsh "sc-adm update --check"
  hasnt "$out" kitchen "the fleet table without a Kitchen"
  rc_of deploy "$OPERATOR" --no-publish
  same "$rc" 0 "a deploy after the destroy"
  differs "$(key_sums)" "$sums" "app key and certificate after the redeploy"
  same "$(healthz "$KITCHEN_HOST")" 200 "/healthz after the redeploy"
  rc_of kitchen_journal_mode
}

k18a_and_mode() {
  k18a
  # Recorded, not judged here: step ct-l asserts it.
  rc_of kitchen_journal_mode
  rc_of kitchen "systemctl is-active kitchen-web kitchen-queue | tr '\n' ' '"
}
step 18a "sc-adm kitchen deploy --no-publish: projects, credential, record" k18a_and_mode
step 18b "/healthz answers 200 with the Host, 400 without" k18b
step 18c "the four units run; env, app key and client key are private" k18c
step 18d "a second deploy changes nothing and restarts nothing" k18d
step 18e "the Kitchen's credential lists, creates, connects and deletes in the Launch Project" k18e
step 18f "the Kitchen's credential is refused outside the Launch Project" k18f
step 18g "a changed setting rewrites env and restarts the units" k18g
step 18h "publish through a Machine Tunnel" k18h
step 18i "publish without a login: deployed, then a clear error" k18i
step 18j "sc-adm kitchen status" k18j
step 18k "sc-adm update --check lists the Kitchen" k18k
step 18m "an interrupted deploy finishes its restart" k18m
step 18n "one Kitchen per tenant: another machine or project is refused" k18n
step 18o "a Machine that calls itself a Kitchen is not one" k18o
step 18p "a member reads the Kitchen's env (accepted limit, #278)" k18p
step 18q "destroy, a second destroy, update without a Kitchen (18l), redeploy" k18q
