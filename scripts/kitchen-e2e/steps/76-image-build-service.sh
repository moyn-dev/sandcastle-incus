# docs/e2e-sc2.md Phase 8l (#472, PR 08/09, ADR-0042): the isolated image build service. An operator deploys it
# (`sc-adm image-build deploy`) and enrolls the Kitchen; a Launch of acme/widgets with `[image]` then builds in a
# disposable worker of the build project instead of a builder Box (miss), and a second Launch hits. A probe on the
# build network reaches the internet and none of the install's private addresses. A failing build, a build past
# its limit and a cancelled build each end with no worker left. A client that is not enrolled, or enrolled for
# another Launch Project, is refused. `unenroll` brings back the builder Box, and `destroy` removes everything.
#
# It stands on 472-dockerfile (the mock repository, di_commit and di_launch) and its prerequisites.
# shellcheck shell=bash

IBS_PROJECT=imagebuild-$PREFIX-$TENANT
IBS_DIR=/var/lib/kitchen/.config/sandcastle/image-build

ibs_ctl() { # a command on the controller's Machine
  vmsh "incus exec --project $KT_SERVICES image-build -- bash -c $(printf '%q' "set -o pipefail; $1")"
}

ibs_workers() { vmsh "incus list --project $IBS_PROJECT -f csv -c n | grep -c '^ibw-' || true"; }

# ibs_remote <request id> <Dockerfile text> [seconds before SIGTERM]: one build straight from the Kitchen's sc.
ibs_remote() {
  local id=$1 recipe=$2 stop=${3:-}
  local tar
  tar="$(printf '%s' "$recipe" | base64 -w0)"
  kitchen "set -e; rm -rf /tmp/ibs-ctx /tmp/ibs-out /tmp/ibs.tar; mkdir -p /tmp/ibs-ctx/base /tmp/ibs-ctx/recipe/.kitchen /tmp/ibs-ctx/context
    printf 'FROM ubuntu:24.04\n' >/tmp/ibs-ctx/base/Dockerfile
    echo $tar | base64 -d >/tmp/ibs-ctx/recipe/.kitchen/Dockerfile
    tar -C /tmp/ibs-ctx -cf /tmp/ibs.tar base recipe context
    chown -R kitchen: /tmp/ibs.tar"
  local cmd
  cmd="cd /tmp && runuser -u kitchen -- sc image build remote --service $IBS_DIR --key $(printf '%s' "$id$recipe" | sha256sum | cut -c1-64) --recipe .kitchen/Dockerfile --commit $(printf '%040d' 1) --repository-id 4242 --request-id $id --out /tmp/ibs-out --refresh </tmp/ibs.tar"
  if [ -n "$stop" ]; then
    kitchen "($cmd >/tmp/ibs-run.log 2>&1 & pid=\$!; sleep $stop; pkill -TERM -f '^sc image build remote .*--request-id $id( |\$)' ; wait \$pid; echo exit=\$?) ; cat /tmp/ibs-run.log | tail -5; cat /tmp/ibs-out/result.json"
  else
    kitchen "$cmd >/tmp/ibs-run.log 2>&1; echo exit=\$?; tail -5 /tmp/ibs-run.log; cat /tmp/ibs-out/result.json"
  fi
}

ibs_run() {
  kitchen_edge >/dev/null
  mock_up >/dev/null
  kitchen_mode mock
  deploy_mock
  (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"

  # Off by default: no controller, no build project, no setting.
  vmsh "sc-adm image-build destroy --tenant $TENANT --yes >/dev/null 2>&1 || true"
  rc_of kitchen "systemctl show kitchen-bake.service -p Environment | grep -c KITCHEN_IMAGE_BUILD_SERVICE || true"
  same "$out" 0 "the setting before enrollment"

  rc_of vmsh "sc-adm image-build deploy --tenant $TENANT --subnet 10.249.0.1/24 --build-minutes 20 </dev/null"
  [ "$rc" = 0 ] || fail "sc-adm image-build deploy failed"
  rc_of vmsh "sc-adm image-build deploy --tenant $TENANT --subnet 10.249.0.1/24 --build-minutes 20 </dev/null"
  has "$out" "Nothing changed." "a second deploy"
  rc_of vmsh "incus project get $IBS_PROJECT restricted.containers.privilege; incus project get $IBS_PROJECT restricted.networks.access"
  has "$out" "unprivileged" "the build project's privilege"
  rc_of vmsh "incus config trust list -f csv -c npr | grep image-build-"
  has "$out" "$IBS_PROJECT" "the controller's certificate is restricted to the build project"
  hasnt "$out" "$KT_BOXES" "the controller's certificate reaching the Launch Project"

  # The build network: a probe from the worker image reaches the internet and nothing of the install.
  local controller_ip kitchen_ip gateway
  controller_ip="$(vmsh "incus list --project $KT_SERVICES image-build -f csv -c 4 | cut -d' ' -f1")"
  kitchen_ip="$(vmsh "incus list --project $KT_SERVICES kitchen -f csv -c 4 | cut -d' ' -f1")"
  gateway="$(vmsh "ip -4 route get $kitchen_ip | sed -n 's/.* src \([0-9.]*\).*/\1/p'")"
  vmsh "incus delete -f ibw-probe --project $IBS_PROJECT >/dev/null 2>&1 || true"
  # incus launch reads instance YAML from a stdin that is not a terminal: give it none.
  vmsh "timeout 180 incus launch image-build-worker ibw-probe --project $IBS_PROJECT -c security.nesting=true </dev/null >/dev/null"
  sleep 10
  local target verdict reached=""
  for target in "$kitchen_ip:443" "$controller_ip:9471" "$gateway:8443" "$E2E_VM_GATEWAY:22" "100.100.100.100:53" "169.254.169.254:80"; do
    verdict="$(vmsh "incus exec ibw-probe --project $IBS_PROJECT -- timeout 6 bash -c 'exec 3<>/dev/tcp/${target%:*}/${target#*:}' >/dev/null 2>&1 && echo reached || echo refused")"
    echo "   probe $target: $verdict"
    [ "$verdict" = refused ] || reached+=" $target"
  done
  [ -z "$reached" ] || fail "a worker reaches$reached"
  rc_of vmsh "incus exec ibw-probe --project $IBS_PROJECT -- timeout 20 bash -c 'exec 3<>/dev/tcp/deb.debian.org/80 && echo internet'"
  has "$out" "internet" "a worker reaches the internet"
  vmsh "incus delete -f ibw-probe --project $IBS_PROJECT >/dev/null"

  # Enroll the Kitchen: its key pair is made on its Machine, its setting is a drop-in.
  rc_of vmsh "sc-adm image-build enroll --tenant $TENANT </dev/null"
  [ "$rc" = 0 ] || fail "sc-adm image-build enroll failed"
  rc_of kitchen "systemctl show kitchen-bake.service -p Environment"
  has "$out" "KITCHEN_IMAGE_BUILD_SERVICE=$IBS_DIR" "the Kitchen's setting"
  rc_of kitchen "stat -c '%a %U' $IBS_DIR/key.pem; cd /tmp && runuser -u kitchen -- sc image build service info --service $IBS_DIR"
  has "$out" "600 kitchen" "the Kitchen's key stays its own"
  has "$out" "Execution: isolated" "the Kitchen reaches the service"

  # A miss builds in a worker; a second Launch hits. IBS_SKIP_LAUNCH=1 leaves both out of a rerun.
  if [ "${IBS_SKIP_LAUNCH:-}" != 1 ]; then
    di_commit main main \
      $'kitchen-setup.toml=[features]\n\n[image]\ndockerfile = ".kitchen/Dockerfile"\nfiles = ["packages.txt"]\n' \
      $'.kitchen/Dockerfile=FROM sandcastle/kitchen-base:1\nCOPY packages.txt /tmp/packages.txt\nRUN apt-get update && xargs -a /tmp/packages.txt apt-get install -y && rm /tmp/packages.txt && echo service >/etc/ibs\n' \
      $'.kitchen/packages.txt=hello\n'
    vmsh "for a in \$(incus image alias list --project $KT_BOXES -f csv -c a | grep '^kitchen-dockerfile-'); do incus image alias delete \$a --project $KT_BOXES; done"
    local started fp
    started=$(date +%s)
    di_launch job-472-service-miss
    echo "cold Launch on the service: $(($(date +%s) - started))s"
    has "$DI_LOG" "Dockerfile image: the build service builds it in an isolated worker" "the service path"
    hasnt "$DI_LOG" "builder kb-" "a builder Box"
    for phase in builder context build package import verify alias; do
      has "$DI_LOG" "Dockerfile image: $phase done" "the $phase phase"
    done
    has "$DI_LOG" "verified: systemd, cloud-init done" "the test boot"
    fp="$(sed -n 's/.*Dockerfile image: built and verified in [0-9]*s, kitchen-dockerfile-[0-9a-f]* is \([0-9a-f]*\).*/\1/p' <<<"$DI_LOG")"
    [ -n "$fp" ] || fail "no verified image in the log"
    rc_of vmsh "incus config get $MOCK_BOX volatile.base_image --project $KT_BOXES"
    same "$out" "$fp" "the Box's image is the service's fingerprint"
    rc_of box "$MOCK_BOX" 'hello; cat /etc/ibs'
    has "$out" "Hello, world!" "hello from the image"
    has "$out" "service" "the service's image"
    rc_of ibs_workers
    same "$out" 0 "workers after a build"
    started=$(date +%s)
    di_launch job-472-service-hit
    echo "warm Launch: $(($(date +%s) - started))s"
    has "$DI_LOG" "Dockerfile image: hit," "the hit"
    hasnt "$DI_LOG" "the build service builds it" "a build on a hit"
  fi

  # A failing build: the phase and Docker's words, no worker left.
  rc_of ibs_remote ibs-fail $'FROM sandcastle/kitchen-base:1\nRUN echo failing-on-purpose && false\n'
  has "$out" '"code": "build_failed"' "the failed build's code"
  has "$out" '"phase": "build"' "the failed build's phase"
  rc_of ibs_workers
  same "$out" 0 "workers after a failed build"

  # The limits of a running worker, and a cancelled build.
  rc_of ibs_remote ibs-cancel $'FROM sandcastle/kitchen-base:1\nRUN sleep 900\n' 150
  has "$out" '"ok": false' "the cancelled build's result"
  sleep 30
  rc_of ibs_workers
  same "$out" 0 "workers after a cancelled build"
  rc_of ibs_ctl "journalctl -u sandcastle-image-build --no-pager | grep -c 'deleted' || true"

  # The worker's bounds, read from a worker while it builds.
  kitchen "(cd /tmp && runuser -u kitchen -- sc image build remote --service $IBS_DIR --key $(printf limits | sha256sum | cut -c1-64) --recipe .kitchen/Dockerfile --commit $(printf '%040d' 2) --repository-id 4242 --request-id ibs-limits --out /tmp/ibs-limits --refresh </tmp/ibs.tar >/dev/null 2>&1 &)"
  local w=""
  for _ in $(seq 1 60); do
    w="$(vmsh "incus list --project $IBS_PROJECT -f csv -c n | grep '^ibw-' | sed -n 1p" || true)"
    [ -n "$w" ] && break
    sleep 2
  done
  [ -n "$w" ] || fail "no worker started for the limits build"
  rc_of vmsh "incus config get $w limits.cpu --project $IBS_PROJECT; incus config get $w limits.memory --project $IBS_PROJECT; incus config get $w limits.processes --project $IBS_PROJECT; incus config get $w security.privileged --project $IBS_PROJECT; incus config device get $w eth0 network --project $IBS_PROJECT 2>/dev/null || incus profile device get default eth0 network --project $IBS_PROJECT"
  has "$out" "4096MiB" "the worker's memory limit"
  has "$out" "ibn-" "the worker's network"
  vmsh "for _ in \$(seq 1 60); do incus exec $w --project $IBS_PROJECT -- test -d /work </dev/null >/dev/null 2>&1 && break; sleep 2; done"
  rc_of vmsh "incus exec $w --project $IBS_PROJECT -- sh -c 'nproc; cat /sys/fs/cgroup/memory.max 2>/dev/null; ls /run/secrets 2>&1 | sed -n 1p; env | grep -ci token || true'"
  has "$out" "No such file" "no secrets on the worker"
  kitchen "cd /tmp && runuser -u kitchen -- sc image build service cancel --service $IBS_DIR --repository-id 4242 --request-id ibs-limits"
  sleep 30
  rc_of ibs_workers
  same "$out" 0 "workers after the cancel by request id"

  # A build past its limit fails with deadline and leaves no worker.
  vmsh "sc-adm image-build deploy --tenant $TENANT --subnet 10.249.0.1/24 --build-minutes 1 </dev/null >/dev/null"
  rc_of ibs_remote ibs-deadline $'FROM sandcastle/kitchen-base:1\nRUN sleep 900\n'
  has "$out" "_deadline" "the build past its limit"
  rc_of ibs_workers
  same "$out" 0 "workers after a deadline"
  vmsh "sc-adm image-build deploy --tenant $TENANT --subnet 10.249.0.1/24 --build-minutes 20 </dev/null >/dev/null"

  # Refusals: no client certificate, a certificate nobody enrolled, one enrolled for another Launch Project.
  local job
  job="$(kitchen "cat /tmp/ibs-out/result.json" | jq -r .job_id)"
  rc_of kitchen "curl -sk -m 10 -o /dev/null -w '%{http_code}' -X POST https://$controller_ip:9471/v1/service; echo \" curl=\$?\""
  hasnt "$out" "200" "an answer without a client certificate"
  kitchen "set -e; rm -rf /tmp/ibs-stranger; cd /tmp && runuser -u kitchen -- sc image build service identity --dir /tmp/ibs-stranger >/dev/null; cp $IBS_DIR/service.json /tmp/ibs-stranger/; chown -R kitchen: /tmp/ibs-stranger"
  rc_of kitchen "cd /tmp && runuser -u kitchen -- sc image build service status --service /tmp/ibs-stranger --repository-id 4242 --job $job"
  [ "$rc" != 0 ] || fail "an unenrolled certificate was answered"
  local stranger_fp
  stranger_fp="$(kitchen "cd /tmp && runuser -u kitchen -- sc image build service identity --dir /tmp/ibs-stranger --output json" | jq -r .fingerprint)"
  # The enrollment file gets a second entry for another Launch Project, written as the enroll command writes it.
  ibs_ctl "cat /var/lib/sandcastle-image-build/enrollments.json" |
    jq --arg fp "$stranger_fp" '.enrollments += [{fingerprint: $fp, launch_project: "other", github_host: "github.com", label: "e2e other", not_after: "2099-01-01T00:00:00Z", enrolled_at: "2026-01-01T00:00:00Z"}]' >/tmp/ibs-enrollments.json
  incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- incus file push - "image-build/var/lib/sandcastle-image-build/enrollments.json.new" --project "$KT_SERVICES" --mode 0600 </tmp/ibs-enrollments.json
  ibs_ctl "set -e; f=/var/lib/sandcastle-image-build/enrollments.json; chown imagebuild: \$f.new; mv \$f.new \$f"
  rc_of kitchen "cd /tmp && runuser -u kitchen -- sc image build service status --service /tmp/ibs-stranger --repository-id 4242 --job $job"
  has "$out" "not_found" "another Launch Project's client"
  rc_of kitchen "cd /tmp && runuser -u kitchen -- sc image build service status --service $IBS_DIR --repository-id 4242 --job $job"
  [ "$rc" = 0 ] || fail "the Kitchen's own client is refused its job"

  # Unenroll: the Kitchen builds in its builder Box again.
  rc_of vmsh "sc-adm image-build unenroll --tenant $TENANT </dev/null"
  rc_of kitchen "systemctl show kitchen-bake.service -p Environment | grep -c KITCHEN_IMAGE_BUILD_SERVICE || true"
  same "$out" 0 "the setting after unenroll"
  di_commit main main \
    $'kitchen-setup.toml=[features]\n\n[image]\ndockerfile = ".kitchen/Dockerfile"\nfiles = ["packages.txt"]\n' \
    $'.kitchen/packages.txt=hello\n' \
    ".kitchen/Dockerfile=FROM sandcastle/kitchen-base:1
RUN echo builder-box-$(date +%s) >/etc/ibs
"
  di_launch job-472-service-off
  has "$DI_LOG" "builder kb-" "the builder Box with the setting off"
  hasnt "$DI_LOG" "the build service builds it" "the service with the setting off"

  # Destroy: nothing of the service is left.
  rc_of vmsh "sc-adm image-build destroy --tenant $TENANT --yes </dev/null"
  [ "$rc" = 0 ] || fail "destroy failed"
  rc_of vmsh "incus project list -f csv -c n | grep -c '^$IBS_PROJECT' || true; incus network list -f csv -c n | grep -c '^ibn-' || true; incus list --project $KT_SERVICES -f csv -c n | grep -c '^image-build' || true; incus config trust list -f csv -c n | grep -c image-build- || true"
  same "$(grep -E '^[0-9]+$' <<<"$out" | xargs)" "0 0 0 0" "what destroy leaves"
}

step 472-service "the isolated image build service: deploy, enroll, a Launch misses then hits on a worker, the build network reaches the internet only, failing, cancelled and late builds leave no worker, strangers are refused, unenroll restores the builder Box" ibs_run
