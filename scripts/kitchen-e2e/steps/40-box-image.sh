# docs/e2e-sc2.md Phase 8f: the Kitchen's Box image (#255), built in the Launch Project by the operator on the
# client, with the mise tasks. The build downloads the real pinned tools.
# shellcheck shell=bash

# The mise tasks run `make build` first, so the client needs Go from the repository's mise.toml and nothing else
# of it.
box_task() { # <task> [arguments…]
  local task="$1"
  shift
  client "cd $CLIENT_SRC && export MISE_DISABLE_TOOLS=node,npm,starship MISE_YES=1 SANDCASTLE_PROJECT=boxes && mise trust -q && mise run $task -- $*"
}
box_builds() { client "SANDCASTLE_PROJECT=boxes sc incus image alias list --format csv --columns a | { grep -E '^kitchen-box-[0-9]{8}-[0-9]{6}\$' || true; } | sort"; }

box_build() {
  vmsh "incus project show $KT_BOXES >/dev/null 2>&1" || fail "the Launch Project $KT_BOXES does not exist; run the step 18a first"
  # An image an earlier run built from the same images/box is kept: the build downloads every pinned tool.
  local newest tree
  newest="$(box_builds | tail -1)"
  tree="$(git -C "$checkout" rev-parse HEAD:images/box)"
  if [ -n "$newest" ] && [ "$(cat "$E2E_STATE/box-image-tree" 2>/dev/null)" = "$tree" ] && [ "${KITCHEN_E2E_BOX_REBUILD:-}" != 1 ]; then
    echo "The Launch Project holds $newest, built from this images/box ($tree). KITCHEN_E2E_BOX_REBUILD=1 builds again."
    return 0
  fi
  warm_image "$KT_BOXES" ubuntu/26.04/cloud
  rc_of box_task image:box:build-in-project --project boxes
  same "$rc" 0 "mise run image:box:build-in-project"
  local phase
  for phase in "== 1. machine" "== 2. files" "== 3. tools" "== 4. image" "== 5. remove: done"; do has "$out" "$phase" "build output"; done
  matches "$out" "-- check: git curl .* msb" "build output"
  local image
  image="$(sed -n 's/^The Box image \(kitchen-box-[0-9-]*\) is saved.*/\1/p' <<<"$out")"
  [ -n "$image" ] || fail "the build did not name its image"
  has "$(box_builds)" "$image" "images of the Launch Project"
  rc_of client "SANDCASTLE_PROJECT=boxes sc ls --json | jq -r '.machines[]?.name'"
  hasnt "$out" "$image-build" "machines of the Launch Project after the build"
  echo "$tree" >"$E2E_STATE/box-image-tree"
}

box_try() {
  local image
  image="$(box_builds | tail -1)"
  [ -n "$image" ] || fail "the Launch Project holds no Box image"
  client "SANDCASTLE_PROJECT=boxes sc delete box-try --yes >/dev/null 2>&1 || true"
  rc_of client "SANDCASTLE_PROJECT=boxes sc create box-try --image $image"
  same "$rc" 0 "sc create box-try --image $image"
  rc_of client "SANDCASTLE_PROJECT=boxes sc connect box-try -- 'bash ~/.kitchen-setup/box/box.sh tools'"
  same "$rc" 0 "box.sh tools on a Machine from the image"
  local step_name
  for step_name in packages dhcp tools; do
    matches "$(grep -A1 -- "^-- $step_name:" <<<"$out")" "^   already [0-9]+s" "the step $step_name"
  done
  matches "$out" "-- check: git curl .* msb" "the check"
  local tool
  for tool in claude codex gh node; do matches "$out" "(^|[^a-z])$tool +[0-9]" "the tools the check lists"; done
  rc_of client "SANDCASTLE_PROJECT=boxes sc delete box-try --yes"
  same "$rc" 0 "sc delete box-try"
}

box_promote() {
  local image
  image="$(box_builds | tail -1)"
  rc_of box_task image:box:promote --project boxes
  same "$rc" 0 "mise run image:box:promote"
  matches "$out" "kitchen-box-latest names $image" "promote output"
  rc_of box_task image:box:promote --project boxes
  same "$rc" 0 "the second promote"
  has "$out" "kitchen-box-latest names $image already" "the second promote"
  rc_of client "SANDCASTLE_PROJECT=boxes sc incus image alias list --format csv --columns a"
  has "$out" "kitchen-box-latest" "aliases of the Launch Project"
}

step 8f-build "mise run image:box:build-in-project saves a Box image in the Launch Project" box_build
step 8f-try "a Machine from the Box image has every pinned tool and installs nothing" box_try
step 8f-promote "mise run image:box:promote names it kitchen-box-latest; a second promote changes nothing" box_promote
