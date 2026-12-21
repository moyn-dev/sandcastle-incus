# docs/e2e-sc2.md Phase 8k, "H1" (#472): a Launch that misses its Dockerfile image waits for one build job on the
# queue `bakes` and holds no Launch worker; two Launches of one key join one build; a Kitchen restart in the middle
# of the build reruns it and both Launches end `done`; the job page shows the image, its commit and its drift, and
# a Kitchen admin's Rebuild button starts a rebuild; `kitchen images:collect` reports, then deletes, only the
# Kitchen's own Dockerfile images that nothing needs.
#
# It stands on 472-dockerfile: the images of its first key are in the Launch Project. The Box alice-widgets-1 is
# made from the stock image when it is missing. Its Dockerfile on main is new on every run, so the build is cold.
# shellcheck shell=bash
# shellcheck disable=SC2154 # out comes from rc_of in lib.sh, DI_LOG and di_commit from 74-dockerfile-image.sh

# dw_wait_for <job path>: the build job the Launch waits for, once its page names one.
dw_wait_for() {
  browser "for i in \$(seq 1 90); do w=\$(page alice $1 | jq -r '.props.job.waits_for // empty'); [ -n \"\$w\" ] && { echo \$w; exit 0; }; sleep 2; done; exit 1"
}

# dw_image <job path>: the page's deferred prop image, as the page's own partial reload asks for it.
dw_image() {
  browser "v=\$(page alice $1 | jq -r .version); curl -sS -b alice -H 'X-Inertia: true' -H \"X-Inertia-Version: \$v\" -H 'X-Inertia-Partial-Component: Jobs/Show' -H 'X-Inertia-Partial-Data: image' \$K$1 | jq -c .props.image"
}

dw_state() { kitchen_db "select state from box_jobs where id = $1"; }

dw_run() {
  kitchen_edge >/dev/null
  mock_up >/dev/null
  kitchen_mode mock
  deploy_mock
  (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"
  # The unrelated Launch below relaunches $MOCK_BOX as it is. Without it, a stock Launch from the seed makes it.
  if ! boxes | grep -c "^$MOCK_BOX " >/dev/null; then
    rc_of browser "mockctl reset -X POST -o /dev/null -w '%{http_code}'"
    same "$out" 200 "the mock's reset"
    (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"
    mock_launch
  fi

  local stamp before
  stamp=$(date +%s)
  before="$(kitchen_db "select coalesce(max(id), 0) from box_jobs")"
  di_commit main main \
    $'kitchen-setup.toml=[features]\n\n[image]\ndockerfile = ".kitchen/Dockerfile"\nfiles = ["packages.txt"]\n' \
    ".kitchen/Dockerfile=FROM sandcastle/kitchen-base:1
COPY packages.txt /tmp/packages.txt
RUN apt-get update && xargs -a /tmp/packages.txt apt-get install -y && rm /tmp/packages.txt
RUN echo $stamp >/etc/kitchen-h1
" \
    $'.kitchen/packages.txt=hello\n'
  client "sc delete boxes:alice-widgets-3 --yes >/dev/null 2>&1 || true; sc delete boxes:alice-widgets-4 --yes >/dev/null 2>&1 || true"

  # Two Launches of the new key, one after the other: both wait for one build job.
  github_signin alice alice >/dev/null
  local three four build build_four
  rc_of browser "post alice /$MOCK_REPO/issues/3"
  three="$(job_path "$out")"
  # A Launch's POST leaves the session at sign-in for the next one, as di_launch knows: sign in again.
  github_signin alice alice >/dev/null
  rc_of browser "post alice /$MOCK_REPO/issues/4"
  four="$(job_path "$out")"
  [ -n "$three" ] && [ -n "$four" ] || fail "a launch did not redirect to a job page"
  build="$(dw_wait_for "$three")" || fail "the Launch of issue 3 waits for no build"
  build_four="$(dw_wait_for "$four")" || fail "the Launch of issue 4 waits for no build"
  same "$build_four" "$build" "the build both Launches wait for"
  rc_of kitchen_db "select kind from box_jobs where id = $build"
  same "$out" "build" "the build job's kind"
  rc_of kitchen_db "select count(*) from box_jobs where kind = 'build' and id > $before"
  same "$out" 1 "build jobs of this run"
  # The polls carry the launcher's token encrypted, never as JSON.
  rc_of kitchen_db "select count(*) from jobs where payload like '%AwaitDockerfileImage%'"
  [ "$out" -ge 1 ] || fail "no poll in the queue"
  rc_of kitchen_db "select count(*) from jobs where payload like '%\"access\"%' or payload like '%gho_%' or payload like '%ghu_%'"
  same "$out" 0 "plaintext tokens in the queue"

  # A Launch that needs no build ends while the build runs: the waiting Launches hold no worker.
  di_launch job-h1-existing keep
  has "$DI_LOG" "the Box exists" "the relaunch of the existing Box"
  rc_of dw_state "$build"
  same "$out" "running" "the build when the unrelated Launch ended"

  # The Kitchen restarts during the build's docker build.
  browser "for i in \$(seq 1 120); do page alice /jobs/$build | jq -r '.props.phases[].lines[]' | grep -c 'Dockerfile image: context done' >/dev/null && exit 0; sleep 5; done; exit 1" ||
    fail "the build never reached docker build"
  kitchen "systemctl restart kitchen-web kitchen-queue kitchen-bake"
  echo "   restarted kitchen-web, kitchen-queue and kitchen-bake during the build"

  local end_three end_four fp
  rc_of browser "job_end alice $three 600 >job-h1-3.json; jq -c '{state: .props.job.state, failure: .props.job.failure}' job-h1-3.json"
  has "$out" '"state":"done"' "the Launch of issue 3"
  rc_of browser "job_end alice $four 600 >job-h1-4.json; jq -c '{state: .props.job.state, failure: .props.job.failure}' job-h1-4.json"
  has "$out" '"state":"done"' "the Launch of issue 4"
  end_three="$(browser "jq -r '.props.phases[].lines[]' job-h1-3.json")"
  end_four="$(browser "jq -r '.props.phases[].lines[]' job-h1-4.json")"
  has "$end_three" "Dockerfile image: waiting for build job $build" "the wait"
  has "$end_four" "builds this repository's image already; this Launch waits for it" "the join"
  for log in "$end_three" "$end_four"; do
    has "$log" "verified: systemd, cloud-init done" "the build's phases in the Launch's log"
    has "$log" "is done; the Launch goes on" "the resume"
    has "$log" "Dockerfile image: hit, " "the hit after the build"
  done
  rc_of browser "page alice /jobs/$build | jq -r '.props.phases[].lines[]'"
  has "$out" "interrupted during this build" "the build's second attempt"
  same "$(dw_state "$build")" "done" "the build job"
  rc_of vmsh "incus config get alice-widgets-3 volatile.base_image --project $KT_BOXES"
  fp="$out"
  rc_of vmsh "incus config get alice-widgets-4 volatile.base_image --project $KT_BOXES"
  same "$out" "$fp" "both Boxes boot one image"
  rc_of vmsh "incus list --project $KT_BOXES -f csv -c n | grep -E '^k[bv]-' || true"
  same "$out" "" "builder and verifier Boxes left"
  rc_of box alice-widgets-3 "cat /etc/kitchen-h1"
  same "$out" "$stamp" "the image's own file"

  # The job page: the image, its commit and how it stands; alice, a Kitchen admin, has the Rebuild button.
  local commit image alias
  commit="$(sed -n 's/.*Dockerfile image: .kitchen\/Dockerfile from refs\/heads\/main at \([0-9a-f]*\).*/\1/p' <<<"$end_three" | sed -n 1p)"
  image="$(dw_image "$three")"
  echo "   image: $image"
  same "$(jq -r .fingerprint <<<"$image")" "$fp" "the page's fingerprint"
  same "$(jq -r .commit <<<"$image")" "$commit" "the page's built-from commit"
  same "$(jq -r .drift <<<"$image")" "none" "the page's drift"
  same "$(jq -r .rebuild_path <<<"$image")" "/$MOCK_REPO/image/rebuilds" "alice's Rebuild button"
  alias="$(jq -r .alias <<<"$image")"
  github_signin alice alice >/dev/null
  rc_of browser "post alice /$MOCK_REPO/image/rebuilds"
  local rebuild
  rebuild="$(job_path "$out")"
  [ -n "$rebuild" ] || fail "the Rebuild button did not redirect to a job page: $out"
  rc_of browser "job_end alice $rebuild 600 | jq -r .props.job.state"
  same "$out" "done" "the rebuild from the page"
  image="$(dw_image "$three")"
  echo "   image after the rebuild: $image"
  same "$(jq -r .drift <<<"$image")" "rebuilt" "the drift after the rebuild"
  differs "$(jq -r .current.fingerprint <<<"$image")" "$fp" "the newest build's image"
  rc_of vmsh "incus config get alice-widgets-3 volatile.base_image --project $KT_BOXES"
  same "$out" "$fp" "the running Box's image after the rebuild"

  # Collection: a report first, then the act. Only the Kitchen's own images that nothing needs go.
  local protected listed gone current previous
  current="$(jq -r .current.fingerprint <<<"$image")"
  previous="$(vmsh "incus image alias list --project $KT_BOXES -f csv -c af | sed -n 's/^${alias/kitchen-dockerfile-/kitchen-dockerfile-previous-},\([0-9a-f]*\).*/\1/p'")"
  protected="$current ${previous:-} $(kitchen_db "select dockerfile_fingerprint from boxes where dockerfile_fingerprint is not null" | tr '\n' ' ')"
  protected+=" $(vmsh "incus image alias list --project $KT_BOXES -f csv -c af | grep -v '^kitchen-dockerfile-' | cut -d, -f2" | tr '\n' ' ')"
  rc_of kitchen_command "images:collect --dry-run --grace-hours 0"
  echo "$out"
  listed="$(sed -n 's/^would delete \([0-9a-f]*\)$/\1/p' <<<"$out")"
  [ -n "$listed" ] || fail "the report lists nothing; 472-dockerfile's first key should be unused"
  for f in $listed; do
    case " $protected " in *"${f:0:12}"*) fail "the report would delete a protected image $f" ;; esac
    rc_of vmsh "incus image show $f --project $KT_BOXES | grep -c 'description: kitchen-dockerfile key=' || true"
    same "$out" 1 "the description of $f"
  done
  rc_of vmsh "incus image list --project $KT_BOXES -f csv -c f | sort"
  local images_before="$out"
  rc_of kitchen_command "images:collect --grace-hours 0"
  echo "$out"
  rc_of vmsh "incus image list --project $KT_BOXES -f csv -c f | sort"
  gone="$(comm -23 <(echo "$images_before") <(echo "$out"))"
  for f in $listed; do has "$gone" "${f:0:12}" "the deleted image $f"; done
  same "$(echo "$gone" | grep -c . || true)" "$(echo "$listed" | grep -c .)" "the number of images deleted"
  for f in $protected; do has "$out" "${f:0:12}" "the protected image $f"; done
}

step 472-wait "a Launch that misses waits for one build without a worker, survives a Kitchen restart, the page shows the image and rebuilds, the collection deletes only what nothing needs" dw_run
