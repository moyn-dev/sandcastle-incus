# docs/e2e-sc2.md Phase 41: the git cache on the Launch Project's /workspace (#394, ADR-0040), against kitchen-mock.
# The Boxes of pull request 2 and of the repository stand in for the phase's issues 7 and 9; mock_target deletes and
# launches them again, as mock-pull and mock-repo do.
# shellcheck shell=bash

GC_URL="https://$MOCK_HOST/$MOCK_REPO.git"
GC_MIRROR="/workspace/.kitchen/git/$MOCK_HOST/$MOCK_REPO.git"
GC_PR=alice-widgets-pr2
GC_REPO=alice-widgets

gc_deploy() { # [extra flags…]: the mock deploy, then the wait for the Kitchen
  deploy_mock "$@"
  local n=0
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do
    n=$((n + 1))
    [ "$n" -lt 30 ] || fail "the Kitchen did not come back after the deploy"
    sleep 1
  done
}
gc_no_alternates() { # <machine>: the clone does not depend on the mirror
  rc_of box "$1" 'test -e ~/widgets/.git/objects/info/alternates && echo alternates || echo none'
  same "$out" none "objects/info/alternates in the clone on $1"
}

k41a() {
  kitchen_mode mock
  gc_deploy
  rc_of kitchen "grep '^KITCHEN_GIT_CACHE=' /etc/kitchen/env"
  same "$out" 'KITCHEN_GIT_CACHE="true"' "the setting a deploy without --git-cache writes"
}

k41b() {
  kitchen_mode mock
  # The Launches of the steps before made the mirror already: remove it, so this Launch makes it.
  has "$(boxes)" "$MOCK_BOX running" "Boxes"
  box "$MOCK_BOX" "rm -rf $GC_MIRROR" >/dev/null
  mock_target "/$MOCK_REPO/pull/2" "$GC_PR" feature/better
  rc_of box "$GC_PR" 'grep -x KITCHEN_GIT_CACHE=1 ~/.kitchen-setup/env'
  same "$rc" 0 "KITCHEN_GIT_CACHE=1 in the Box's env"
  rc_of box "$GC_PR" "git --git-dir=$GC_MIRROR rev-parse refs/heads/main; git -C ~/widgets rev-parse origin/main"
  same "$(sed -n 1p <<<"$out")" "$(sed -n 2p <<<"$out")" "the mirror's main and origin's"
  rc_of box "$GC_PR" "test -f $GC_MIRROR/kitchen-used && echo used"
  same "$out" used "the mirror's kitchen-used"
  gc_no_alternates "$GC_PR"
}

k41c() {
  # --local: the Box's global config has the credential helper for gh, which is the caller's, not the mirror's.
  rc_of box "$GC_PR" "git --git-dir=$GC_MIRROR config --local --list"
  has "$out" "remote.origin.url=$GC_URL" "the mirror's config"
  has "$out" "gc.auto=0" "the mirror's config"
  hasnt "$out" credential "the mirror's config"
  hasnt "$out" "@" "the mirror's config"
  rc_of box "$GC_PR" "grep -rlE 'ghs_|ghu_|x-access-token' $GC_MIRROR | wc -l; git --git-dir=$GC_MIRROR for-each-ref refs/pull | wc -l"
  same "$(tr -d ' ' <<<"$out" | tr '\n' ' ')" "0 0 " "files with a token, refs/pull/* in the mirror"
}

k41d() {
  kitchen_mode mock
  rc_of box "$GC_PR" 'cd ~/widgets && git fetch -q origin main && git switch -q -C e2e-cache origin/main && git commit -q --allow-empty -m "e2e: the git cache" && git push -q origin HEAD:main && git rev-parse HEAD; git switch -q feature/better'
  local pushed
  pushed="$(sed -n 1p <<<"$out")"
  matches "$pushed" '^[0-9a-f]{40}$' "the commit pushed to main"
  mock_target "/$MOCK_REPO" "$GC_REPO" main
  rc_of box "$GC_REPO" "git --git-dir=$GC_MIRROR rev-parse refs/heads/main; git -C ~/widgets rev-parse HEAD"
  same "$out" "$pushed"$'\n'"$pushed" "the mirror's main, updated first, and the new Box's clone"
  gc_no_alternates "$GC_REPO"
}

k41e() {
  kitchen_mode mock
  box "$GC_REPO" "echo x >$GC_MIRROR/HEAD" >/dev/null
  mock_target "/$MOCK_REPO/pull/2" "$GC_PR" feature/better
  rc_of box "$GC_PR" "git --git-dir=$GC_MIRROR rev-parse HEAD"
  same "$rc" 0 "the mirror, made again"
  gc_no_alternates "$GC_PR"
}

k41f() {
  rc_of box "$GC_PR" "set -a; . ~/.kitchen-setup/env; set +a; ~/.kitchen-setup/box/bin/kitchen-git-cache $GC_URL"
  same "$out" "$GC_MIRROR" "the helper in a shell on the Box"
  rc_of box "$GC_PR" "KITCHEN_GIT_CACHE=0 ~/.kitchen-setup/box/bin/kitchen-git-cache $GC_URL; echo rc=\$?"
  same "$out" "rc=0" "the helper with the cache off"
}

k41g() {
  kitchen_mode mock
  gc_deploy --git-cache=false
  rc_of kitchen "grep '^KITCHEN_GIT_CACHE=' /etc/kitchen/env"
  same "$out" 'KITCHEN_GIT_CACHE="false"' "the setting after --git-cache=false"
  local used
  used="$(box "$GC_PR" "stat -c %Y $GC_MIRROR/kitchen-used")"
  sleep 1
  mock_target "/$MOCK_REPO" "$GC_REPO" main
  rc_of box "$GC_REPO" 'grep -x KITCHEN_GIT_CACHE=0 ~/.kitchen-setup/env'
  same "$rc" 0 "KITCHEN_GIT_CACHE=0 in the new Box's env"
  rc_of box "$GC_REPO" "stat -c %Y $GC_MIRROR/kitchen-used"
  same "$out" "$used" "the mirror's kitchen-used, untouched by a Launch without the cache"
  gc_deploy
  rc_of kitchen "grep '^KITCHEN_GIT_CACHE=' /etc/kitchen/env"
  same "$out" 'KITCHEN_GIT_CACHE="true"' "the setting after a deploy without the flag"
}

step 41a "a deploy without --git-cache turns the git cache on" k41a
step 41b "the first Launch makes the mirror on /workspace, and the clone does not depend on it" k41b
step 41c "the mirror holds no credential, no user info and no refs/pull" k41c
step 41d "the next Launch updates the mirror first and clones from it" k41d
step 41e "a broken mirror is made again and the Launch ends done" k41e
step 41f "the repository's setup can call kitchen-git-cache; with the cache off it prints nothing" k41f
step 41g "--git-cache=false: a Launch leaves the mirror alone; a deploy without the flag turns it on again" k41g
