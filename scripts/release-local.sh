#!/usr/bin/env bash
# Runs the release build and the CI checks on this computer, in Docker, instead of on GitHub.
#
#   scripts/release-local.sh build [--ref REF] [--all-platforms] [--fresh]
#       Builds the release files and publishes nothing.
#   scripts/release-local.sh ci [--ref REF] [--fresh]
#       Runs the checks of ci.yml's safe-e2e and kitchen jobs.
#   scripts/release-local.sh publish --ref vX.Y.Z [--all-platforms] [--unsigned] [--fresh]
#       Builds, then releases to GitHub and the Homebrew tap.
#
# A build makes the CLI for macOS arm64 and Linux amd64, and the Kitchen for Linux amd64. --all-platforms
# makes everything release.yml ships: both for arm64 and amd64 alike, the arm64 Kitchen smoked under qemu.
#
# REF defaults to HEAD. Uncommitted changes are never part of a build. A REF that is the name of a v* tag
# is built as that release, anything else as a snapshot. Artifacts and logs land in tmp/release-local/.
#
# --fresh clears the output compiled by earlier runs: the cached layers of the Kitchen's build and smoke,
# its cargo build directories, and Go's build and test cache. Downloads (crates, npm packages, Go modules)
# and the toolchain image stay.
#
# RELEASE_LOCAL_CACHE_PREFIX (default release-local) names the caches and the image. Runs that share a
# prefix wait for each other.
#
# stdout has one line per phase: release-local phase=NAME seconds=N status=ok|cached|failed|canceled|skipped
# `cached` means that the phase did not run: BuildKit had its result for the same commit.
set -euo pipefail
umask 022

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
here="$root/scripts/release-local"
repo=moyn-dev/sandcastle-incus
origin="https://github.com/$repo.git"
prefix="${RELEASE_LOCAL_CACHE_PREFIX:-release-local}"
# Every file release.yml ships beside checksums.txt, and those a build makes without --all-platforms.
all_assets=(kitchen-linux-{amd64,arm64}.tar.gz sandcastle-{darwin,linux}-{amd64,arm64}.tar.gz)
default_assets=(kitchen-linux-amd64.tar.gz sandcastle-darwin-arm64.tar.gz sandcastle-linux-amd64.tar.gz)
all_targets=({darwin,linux}_{amd64,arm64})
default_targets=(darwin_arm64 linux_amd64)
macos_vars=(MACOS_SIGN_P12 MACOS_SIGN_PASSWORD MACOS_NOTARY_ISSUER_ID MACOS_NOTARY_KEY_ID MACOS_NOTARY_KEY)
run_id="$prefix-$$"

note() { echo "release-local: $*" >&2; }
die() { note "$*"; exit 1; }
usage() { sed -n '2,/^set -/{/^#/s/^# \{0,1\}//p}' "${BASH_SOURCE[0]}" >&2; exit 2; }

# --- Phases -----------------------------------------------------------------------------------------

now() { echo "${EPOCHREALTIME/[.,]/}"; }
since() { local us=$(($(now) - $1)); printf '%d.%d' $((us / 1000000)) $((us / 100000 % 10)); }
report() { echo "release-local phase=$1 seconds=$2 status=$3${4:+ $4}"; }

# phase NAME COMMAND...: runs it with its output in logs/NAME.log.
phase() {
  local name="$1" started status=ok
  shift
  started="$(now)"
  "$@" >"$logs/$name.log" 2>&1 || status=failed
  report "$name" "$(since "$started")" "$status"
  [ "$status" = ok ] || show_failure "$name"
}
show_failure() {
  tail -n 40 "$logs/$1.log" >&2
  note "$1 failed, the whole log is $logs/$1.log"
  return 1
}

# stage_result LOG STAGE EXIT_CODE: "<status> <seconds>" of the RUN steps of a stage, from the plain progress
# of a build that ended with EXIT_CODE. BuildKit may leave cached steps out, but never one that ran.
# A step that failed or was canceled has no duration there, so its last output line gives it.
stage_result() {
  awk -v stage="[$2 " -v unseen="$([ "$3" = 0 ] && echo cached || echo skipped)" '
    index($0, $1 " " stage) == 1 && / RUN / { step[$1] = "canceled" }
    !($1 in step) { next }
    $2 == "CACHED" { step[$1] = "cached" }
    $2 == "DONE" { step[$1] = "ok"; seconds[$1] = $3 + 0 }
    $2 == "ERROR:" { step[$1] = "failed" }
    $2 == "CANCELED" { step[$1] = "canceled" }
    $2 ~ /^[0-9]+\.[0-9]+$/ && step[$1] != "ok" { seconds[$1] = $2 }
    END {
      status = unseen
      split("cached ok canceled failed", order, " ")
      for (i = 1; i <= 4; i++) for (id in step) if (step[id] == order[i]) status = order[i]
      for (id in step) total += seconds[id]
      printf "%s %.1f\n", status, total
    }' "$1"
}

# --- Docker -----------------------------------------------------------------------------------------

buildx() {
  docker buildx build --progress=plain --build-context "ref=$tree" \
    --build-arg "BUILD_UID=$(id -u)" --build-arg "BUILD_GID=$(id -g)" --build-arg "CACHE_PREFIX=$prefix" \
    --build-arg "KITCHEN_VERSION=$version" --build-arg "KITCHEN_COMMIT=$commit" "$@" "$here"
}

# toolchain CHECKOUT [docker run option...] -- COMMAND...
toolchain() {
  local checkout="$1" options=()
  shift
  while [ "$1" != -- ]; do options+=("$1"); shift; done
  shift
  docker run --rm --init --label "release-local.run=$run_id" -v "$checkout:/src" \
    -v "$prefix-go:/home/build/go" -v "$prefix-go-build:/home/build/.cache/go-build" \
    "${options[@]}" "$image" "$@"
}

# --- Steps -----------------------------------------------------------------------------------------

resolve_ref() {
  tag=""
  if [[ "$ref" == v* ]] && git -C "$root" show-ref --verify --quiet "refs/tags/$ref"; then
    tag="$ref"
    commit="$(git -C "$root" rev-parse --verify "refs/tags/$ref^{commit}")"
  else
    commit="$(git -C "$root" rev-parse --verify --quiet --end-of-options "$ref^{commit}")" || die "no commit '$ref' in $root"
  fi
}

start() {
  [ "$(uname -sm)" = "Linux x86_64" ] || die "the toolchain image is for Linux on amd64, this is $(uname -sm)"
  docker buildx version >/dev/null 2>&1 ||
    die "docker buildx is missing: install docker-buildx (Ubuntu) or docker-buildx-plugin (Docker's repository)"
  [ -z "$(git -C "$root" status --porcelain)" ] || note "uncommitted changes are not part of this run"

  # Runs share cargo's build directories, and cargo compares source times with its last build there. A run
  # that checked out before another one compiled would get the other commit's binary, so the lock comes first.
  mkdir -p "$HOME/.cache/release-local"
  exec {lock}>"$HOME/.cache/release-local/$prefix.lock"
  flock --nonblock "$lock" || { note "waiting for another run with the caches of $prefix"; flock "$lock"; }

  work="$(mktemp -d "${TMPDIR:-/tmp}/release-local.XXXXXX")"
  tree="$work/tree"
  out="$root/tmp/release-local/$(git -C "$root" describe --tags --always "$commit")-$1"
  logs="$out/logs"
  rm -rf "$out"
  mkdir -p "$logs"
  note "$ref is $commit, output in $out"
  started_at="$(now)"
  # A signal can end the run inside a phase, whose output goes to its log.
  exec {stdout}>&1
  trap finish EXIT
  trap 'exit 130' INT TERM
}

finish() {
  local code=$? status=ok
  trap - EXIT
  [ "$code" = 0 ] || status=failed
  report total "$(since "$started_at")" "$status" >&"$stdout"
  jobs -p | xargs -r kill 2>/dev/null || true
  docker ps -aq --filter "label=release-local.run=$run_id" | xargs -r docker rm -f >/dev/null 2>&1 || true
  rm -rf "$work"
  exit "$code"
}

# `phase` turns `set -e` off in what it runs, so each command here says that its failure ends it.
# A clone of its own: this checkout may be a git worktree, whose .git only points elsewhere.
checkout() {
  local dir
  for dir in "$@"; do
    git clone -q --no-checkout "$root" "$work/$dir" &&
      git -C "$work/$dir" remote set-url origin "$origin" &&
      git -C "$work/$dir" checkout -q --detach "$commit" || return
  done
  git -C "$work/$1" checkout-index --all --prefix="$tree/"
}

prepare() {
  phase checkout checkout "$@"
  # What scripts/kitchen-build.sh derives in a full checkout.
  version="$(git -C "$work/$1" describe --tags --always --dirty)"
  version="${version#v}"

  local started status=ok
  started="$(now)"
  # Tagged by what it is made from, so that each ref finds its own toolchain.
  image="$prefix-toolchain:$(id -u | cat - "$here/Dockerfile" "$tree"/{go.mod,kitchen/rust-toolchain.toml,scripts/kitchen-toolchain.sh} | sha256sum | cut -c 1-12)"
  buildx --target toolchain --load --tag "$image" >"$logs/image.log" 2>&1 || status=failed
  [ "$status" = failed ] || read -r status _ < <(stage_result "$logs/image.log" toolchain 0)
  report image "$(since "$started")" "$status"
  [ "$status" != failed ] || show_failure image
}

drop_kitchen_output() { buildx --target drop-compiled --no-cache-filter drop-compiled; }

kitchen() {
  local started code=0 overall=cached name status seconds detail uncached=() target=kitchen stages=(kitchen-amd64 smoke-amd64)
  [ -z "$all_platforms" ] || { target=kitchen-all; stages+=(kitchen-arm64 smoke-arm64); }
  [ -z "$fresh" ] || uncached=(--no-cache-filter "$(IFS=,; echo "${stages[*]}")")
  started="$(now)"
  buildx --target "$target" "${uncached[@]}" --output "type=local,dest=$work/kitchen" >"$logs/kitchen.log" 2>&1 || code=$?
  for name in "${stages[@]}"; do
    read -r status seconds < <(stage_result "$logs/kitchen.log" "$name" "$code")
    detail=""
    # How many crates cargo compiled tells a cold build from a warm one.
    [[ "$name" != kitchen-* ]] || detail="crates=$(crates_compiled "$name")"
    report "$name" "$seconds" "$status" "$detail"
    [ "$status" != cached ] || note "$name did not run: BuildKit had its result for this commit (--fresh runs it)"
    [ "$status" = cached ] || overall=ok
    case "$code $status" in "0 ok" | "0 cached") ;; 0*) code=1; note "$name did not finish" ;; esac
  done
  [ "$code" = 0 ] || overall=failed
  report kitchen "$(since "$started")" "$overall"
  [ "$code" = 0 ] || show_failure kitchen
}
crates_compiled() {
  awk -v stage="[$1 " 'index($0, $1 " " stage) == 1 && / RUN / { id = $1 }
    $1 == id && $3 == "Compiling" { n++ } END { print n + 0 }' "$logs/kitchen.log"
}

# release_build GORELEASER_ARGS -- [docker run option...]
release_build() {
  local args=() assets=("${all_assets[@]}") targets=("${all_targets[@]}") compiling
  [ -n "$all_platforms" ] || { assets=("${default_assets[@]}"); targets=("${default_targets[@]}"); }
  while [ "$1" != -- ]; do args+=("$1"); shift; done
  shift
  prepare src
  if [ -n "$fresh" ]; then
    phase clean-kitchen drop_kitchen_output
    phase clean-go docker volume rm -f "$prefix-go-build"
  fi
  # Go compiles beside the Kitchen, so that GoReleaser finds the packages in Go's cache and mostly links.
  # shellcheck disable=SC2016 # the container's bash expands it
  phase go-compile toolchain "$work/src" -e CGO_ENABLED=0 -- bash -euc \
    'for target; do GOOS="${target%_*}" GOARCH="${target#*_}" go build -o /dev/null ./cmd/sandcastle; done' _ "${targets[@]}" &
  compiling=$!
  kitchen
  wait "$compiling"
  mkdir -p "$work/src/kitchen/dist"
  cp "$work"/kitchen/*.tar.gz "$work/src/kitchen/dist/"
  if [ -z "$all_platforms" ]; then
    # Outside the checkout: GoReleaser refuses to release from a changed tree.
    toolchain "$work/src" -v "$here/goreleaser-config.py:/opt/goreleaser-config.py:ro" -- \
      python3 /opt/goreleaser-config.py "${targets[@]}" >"$work/goreleaser.yaml"
    args+=(--config /opt/goreleaser.yaml)
    set -- "$@" -v "$work/goreleaser.yaml:/opt/goreleaser.yaml:ro"
  fi
  phase goreleaser toolchain "$work/src" "$@" -- goreleaser "${args[@]}"
  cp "$work"/kitchen/*.tar.gz "$work"/src/dist/sandcastle-*.tar.gz "$work/src/dist/checksums.txt" "$out/"
  cp "$work/src/dist/homebrew/Casks/sandcastle.rb" "$logs/"
  (cd "$out" && sha256sum --check --strict --quiet checksums.txt) || die "checksums.txt does not match the artifacts"
  diff <(printf '%s\n' "${assets[@]}" | sort) <(awk '{ print $2 }' "$out/checksums.txt" | sort) >&2 ||
    die "checksums.txt does not list exactly the expected files"
  note "artifacts in $out"
}

# --- Commands -------------------------------------------------------------------------------------

build() {
  resolve_ref
  if [ -n "$tag" ]; then
    start release
    release_build release --clean --skip=publish -- -e "GORELEASER_CURRENT_TAG=$tag"
  else
    start snapshot
    release_build release --snapshot --clean --
  fi
}

ci() {
  resolve_ref
  start ci
  prepare safe-e2e kitchen
  [ -z "$fresh" ] || phase clean docker volume rm -f "$prefix-go-build" "$prefix-ci-target"

  local failed=0 job pids=()
  ci_job safe-e2e & pids+=($!)
  # ci.yml keeps cargo's build directory in kitchen/target, where rust-cache saves it.
  ci_job kitchen -v "$prefix-cargo:/home/build/.cargo" -v "$prefix-npm:/home/build/.npm" \
    -v "$prefix-ci-target:/src/kitchen/target" & pids+=($!)
  for job in "${pids[@]}"; do wait "$job" || failed=1; done
  return "$failed"
}
ci_job() {
  local job="$1" code=0 cached
  shift
  phase "ci-$job" toolchain "$work/$job" -v "$here/ci-job.py:/opt/ci-job.py:ro" "$@" -- python3 /opt/ci-job.py "$job" || code=1
  grep '^release-local step=' "$logs/ci-$job.log" || true
  cached="$(grep -c '^ok .*(cached)$' "$logs/ci-$job.log")" ||
    return "$code"
  note "ci-$job: $cached Go test packages did not run, Go had their results (--fresh runs them)"
  return "$code"
}

publish() {
  local refusals=() name missing=() remote state released options=()
  resolve_ref
  if [ -z "$all_platforms" ]; then
    note "the release will lack these files, which --all-platforms adds:"
    printf '%s\n' "${all_assets[@]}" "${default_assets[@]}" | sort | uniq -u | sed 's/^/  - /' >&2
  fi
  if [ -z "$tag" ]; then
    refusals+=("--ref must name a v* tag, '$ref' does not")
  else
    # An annotated tag has a second line, ^{}, with the commit it points to. It comes last.
    remote="$(git ls-remote "$origin" "refs/tags/$tag" "refs/tags/$tag^{}" | tail -n 1 | cut -f 1)" || remote=""
    [ "$remote" = "$commit" ] || refusals+=("$tag is ${remote:-not there} on $origin, and $commit here")
    # GoReleaser would replace its files and checksums.txt, and leave files the new checksums do not list.
    released="$(curl -sS -o /dev/null -w '%{http_code}' "https://api.github.com/repos/$repo/releases/tags/$tag")" || released=unknown
    case "$released" in
      404) ;;
      200) refusals+=("$tag already has a release on GitHub") ;;
      *) refusals+=("GitHub did not say whether $tag has a release (HTTP $released)") ;;
    esac
  fi
  for name in GITHUB_TOKEN HOMEBREW_TAP_GITHUB_TOKEN; do
    [ -n "${!name:-}" ] || refusals+=("$name is not set")
  done
  if [ -z "$unsigned" ]; then
    for name in "${macos_vars[@]}"; do
      if [ -n "${!name:-}" ]; then options+=(-e "$name"); else missing+=("$name"); fi
    done
    [ "${#missing[@]}" = 0 ] || refusals+=("the macOS binaries would be unsigned, ${missing[*]} not set (--unsigned accepts that)")
  fi
  state="$(curl -fsS "https://api.github.com/repos/$repo/actions/workflows/release.yml" | jq -r .state)" || state=unknown
  [[ "$state" == disabled_* ]] || refusals+=("the GitHub workflow Release is $state and would publish the same tag (gh workflow disable release.yml)")
  if [ "${#refusals[@]}" != 0 ]; then
    note "refusing to publish:"
    printf '  - %s\n' "${refusals[@]}" >&2
    exit 1
  fi

  start publish
  # Names without values: docker takes the secrets from the environment, only for this container.
  release_build release --clean -- -e "GORELEASER_CURRENT_TAG=$tag" -e GITHUB_TOKEN -e HOMEBREW_TAP_GITHUB_TOKEN "${options[@]}"
}

command="${1:-}"
[ $# = 0 ] || shift
ref="" fresh="" unsigned="" all_platforms=""
while [ $# != 0 ]; do
  case "$1" in
    --ref) ref="${2:-}"; [ -n "$ref" ] || usage; shift 2 ;;
    --fresh) fresh=1; shift ;;
    --all-platforms) [ "$command" != ci ] || usage; all_platforms=1; shift ;;
    --unsigned) [ "$command" = publish ] || usage; unsigned=1; shift ;;
    *) usage ;;
  esac
done
case "$command" in
  build | ci) ref="${ref:-HEAD}"; "$command" ;;
  publish) [ -n "$ref" ] || usage; publish ;;
  *) usage ;;
esac
