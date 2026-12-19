#!/usr/bin/env bash
# The Kitchen base release (issue 472): images/kitchen-base built once per version and platform, packed as a signed,
# content-addressed OCI image layout tarball, and a versioned, signed approval list of the base digests. It is
# released apart from the tool bundle (scripts/box-tools.sh): nothing outside images/kitchen-base is an input, so a
# tools-only or checkout-only commit builds nothing. It never pushes to a registry: `sc-adm image kitchen-base
# load` does, into an install's own registry, from the store this script writes.
#
#   scripts/kitchen-base.sh input-key [--platform P]
#   scripts/kitchen-base.sh upstream-check
#   scripts/kitchen-base.sh build --version V --out DIR [--platform P]
#   scripts/kitchen-base.sh sign DIR --key KEY
#   scripts/kitchen-base.sh verify DIR --allowed-signers FILE
#   scripts/kitchen-base.sh publish DIR --store STORE --allowed-signers FILE
#   scripts/kitchen-base.sh release --version V --store STORE --key KEY --allowed-signers FILE [--platform P]
#   scripts/kitchen-base.sh approve --version V --store STORE --key KEY --allowed-signers FILE
#
# input-key       sha256 over images/kitchen-base (but the upstream pins), the platform's pinned upstream and the
#                 packaging contract: what a release is built from
# upstream-check  the pins of images/kitchen-base/upstream are the platform entries of the index the Dockerfile's
#                 ARG UBUNTU names (reads the registry anonymously)
# build           docker build of images/kitchen-base for this machine's platform only, FROM the platform's pinned
#                 upstream, with an empty Docker config and no credential in the environment; then the content
#                 checks and DIR/<name>.oci.tar with DIR/<name>.json, the unsigned release
# sign, verify    ssh-keygen -Y over DIR/<name>.json, as scripts/box-tools.sh signs a tool bundle
# publish         stores a verified release once. The same bytes again change nothing; other bytes are refused
# release         build, sign and publish, unless STORE has the version for the platform: the same input key is
#                 reused without a build, another input key is refused. Prints the builds it ran
# approve         the next approval list: the one before it in STORE with the version's releases added, signed and
#                 stored as approvals/kitchen-base-approvals-<serial>.json. An approved entry never changes
#
# <name> is kitchen-base-<version>-linux-<arch>; a version is a positive integer. STORE is file:///<dir>, holding
# <version>/<name>.{oci.tar,json,json.sig} and approvals/kitchen-base-approvals-<serial>.json{,.sig}.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
base=$repo/images/kitchen-base
namespace=sandcastle-kitchen-base
identity=kitchen-base@sandcastle
die() { echo "kitchen-base: $*" >&2; exit 1; }

tmp=$(mktemp -d "${TMPDIR:-/tmp}/kitchen-base.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

tool() { # the Go half, built once per run
  [ -x "$tmp/releasetool" ] || go -C "$repo" build -o "$tmp/releasetool" ./internal/kitchenbase/releasetool
  "$tmp/releasetool" "$@"
}

# Docker with nothing to authenticate with: an empty config directory and an environment of PATH, HOME and
# DOCKER_HOST only. No registry credential can reach a build step, a pull or a save.
clean_docker() {
  mkdir -p "$tmp/docker-config" "$tmp/home"
  env -i PATH="$PATH" HOME="$tmp/home" DOCKER_CONFIG="$tmp/docker-config" ${DOCKER_HOST:+DOCKER_HOST="$DOCKER_HOST"} docker "$@"
}

native_platform() {
  case $(clean_docker info --format '{{.Architecture}}') in
    x86_64 | amd64) echo linux/amd64 ;;
    aarch64 | arm64) echo linux/arm64 ;;
    *) die "this Docker runs on $(clean_docker info --format '{{.Architecture}}'), not amd64 or arm64" ;;
  esac
}

valid_version() { [[ $1 =~ ^[1-9][0-9]{0,8}$ ]] || die "the version '$1' is not a positive integer"; }

name_of() { # name_of <version> <platform>
  case $2 in
    linux/amd64) echo "kitchen-base-$1-linux-amd64" ;;
    linux/arm64 | linux/arm64/v8) echo "kitchen-base-$1-linux-arm64" ;;
    *) die "unsupported platform $2: a Kitchen base is linux/amd64 or linux/arm64" ;;
  esac
}

only_release() { # the one release of DIR
  local f n=0 name=''
  for f in "$1"/kitchen-base-*.json; do
    [ -f "$f" ] || continue
    n=$((n + 1))
    name=$(basename "$f" .json)
  done
  [ "$n" = 1 ] || die "$1 holds $n releases, want one"
  echo "$name"
}

upstream_check() {
  local index want got p bad=0
  index=$(sed -n 's/^ARG UBUNTU=//p' "$base/Dockerfile")
  [ -n "$index" ] || die "images/kitchen-base/Dockerfile has no ARG UBUNTU"
  want=$(clean_docker manifest inspect "$index" |
    jq -r '.manifests[] | select(.platform.os == "linux" and (.platform.architecture == "amd64" or .platform.architecture == "arm64")) | "linux/\(.platform.architecture) \(.digest)"')
  for p in linux/amd64 linux/arm64; do
    got=$(tool upstream -dir "$base" -platform "$p")
    if grep -qxF -- "$p ${got##*@}" <<<"$want"; then
      echo "ok   $p $got"
    else
      echo "FAIL $p: $got is not the $p entry of $index" >&2
      bad=1
    fi
  done
  [ "$bad" = 0 ] || exit 1
}

build() { # build <version> <out> <platform>
  local version=$1 out=$2 platform=$3 upstream tag start=$SECONDS
  valid_version "$version"
  [ "$platform" = "$(native_platform)" ] || die "this machine builds $(native_platform) only, not $platform: a base is built natively, never emulated"
  upstream=$(tool upstream -dir "$base" -platform "$platform")
  tag="sandcastle-kitchen-base-build:$version-${platform//\//-}-$$"
  clean_docker pull -q --platform "$platform" "$upstream" >/dev/null
  clean_docker image inspect "$upstream" --format '{{json .RootFS.Layers}}' >"$tmp/upstream-diffids.json"
  echo "kitchen-base: docker build $platform FROM $upstream" >&2
  clean_docker build -q --platform "$platform" --build-arg "UBUNTU=$upstream" -t "$tag" "$base" >/dev/null
  mkdir -p "$out"
  set +e
  clean_docker save "$tag" | tool pack -version "$version" -platform "$platform" -dir "$base" -upstream-diffids "$tmp/upstream-diffids.json" -out "$out"
  local rc=$?
  set -e
  clean_docker image rm "$tag" >/dev/null 2>&1 || true
  [ "$rc" = 0 ] || die "the build of $(name_of "$version" "$platform") was refused"
  echo "build: $out/$(name_of "$version" "$platform"), $((SECONDS - start))s"
}

sign_file() { # sign_file <file> <key>
  [ -f "$2" ] || die "no signing key at $2"
  rm -f "$1.sig"
  ssh-keygen -q -Y sign -f "$2" -n "$namespace" "$1" >/dev/null 2>&1 || die "ssh-keygen could not sign with $2"
}

verify_file() { # verify_file <file> <allowed-signers>
  [ -f "$2" ] || die "no allowed signers at $2"
  [ -f "$1.sig" ] || die "$1 is not signed"
  ssh-keygen -Y verify -f "$2" -I "$identity" -n "$namespace" -s "$1.sig" <"$1" >/dev/null 2>&1 ||
    die "$1: the signature is not one of $2"
}

sign() {
  local name
  name=$(only_release "$1")
  tool check -release "$1/$name.json" >/dev/null
  sign_file "$1/$name.json" "$2"
  echo "sign: $1/$name.json.sig"
}

verify() {
  local name
  name=$(only_release "$1")
  verify_file "$1/$name.json" "$2"
  tool check -release "$1/$name.json" >/dev/null
  echo "verify: $name, signed, image $(jq -r .manifest_digest "$1/$name.json")"
}

store_root() {
  case $1 in
    file:///*) echo "${1#file://}" ;;
    *) die "the store '$1' is not file:///<dir>: a base release is stored as files, never pushed to a public registry" ;;
  esac
}

store_put() { # store_put <dir> <file>; never replaces
  local base
  base=$(basename "$2")
  mkdir -p "$1"
  cp "$2" "$1/.$base.part.$$"
  chmod 0444 "$1/.$base.part.$$"
  # A hard link is created whole or not at all, and never over a file that is there.
  ln "$1/.$base.part.$$" "$1/$base" 2>/dev/null || { rm -f "$1/.$base.part.$$"; die "$1/$base exists; a store file is never replaced"; }
  rm -f "$1/.$base.part.$$"
  echo "publish: stored $base"
}

publish() { # publish <dir> <store> <allowed-signers>
  local dir=$1 root name version d f uploads=0
  root=$(store_root "$2")
  name=$(only_release "$dir")
  verify "$dir" "$3" >/dev/null
  version=$(jq -r .version "$dir/$name.json")
  d=$root/$version
  # The JSON there already decides: the same release is a reuse, another is a collision.
  if [ -f "$d/$name.json" ]; then
    if cmp -s "$d/$name.json" "$dir/$name.json"; then
      echo "publish: $name is stored already, image $(jq -r .manifest_digest "$d/$name.json"); stored 0"
      return 0
    fi
    die "$name is stored already with image $(jq -r .manifest_digest "$d/$name.json"), not $(jq -r .manifest_digest "$dir/$name.json"): a version is never replaced"
  fi
  # The artifact and the signature first, the JSON last: a store with the JSON holds the whole release.
  for f in "$name.oci.tar" "$name.json.sig"; do
    if [ -f "$d/$f" ]; then
      cmp -s "$d/$f" "$dir/$f" || die "$d/$f is stored already with other bytes, from an earlier publish; it is never replaced"
    else
      store_put "$d" "$dir/$f"
      uploads=$((uploads + 1))
    fi
  done
  store_put "$d" "$dir/$name.json"
  echo "publish: $name stored, image $(jq -r .manifest_digest "$dir/$name.json"); stored $((uploads + 1))"
}

release() { # release <version> <store> <key> <signers> <platform>
  local version=$1 root name key stored
  valid_version "$version"
  root=$(store_root "$2")
  name=$(name_of "$version" "$5")
  key=$(tool input-key -dir "$base" -platform "$5")
  if [ -f "$root/$version/$name.json" ]; then
    verify_file "$root/$version/$name.json" "$4"
    stored=$(jq -r .input_key "$root/$version/$name.json")
    [ "$stored" = "$key" ] ||
      die "$name is released already from inputs $stored; images/kitchen-base now gives $key: release a new version"
    echo "release: $name is released already from these inputs, image $(jq -r .manifest_digest "$root/$version/$name.json"); builds 0"
    return 0
  fi
  build "$version" "$tmp/out" "$5"
  sign "$tmp/out" "$3" >/dev/null
  publish "$tmp/out" "$2" "$4"
  echo "release: $name built, image $(jq -r .manifest_digest "$tmp/out/$name.json"); builds 1"
}

approve() { # approve <version> <store> <key> <signers>
  local version=$1 root prev='' serial=0 s f n=0 next
  valid_version "$version"
  root=$(store_root "$2")
  for f in "$root"/approvals/kitchen-base-approvals-*.json; do
    [ -f "$f" ] || continue
    s=${f##*-}
    s=${s%.json}
    [ "$s" -gt "$serial" ] && { serial=$s; prev=$f; }
  done
  [ -z "$prev" ] || verify_file "$prev" "$4"
  local releases=()
  for f in "$root/$version"/kitchen-base-*.json; do
    [ -f "$f" ] || continue
    verify_file "$f" "$4"
    tool check -release "$f" >/dev/null
    releases+=("$f")
    n=$((n + 1))
  done
  [ "$n" -gt 0 ] || die "the store has no release of version $version"
  tool approve ${prev:+-prev "$prev"} -out "$tmp/next.json" "${releases[@]}" >/dev/null
  next=$(jq -r .serial "$tmp/next.json")
  if [ "$next" = "$serial" ]; then
    echo "approve: list $serial already approves version $version"
    return 0
  fi
  next=kitchen-base-approvals-$next.json
  mv "$tmp/next.json" "$tmp/$next"
  sign_file "$tmp/$next" "$3"
  # The signature first, the list last. A signature without its list is what an interrupted approve left: the
  # list was never stored, so nothing trusts it, and it gives way.
  [ -f "$root/approvals/$next" ] || rm -f "$root/approvals/$next.sig"
  store_put "$root/approvals" "$tmp/$next.sig"
  store_put "$root/approvals" "$tmp/$next"
  next=$root/approvals/$next
  echo "approve: $next, $(jq -r '[.releases[] | "\(.version) \(.platform.os)/\(.platform.architecture) \(.manifest_digest)"] | join("; ")' "$next")"
}

usage="usage: scripts/kitchen-base.sh input-key [--platform P]
       scripts/kitchen-base.sh upstream-check
       scripts/kitchen-base.sh build --version V --out DIR [--platform P]
       scripts/kitchen-base.sh sign DIR --key KEY
       scripts/kitchen-base.sh verify DIR --allowed-signers FILE
       scripts/kitchen-base.sh publish DIR --store STORE --allowed-signers FILE
       scripts/kitchen-base.sh release --version V --store STORE --key KEY --allowed-signers FILE [--platform P]
       scripts/kitchen-base.sh approve --version V --store STORE --key KEY --allowed-signers FILE"
command=${1:-}
[ $# -eq 0 ] || shift
dir='' version='' out='' key='' signers='' store='' platform=''
while [ $# -gt 0 ]; do
  case $1 in
    --version | --out | --key | --allowed-signers | --store | --platform)
      [ $# -ge 2 ] || die "$1 needs a value"
      case $1 in
        --version) version=$2 ;;
        --out) out=$2 ;;
        --key) key=$2 ;;
        --allowed-signers) signers=$2 ;;
        --store) store=$2 ;;
        --platform) platform=$2 ;;
      esac
      shift ;;
    -*) die "unknown argument '$1'" ;;
    *) [ -z "$dir" ] || die "$usage"; dir=$1 ;;
  esac
  shift
done
need() { local v; for v in "$@"; do [ -n "${!v}" ] || die "$usage"; done; }
platform_or_native() { if [ -n "$platform" ]; then name_of 1 "$platform" >/dev/null; echo "$platform"; else native_platform; fi; }
case $command in
  input-key) tool input-key -dir "$base" -platform "$(platform_or_native)" ;;
  upstream-check) upstream_check ;;
  build) need version out; build "$version" "$out" "$(platform_or_native)" ;;
  sign) need dir key; sign "$dir" "$key" ;;
  verify) need dir signers; verify "$dir" "$signers" ;;
  publish) need dir store signers; publish "$dir" "$store" "$signers" ;;
  release) need version store key signers; release "$version" "$store" "$key" "$signers" "$(platform_or_native)" ;;
  approve) need version store key signers; approve "$version" "$store" "$key" "$signers" ;;
  *) die "$usage" ;;
esac
