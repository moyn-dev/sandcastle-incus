# docs/e2e-sc2.md Phase 8k (#472, MVP-B): a Kitchen Launch of a repository whose default branch has `[image]`.
# kitchen-mock's acme/widgets gets, on main, a Dockerfile FROM sandcastle/kitchen-base:1 that installs the package
# hello. The first Launch misses: a builder Box kb-<12 hex> builds the image, sc packages and imports it, a
# verifier Box kv-<12 hex> boots it, and only then the alias kitchen-dockerfile-<32 hex> names it. The Box boots
# that fingerprint with hello and the checkout of issue 1. A second Launch, after a change to the Dockerfile on
# the branch issues/1 alone, hits: no builder, the same fingerprint, the branch's change in the checkout and not in
# the image. A mock reset takes [image] away again, and the Launch is the stock one.
#
# It stands on the steps of the group mock (the Kitchen at the mock, its App) and on 8f (kitchen-box-latest).
# shellcheck shell=bash

DI_BARE=/var/lib/kitchen-mock/repositories/acme/widgets.git

# di_commit <branch> <from> <file=content>...: one commit on the mock's bare repository, written in a clone.
di_commit() {
  local branch=$1 from=$2 files="" pair
  shift 2
  for pair in "$@"; do
    files+="mkdir -p \"\$(dirname '${pair%%=*}')\"; echo $(printf '%s' "${pair#*=}" | base64 -w0) | base64 -d >'${pair%%=*}'; "
  done
  mock "set -e; rm -rf /tmp/di && git clone -q $DI_BARE /tmp/di && cd /tmp/di && git checkout -q -B $branch origin/$from
    $files
    git add -A && git -c user.name=e2e -c user.email=e2e@example.com commit -qm 'e2e: $branch' && git push -q -f origin HEAD:refs/heads/$branch; rm -rf /tmp/di"
}

di_launch() { # <log name> [keep]: with keep, the Box is launched again as it is
  [ "${2:-}" = keep ] || client "sc delete boxes:$MOCK_BOX --yes >/dev/null 2>&1 || true"
  github_signin alice alice >/dev/null
  rc_of browser "post alice /$MOCK_REPO/issues/1"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end alice $job 600 >$1.json; jq -c '{state: .props.job.state, failure: .props.job.failure}' $1.json"
  echo "$out"
  DI_LOG="$(browser "jq -r '.props.phases[].lines[]' $1.json")"
  grep -E '^(Dockerfile image|creating from|!!)' <<<"$DI_LOG" || true
  has "$out" '"state":"done"' "the job"
}

di_run() {
  kitchen_edge >/dev/null
  mock_up >/dev/null
  kitchen_mode mock
  # kitchen_mode keeps a Kitchen that is in mock mode already: this deploy puts this checkout's build on it.
  deploy_mock
  (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"

  di_commit main main \
    $'kitchen-setup.toml=[features]\n\n[image]\ndockerfile = ".kitchen/Dockerfile"\nfiles = ["packages.txt"]\n' \
    $'.kitchen/Dockerfile=FROM sandcastle/kitchen-base:1\nCOPY . /opt/launch-context/\nRUN apt-get update && xargs -a /opt/launch-context/packages.txt apt-get install -y\n' \
    $'.kitchen/packages.txt=hello\n' \
    $'.kitchen/sentinel.txt=never in the image\n'
  # A builder or verifier an earlier run left is the Kitchen's to delete; aliases of earlier runs go here.
  vmsh "for a in \$(incus image alias list --project $KT_BOXES -f csv -c a | grep '^kitchen-dockerfile-'); do incus image alias delete \$a --project $KT_BOXES; done"

  local started first second fp
  started=$(date +%s)
  di_launch job-472-miss
  echo "cold Launch: $(($(date +%s) - started))s"
  has "$DI_LOG" "Dockerfile image: .kitchen/Dockerfile from refs/heads/main at " "the pinned default commit"
  has "$DI_LOG" "recipe sha256 " "the recipe's SHA-256"
  has "$DI_LOG" ": miss, kitchen-dockerfile-" "the miss"
  has "$DI_LOG" "verified: systemd, cloud-init done" "the verifier"
  has "$DI_LOG" "docker build printed " "the count of Docker's lines"
  local docker_lines
  docker_lines="$(browser "jq -r '.props.phases[].lines[]' job-472-miss.json | grep -c '^#[0-9]' || true")"
  [ "$docker_lines" -le 60 ] || fail "the log holds $docker_lines of Docker's step lines, more than the tail of 60"
  first="$(sed -n 's/.*Dockerfile image: built and verified in [0-9]*s, \(kitchen-dockerfile-[0-9a-f]*\) is \([0-9a-f]*\).*/\1 \2/p' <<<"$DI_LOG")"
  [ -n "$first" ] || fail "no verified image in the log"
  fp="${first#* }"
  rc_of vmsh "incus config get $MOCK_BOX volatile.base_image --project $KT_BOXES"
  same "$out" "$fp" "the Box's image"
  rc_of vmsh "incus image alias list --project $KT_BOXES -f csv -c af | grep '^${first% *},'"
  has "$out" "${fp:0:12}" "the alias names the verified fingerprint"
  rc_of vmsh "incus image alias list --project $KT_BOXES -f csv -c a | grep -c '^kitchen-dockerfile-candidate-' || true"
  same "$out" 0 "candidate aliases left"
  rc_of vmsh "incus image show $fp --project $KT_BOXES | grep '^public:'"
  same "$out" "public: false" "the image is private"
  rc_of vmsh "incus list --project $KT_BOXES -f csv -c n | grep -E '^k[bv]-' || true"
  same "$out" "" "builder and verifier Boxes left"
  rc_of box "$MOCK_BOX" 'hello; git -C ~/widgets rev-parse --abbrev-ref HEAD; systemctl --user is-active kitchen-t3.service'
  has "$out" "Hello, world!" "hello from the image"
  has "$out" "issues/1" "the checkout of issue 1"
  same "$(last_line "$out")" active "T3 on the Box"

  rc_of box "$MOCK_BOX" 'cd /opt/launch-context && find . -mindepth 1 -print | LC_ALL=C sort && cat packages.txt'
  same "$out" $'./Dockerfile\n./packages.txt\nhello' "COPY . includes only the Dockerfile and selected package list"

  di_commit issues/1 main \
    $'kitchen-setup.toml=[features]\n\n[image]\ndockerfile = ".kitchen/Dockerfile"\nfiles = ["packages.txt", "sentinel.txt"]\n' \
    $'.kitchen/Dockerfile=FROM sandcastle/kitchen-base:1\nRUN touch /pr-only\n' \
    $'.kitchen/packages.txt=branch-only\n'
  started=$(date +%s)
  di_launch job-472-hit
  echo "warm Launch: $(($(date +%s) - started))s"
  has "$DI_LOG" "Dockerfile image: hit, ${first% *} is $fp" "the hit"
  hasnt "$DI_LOG" "builder kb-" "a builder on a hit"
  rc_of vmsh "incus config get $MOCK_BOX volatile.base_image --project $KT_BOXES"
  same "$out" "$fp" "the second Box's image"
  rc_of box "$MOCK_BOX" 'cd ~/widgets && grep -q pr-only .kitchen/Dockerfile && grep -q sentinel.txt kitchen-setup.toml &&
    test ! -e /pr-only && cat .kitchen/packages.txt /opt/launch-context/packages.txt && cat .kitchen/sentinel.txt'
  same "$out" $'branch-only\nhello\nnever in the image' "branch inputs in the checkout and default inputs in the image"
  box "$MOCK_BOX" 'echo unpushed > ~/widgets/local-work'
  second="$fp"

  # MVP-C: alice, a Kitchen admin, rebuilds the key's image. The alias moves to a new, verified image; the image
  # before keeps kitchen-dockerfile-previous-<32 hex>.
  cli_as alice
  rc_of cli_sc rebuild alice "kitchen image rebuild $MOCK_REPO --json"
  has "$out" "rc=0" "sc kitchen image rebuild"
  local rebuild_job rebuilt key32
  rebuild_job="$(cli_stdout "$out" | jq -r .job)"
  github_signin alice alice >/dev/null
  rc_of browser "job_end alice /jobs/$rebuild_job 600 >job-472-rebuild.json; jq -r .props.job.state job-472-rebuild.json"
  same "$out" "done" "the rebuild job"
  rebuilt="$(browser "jq -r '.props.phases[].lines[]' job-472-rebuild.json" | sed -n 's/.*Dockerfile image: rebuilt, [a-z0-9-]* is \([0-9a-f]*\).*/\1/p')"
  [ -n "$rebuilt" ] || fail "no rebuilt image in the rebuild's log"
  differs "$rebuilt" "$fp" "the rebuilt image"
  key32="${first% *}"
  key32="${key32#kitchen-dockerfile-}"
  rc_of vmsh "incus image alias list --project $KT_BOXES -f csv -c af | grep -E '^kitchen-dockerfile-(previous-)?$key32,'"
  has "$out" "${rebuilt:0:12}" "the cache alias names the rebuilt image"
  has "$out" "${fp:0:12}" "the previous alias names the image before"

  # MVP-C: the default branch's Dockerfile moves; a relaunch of the Box as it is logs the drift and keeps its disk.
  di_commit main main $'.kitchen/Dockerfile=FROM sandcastle/kitchen-base:1\nCOPY packages.txt /tmp/packages.txt\nRUN echo drift >/etc/kitchen-drift\n'
  di_launch job-472-drift keep
  has "$DI_LOG" "Dockerfile image drift: the Box was created from ${first% *} ($fp)" "the drift line"
  hasnt "$DI_LOG" "builder kb-" "a builder on a relaunch"
  rc_of vmsh "incus config get $MOCK_BOX volatile.base_image --project $KT_BOXES"
  same "$out" "$fp" "the relaunched Box's image"

  rc_of box "$MOCK_BOX" 'cat ~/widgets/local-work'
  same "$out" unpushed "local work after a relaunch with image drift"

  local marker="kitchen-mount-$$-$RANDOM"
  box "$MOCK_BOX" "echo shared > /workspace/$marker && touch ~/$marker && sudo touch /opt/$marker"

  # No [image] on the default branch: the stock Launch.
  rc_of browser "mockctl reset -X POST -o /dev/null -w '%{http_code}'"
  same "$out" 200 "the mock's reset"
  # The reset forgets the Kitchen's App too; a Box's token comes from it.
  (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"
  di_commit issues/1 main \
    $'kitchen-setup.toml=[features]\n\n[image]\ndockerfile = ".kitchen/Dockerfile"\n' \
    $'.kitchen/Dockerfile=FROM sandcastle/kitchen-base:1\nRUN touch /branch-only-image\n'
  mock_launch
  rc_of box "$MOCK_BOX" 'test ! -e /branch-only-image && grep -Fx "RUN touch /branch-only-image" ~/widgets/.kitchen/Dockerfile'
  same "$out" "RUN touch /branch-only-image" "the branch-only opt-in is checked out on a stock Box"
  rc_of vmsh "incus config get $MOCK_BOX volatile.base_image --project $KT_BOXES"
  differs "$out" "$second" "the stock Box's image"
  rc_of browser "jq -r '.props.phases[].lines[]' job-mock.json | grep -c 'Dockerfile image' || true"
  same "$out" 0 "Dockerfile image lines in the stock Launch"
  rc_of box "$MOCK_BOX" "test ! -e ~/$marker && test ! -e /opt/$marker && cat /workspace/$marker && rm /workspace/$marker"
  same "$out" shared "only the workspace marker survives on the stock Box"
}

step 472-dockerfile "a Launch builds, verifies and caches the default branch's Dockerfile image, a second hits, a branch change stays out, no [image] is stock" di_run
