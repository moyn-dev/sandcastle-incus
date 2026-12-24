#!/usr/bin/env bash
# The Box's tool bundle: the latest release of every tool images/box/mise.toml names, resolved at build time, installed
# once per Kitchen release and Linux architecture into a clean home, packed as one relocatable payload and described by
# a signed manifest. A Box without a bundle installs it after boot as its starting tools (issues 472 and 574); after
# that mise moves each tool at every Launch. This script builds, signs, checks, stores and smoke-tests it; it never
# installs on a Box.
#
#   scripts/box-tools.sh lock-check [--box DIR]
#   scripts/box-tools.sh pins-digest [--box DIR]
#   scripts/box-tools.sh build --release R --out DIR [--box DIR]
#   scripts/box-tools.sh sign DIR --key KEY
#   scripts/box-tools.sh verify DIR --allowed-signers FILE [--release R] [--arch A] [--pins-digest D]
#   scripts/box-tools.sh publish DIR --store STORE --allowed-signers FILE
#   scripts/box-tools.sh fetch --store STORE --release R --arch A --out DIR
#   scripts/box-tools.sh smoke DIR [--box DIR]
#
# lock-check   DIR is a directory with config.toml (else mise.toml) and mise.lock, such as the build's own config: every
#              tool is locked at its version for linux-x64, linux-arm64 and macos-arm64, an npm tool has its
#              dependency lock where mise.lock names it, and every tool has a smoke command in tool-commands.tsv.
#              Without a mise.lock in DIR, which images/box (the default) no longer has, it checks only the smoke
#              commands and says so: build locks the releases it resolved and checks that lock
# pins-digest  sha256:<hex> over those of mise.toml, mise.lock and the files under .mise/ that exist (now mise.toml
#              alone): the tool specs a bundle was built from. kitchen/build.rs computes the same
# build        resolves each tool of mise.toml to its newest release inside its spec (mise latest, with mise's
#              minimum_release_age cooldown and its versions host off; 1Password's CLI from 1Password's update endpoint), writes them as exact versions
#              into a new config.toml, locks them with mise lock for the three platforms, checks that lock
#              (lock-check), installs it with the mise on PATH into a new empty home on this machine's architecture
#              only, and writes DIR/<name>.tar.zst and DIR/<name>.json, the unsigned manifest, whose tools are the
#              resolved versions. Caches, shims, state and the builder's paths stay out; a payload that names the
#              builder's home or holds a token is refused
# sign         checks the payload against the manifest, then signs the manifest: DIR/<name>.json.sig
# verify       the signature, release, architecture, pins, size, digest and every path of the payload
# publish      stores a verified bundle once. The same bytes again change nothing; other bytes under the same
#              release and architecture are refused. STORE is file:///dir, or gh:<owner>/<repo>@<tag>, a release
# fetch        copies a release's bundle for one architecture out of STORE into DIR
# smoke        unpacks DIR's payload into a new directory, makes the shims, and runs every tool's command with mise
#              offline, each of which must print its exact version
#
# <name> is sandcastle-tools-<release>-linux-<arch>. The payload is one directory, sandcastle-tools/:
#   bin/mise              the mise that built it, which the shims run
#   config/mise/          config.toml with the resolved versions, its mise.lock, and locks/ (npm dependency locks)
#   data/installs/        what mise installed: MISE_DATA_DIR without downloads/ and shims/
#   t3/runtime/versions/  T3's runtime, which the npm launcher t3 otherwise downloads on first use; it belongs in
#                         $T3CODE_HOME/runtime/versions/ (default ~/.t3)
# With MISE_CONFIG_DIR=<root>/config/mise and MISE_DATA_DIR=<root>/data, `bin/mise reshim` makes data/shims.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
box=$repo/images/box
namespace=sandcastle-tool-bundle
identity=tool-bundle@sandcastle
schema=sandcastle.tool-bundle/v1
platforms='linux-x64 linux-arm64 macos-arm64'
die() { echo "box-tools: $*" >&2; exit 1; }

# The command that proves each pin, and prints its exact version: images/box/tool-commands.tsv, which the Box's
# installer (images/box/install-bundle.sh) reads too. A tool without one fails lock-check. A directory without the
# file, such as a build's config, takes images/box's.
declare -A smoke_commands=()
load_commands() {
  local key cmd file=$1/tool-commands.tsv
  [ -f "$file" ] || file=$repo/images/box/tool-commands.tsv
  smoke_commands=()
  while IFS=$'\t' read -r key cmd; do [ -z "$key" ] || smoke_commands[$key]=$cmd; done < "$file"
}

linux_arch() {
  case $(uname -m) in
    x86_64 | amd64) echo amd64 ;;
    aarch64 | arm64) echo arm64 ;;
    *) die "no tool bundle for the architecture $(uname -m)" ;;
  esac
}
bundle_name() { echo "sandcastle-tools-$1-linux-$2"; }
valid_release() { [[ $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]] || die "the release '$1' is no v<major>.<minor>.<patch>"; }
valid_arch() { [[ $1 =~ ^(amd64|arm64)$ ]] || die "the architecture '$1' is neither amd64 nor arm64"; }
sha256() { python3 -c 'import hashlib, sys; h = hashlib.sha256(); [h.update(b) for b in iter(lambda: sys.stdin.buffer.read(1 << 20), b"")]; print(h.hexdigest())' < "$1"; }
size_of() { wc -c < "$1" | tr -d ' '; }

# The python below reads TOML, JSON and tar streams; each call names what it does.
py() { python3 -c "$1" "${@:2}"; }

# config_of <dir>   the tool file of a directory: config.toml (a home's or a build's), else mise.toml (images/box's)
config_of() { if [ -f "$1/config.toml" ]; then echo "$1/config.toml"; else echo "$1/mise.toml"; fi; }

# pins <dir>   prints "<key>\t<locked version>" for every tool, sorted, from its tool file and mise.lock; the version
# is empty without a lock
pins() {
  py '
import os, sys, tomllib
config, lockfile = sys.argv[1], sys.argv[2]
pins = tomllib.load(open(config, "rb"))["tools"]
lock = tomllib.load(open(lockfile, "rb")).get("tools", {}) if os.path.isfile(lockfile) else {}
for key in sorted(pins):
    entries = lock.get(key) or [{}]
    version = entries[0].get("version", "")
    print(f"{key}\t{version}")
' "$(config_of "$1")" "$1/mise.lock"
}

lock_check() {
  local dir=$1 key bad=0 locked=1
  load_commands "$box"
  [ -f "$dir/mise.lock" ] || locked=''
  [ -z "$locked" ] || py '
import os, sys, tomllib
config, box, platforms = sys.argv[1], sys.argv[2], sys.argv[3].split()
pins = tomllib.load(open(config, "rb"))["tools"]
lock = tomllib.load(open(box + "/mise.lock", "rb")).get("tools", {})
bad = []
for key, pin in sorted(pins.items()):
    want = pin["version"] if isinstance(pin, dict) else pin
    entries = lock.get(key)
    if not entries:
        bad.append(f"{key} is in {os.path.basename(config)} but not locked in mise.lock")
        continue
    entry = entries[0]
    got = entry.get("version", "")
    if got != want and not got.startswith(want + "."):
        bad.append(f"{key} wants {want} but is locked at {got}")
    if key.startswith("npm:"):
        aube = entry.get("aube") or {}
        path = aube.get("path", "")
        if not path or not os.path.isfile(os.path.join(box, path, "package.json")):
            bad.append(f"{key} has no dependency lock at {path or chr(45)}")
        continue
    for platform in platforms:
        p = entry.get(f"platforms.{platform}") or {}
        if not p.get("checksum") or not p.get("url"):
            bad.append(f"{key} has no locked {platform} download (checksum and url)")
for line in bad:
    print(line)
sys.exit(1 if bad else 0)
' "$(config_of "$dir")" "$dir" "$platforms" >&2 || bad=1
  while IFS=$'\t' read -r key _; do
    [ -n "${smoke_commands[$key]:-}" ] || { echo "$key has no smoke command in tool-commands.tsv" >&2; bad=1; }
  done < <(pins "$dir")
  [ "$bad" = 0 ] || die "the tools of $dir are not ready to bundle (above)"
  if [ -n "$locked" ]; then
    echo "lock-check: every tool is locked for $platforms and has a smoke command"
  else
    echo "lock-check: $dir has no mise.lock, so only the smoke commands were checked: every tool has one. build locks the releases it resolves and checks that lock"
  fi
}

pins_digest() {
  py '
import hashlib, os, sys
box = sys.argv[1]
files = [f for f in ("mise.toml", "mise.lock") if os.path.isfile(os.path.join(box, f))]
for root, dirs, names in os.walk(os.path.join(box, ".mise")):
    dirs.sort()
    files += sorted(os.path.relpath(os.path.join(root, n), box) for n in names)
h = hashlib.sha256()
for f in sorted(files):
    data = open(os.path.join(box, f), "rb").read()
    h.update(f"{f}\0{len(data)}\0".encode()); h.update(data)
print("sha256:" + h.hexdigest())
' "$1"
}

# check_payload <tar.zst> <manifest>   every entry of the payload: one top directory, only bin/mise, config/mise/
# and data/installs/, regular files, directories and links that stay inside, no setuid, no caches, VCS data, user
# state or credentials, and each tool installed at its manifest's version.
check_payload() {
  zstd -q -dc -- "$1" | py '
import json, posixpath, re, sys, tarfile
manifest = json.load(open(sys.argv[1]))
top = "sandcastle-tools"
# The directories above what a payload holds, and the three things it holds.
parents = {top, top + "/bin", top + "/config", top + "/data", top + "/t3", top + "/t3/runtime"}
def allowed(name):
    return (name in parents or name == top + "/bin/mise"
            or any(name == d or name.startswith(d + "/")
                   for d in (top + "/config/mise", top + "/data/installs", top + "/t3/runtime/versions")))
# Version control, and the homes of the agents, gh, ssh and the Kitchen: what a person or a Launch leaves.
banned_parts = {".git", ".hg", ".svn", ".claude", ".codex", ".t3", ".gemini", ".ssh", ".gnupg", ".aws", ".docker",
                ".kitchen-setup"}
# A file by these names holds credentials once it holds anything; node ships an empty .npmrc of its own.
secret_names = re.compile(r"^(\.npmrc|\.netrc|\.git-credentials|\.pypirc|hosts\.yml|auth\.json|credentials(\.json)?|id_(rsa|ed25519|ecdsa)|\.env|\.claude\.json)$", re.I)
bad, seen = [], set()
for m in tarfile.open(fileobj=sys.stdin.buffer, mode="r|"):
    name = m.name.rstrip("/")
    parts = name.split("/")
    if name.startswith("/") or ".." in parts or (parts[0] != top):
        bad.append(f"{m.name}: outside {top}/"); continue
    if not allowed(name):
        bad.append(f"{m.name}: not bin/mise, config/mise/, data/installs/ or t3/runtime/versions/"); continue
    if banned_parts & set(parts):
        bad.append(f"{m.name}: a cache, VCS directory or user state"); continue
    if m.isfile() and secret_names.match(parts[-1]) and m.size > 0:
        bad.append(f"{m.name}: may hold credentials"); continue
    if not (m.isfile() or m.isdir() or m.issym()):
        bad.append(f"{m.name}: neither file, directory nor symbolic link"); continue
    if m.mode & 0o6000:
        bad.append(f"{m.name}: setuid or setgid"); continue
    if m.mode & 0o002 and not m.issym():
        bad.append(f"{m.name}: writable by everyone"); continue
    if m.issym():
        target = m.linkname
        resolved = posixpath.normpath(posixpath.join(posixpath.dirname(name), target))
        if target.startswith("/") or not (resolved + "/").startswith(top + "/"):
            bad.append(f"{m.name}: links outside the payload, to {target}"); continue
    seen.add(name)
if top + "/bin/mise" not in seen:
    bad.append(f"{top}/bin/mise: missing")
for t in manifest["tools"]:
    if t["name"] == "mise":
        continue
    marker = top + "/t3/runtime/versions/" + t["version"] + "/.install-complete"
    if t["name"] == "npm:t3" and marker not in seen:
        bad.append("the T3 runtime: not in the payload")
    d = f"{top}/data/installs/" + re.sub(r"[:/]", "-", t["name"]) + "/"
    if not any(s.startswith(d + t["version"]) for s in seen):
        tool, version = t["name"], t["version"]
        bad.append(f"{tool} {version}: not installed in the payload")
for line in bad[:50]:
    print("  " + line)
if len(bad) > 50:
    print(f"  ... and {len(bad) - 50} more")
sys.exit(1 if bad else 0)
' "$2"
}

# The manifest's fields, checked against what was asked. Prints nothing; fails with the reason.
check_manifest() { # check_manifest <dir> <name> <release> <arch> <pins-digest>, any of the last three may be empty
  local dir=$1 name=$2
  py '
import json, sys
m = json.load(open(sys.argv[1]))
release, arch, pins = sys.argv[2:5]
want = {"schema", "release", "linux_arch", "pins_digest", "tools", "format", "artifact_uri", "size", "sha256"}
if set(m) != want:
    sys.exit(f"the manifest has the fields {sorted(m)}, not {sorted(want)}")
if m["schema"] != sys.argv[5]:
    got = m["schema"]
    sys.exit(f"the manifest is {got}, not {sys.argv[5]}")
for field, value in (("release", release), ("linux_arch", arch), ("pins_digest", pins)):
    if value and m[field] != value:
        sys.exit(f"the manifest is for {field} {m[field]}, not {value}")
if m["format"] != "tar+zstd" or m["artifact_uri"] != sys.argv[6] + ".tar.zst":
    sys.exit("the manifest names another payload: " + m["artifact_uri"])
' "$dir/$name.json" "$3" "$4" "$5" "$schema" "$name" || die "$dir/$name.json: refused (above)"
  local want_size want_sha size sha
  want_size=$(jq -r .size "$dir/$name.json") want_sha=$(jq -r .sha256 "$dir/$name.json")
  [ -f "$dir/$name.tar.zst" ] || die "$dir/$name.tar.zst: missing"
  size=$(size_of "$dir/$name.tar.zst")
  [ "$size" = "$want_size" ] || die "$dir/$name.tar.zst: $size bytes, the manifest says $want_size"
  sha=$(sha256 "$dir/$name.tar.zst")
  [ "$sha" = "$want_sha" ] || die "$dir/$name.tar.zst: sha256 $sha, the manifest says $want_sha"
  check_payload "$dir/$name.tar.zst" "$dir/$name.json" || die "$dir/$name.tar.zst: refused paths (above)"
}

# The one bundle in a directory: its name without extension.
only_bundle() {
  local found=() f
  for f in "$1"/sandcastle-tools-*.json; do [ -e "$f" ] && found+=("$(basename "$f" .json)"); done
  [ ${#found[@]} -eq 1 ] || die "$1 holds ${#found[@]} manifests, not one"
  echo "${found[0]}"
}

build() {
  local release=$1 out=$2 arch work root name start
  valid_release "$release"
  arch=$(linux_arch)
  command -v mise >/dev/null || die "needs mise on PATH"
  command -v zstd >/dev/null || die "needs zstd"
  lock_check "$box" >/dev/null
  mkdir -p "$out"
  name=$(bundle_name "$release" "$arch")
  [ ! -e "$out/$name.tar.zst" ] && [ ! -e "$out/$name.json" ] || die "$out holds $name already"
  start=$SECONDS
  # One fixed directory, so the paths that mise's npm backend hashes into its state are the same in every build and
  # the same pins give the same bytes. A lock keeps two builds on one machine apart.
  work=${BOX_TOOLS_WORK:-/tmp/sandcastle-tools-build}
  exec 9>"$work.lock"
  flock -n 9 || die "another build holds $work.lock"
  rm -rf "$work"
  mkdir -p "$work"
  # shellcheck disable=SC2064 # the directory is fixed now
  trap "rm -rf '$work'" EXIT
  local home=$work/home cfg=$work/home/.config/mise data=$work/data
  mkdir -p "$cfg" "$data"
  echo "build: $name from the tools $(pins_digest "$box"), mise $(mise --version | cut -d' ' -f1), in a new home"
  # A clean environment: no ~/.config, cache or token of the builder. GITHUB_TOKEN only raises GitHub's rate limit.
  local clean=(env -i PATH=/usr/local/bin:/usr/bin:/bin HOME="$home" LANG=C.UTF-8
    ${GITHUB_TOKEN:+GITHUB_TOKEN="$GITHUB_TOKEN"} MISE_YES=1 MISE_CONFIG_DIR="$cfg"
    MISE_DATA_DIR="$data" MISE_CACHE_DIR="$work/cache" MISE_STATE_DIR="$work/state")
  local mise
  mise=$(command -v mise)
  # The newest release of each tool inside its spec. mise's minimum_release_age cooldown hides releases younger than
  # its age, so it is off (MISE_MINIMUM_RELEASE_AGE=0), and the versions host too, so the answer is GitHub's. 1Password's CLI
  # has no version list in mise; 1Password's update endpoint names its newest release.
  local key spec version resolved=''
  while IFS=$'\t' read -r key spec; do
    if [ "$key" = aqua:1password/cli ]; then
      version=$(curl -fsS https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N | jq -r '.version // empty') ||
        die "1Password's update endpoint did not answer"
    elif [ "$spec" = latest ]; then
      version=$(cd "$home" && "${clean[@]}" MISE_USE_VERSIONS_HOST=false MISE_MINIMUM_RELEASE_AGE=0 "$mise" latest "$key") ||
        die "mise found no release of $key"
    else
      version=$(cd "$home" && "${clean[@]}" MISE_USE_VERSIONS_HOST=false MISE_MINIMUM_RELEASE_AGE=0 "$mise" latest "$key@$spec") ||
        die "mise found no release of $key@$spec"
    fi
    [[ $version =~ ^[0-9A-Za-z][0-9A-Za-z.+_-]*$ ]] || die "$key: '$version' is no version"
    echo "build: $key $spec is $version"
    resolved+="$key"$'\t'"$version"$'\n'
  done < <(py '
import sys, tomllib
for key, pin in tomllib.load(open(sys.argv[1], "rb"))["tools"].items():
    print(key + "\t" + str(pin["version"] if isinstance(pin, dict) else pin))
' "$box/mise.toml")
  # The build's config: each tool at its exact version, with the options mise.toml gives it.
  py '
import json, sys, tomllib
tools = tomllib.load(open(sys.argv[1], "rb"))["tools"]
versions = dict(line.split("\t") for line in sys.argv[2].splitlines() if line)
def value(v):
    return ("true" if v else "false") if isinstance(v, bool) else json.dumps(v)
print("# Written by scripts/box-tools.sh build: the release of each tool of images/box/mise.toml at build time.")
print("[tools]")
for key, pin in tools.items():
    if isinstance(pin, dict):
        pin = dict(pin, version=versions[key])
        print(f"{json.dumps(key)} = {{ " + ", ".join(f"{k} = {value(v)}" for k, v in pin.items()) + " }")
    else:
        print(f"{json.dumps(key)} = {json.dumps(versions[key])}")
' "$box/mise.toml" "$resolved" > "$cfg/config.toml"
  # The payload's own lock: mise.lock beside config.toml, an npm tool's dependency lock under locks/.
  (cd "$home" && "${clean[@]}" "$mise" lock --global --platform linux-x64,linux-arm64,macos-arm64 >/dev/null) ||
    die "mise could not lock the resolved tools"
  lock_check "$cfg"
  (cd "$home" && "${clean[@]}" MISE_LOCKED=1 "$mise" install --quiet)

  # The npm package t3 is a launcher: its first run downloads T3's runtime, checked against the release's
  # SHA256SUMS, into $T3CODE_HOME/runtime/versions/<version>. A Box would do that on first use, online. The bundle
  # carries it: one run here with a scratch T3 home, of which only that version's directory is kept.
  local t3_version
  t3_version=$(pins "$cfg" | awk -F'\t' '$1 == "npm:t3" { print $2 }')
  [ -n "$t3_version" ] || die "images/box/mise.toml names no npm:t3"
  (cd "$home" && env -i PATH="$data/shims:/usr/local/bin:/usr/bin:/bin" HOME="$home" LANG=C.UTF-8 \
    MISE_CONFIG_DIR="$cfg" MISE_DATA_DIR="$data" MISE_CACHE_DIR="$work/cache" MISE_STATE_DIR="$work/state" \
    T3CODE_HOME="$work/t3home" "$(command -v mise)" exec -- t3 --version) >/dev/null
  [ -f "$work/t3home/runtime/versions/$t3_version/.install-complete" ] ||
    die "t3 $t3_version did not install its runtime into $work/t3home"

  root=$work/stage/sandcastle-tools
  mkdir -p "$root/bin" "$root/config" "$root/data" "$root/t3/runtime/versions"
  cp -a "$work/t3home/runtime/versions/$t3_version" "$root/t3/runtime/versions/$t3_version"
  cp "$(command -v mise)" "$root/bin/mise"
  chmod 0755 "$root/bin/mise"
  cp -R "$cfg" "$root/config/mise"
  cp -a "$data/installs" "$root/data/installs"
  # The package manager of an npm pin records its store by absolute path; the store lies beside it.
  find "$root/data/installs" -path '*/node_modules/.modules.yaml' -type f -print0 |
    xargs -0 -r sed -i -E "s#\"virtualStoreDir\": \"$data/installs/[^\"]*/node_modules/([^\"]*)\"#\"virtualStoreDir\": \"\\1\"#"
  # It also records the mtime of its lock, which differs per build; tar stores every mtime as 0, so 0 it is.
  find "$root/data/installs" -path '*/node_modules/.mise-state/*.json' -type f -print0 |
    xargs -0 -r sed -i -E 's/"mtime_secs":[0-9]+,"mtime_nanos":[0-9]+/"mtime_secs":0,"mtime_nanos":0/g'
  # Nothing in the payload may lead back to where it was built, or carry the token it was built with.
  local leaks
  leaks=$(grep -rlF -- "$work" "$root" 2>/dev/null | sed -n 1,5p || true)
  [ -z "$leaks" ] || die "the payload names the builder's directory $work: ${leaks//$'\n'/, }"
  if [ -n "${GITHUB_TOKEN:-}" ] && grep -rqF -- "$GITHUB_TOKEN" "$root" 2>/dev/null; then
    die "the payload holds the build's GITHUB_TOKEN"
  fi

  # The same files give the same bytes: sorted, no times, no owners.
  tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --no-xattrs --no-acls --hard-dereference \
    --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime \
    -C "$work/stage" -cf - sandcastle-tools | zstd -q -T0 "-${BOX_TOOLS_ZSTD_LEVEL:-9}" -o "$work/$name.tar.zst"
  local tools
  tools=$(pins "$cfg" | jq -R 'split("\t") | {name: .[0], version: .[1]}' | jq -s --arg m "$(mise --version | cut -d' ' -f1)" '. + [{name: "mise", version: $m}]')
  jq -n --arg schema "$schema" --arg release "$release" --arg arch "$arch" --arg pins "$(pins_digest "$box")" \
    --argjson tools "$tools" --arg uri "$name.tar.zst" --argjson size "$(size_of "$work/$name.tar.zst")" \
    --arg sha "$(sha256 "$work/$name.tar.zst")" \
    '{schema: $schema, release: $release, linux_arch: $arch, pins_digest: $pins, tools: $tools, format: "tar+zstd",
      artifact_uri: $uri, size: $size, sha256: $sha}' > "$work/$name.json"
  check_manifest "$work" "$name" "$release" "$arch" ""
  # Only a bundle that passed its checks reaches DIR, the payload before its manifest.
  mv "$work/$name.tar.zst" "$out/$name.tar.zst"
  mv "$work/$name.json" "$out/$name.json"
  echo "build: $out/$name.tar.zst, $(size_of "$out/$name.tar.zst") bytes, sha256 $(jq -r .sha256 "$out/$name.json"), $((SECONDS - start))s"
}

sign() {
  local dir=$1 key=$2 name
  name=$(only_bundle "$dir")
  [ -f "$key" ] || die "no signing key at $key"
  check_manifest "$dir" "$name" "" "" ""
  rm -f "$dir/$name.json.sig"
  ssh-keygen -q -Y sign -f "$key" -n "$namespace" "$dir/$name.json" >/dev/null 2>&1 || die "ssh-keygen could not sign with $key"
  echo "sign: $dir/$name.json.sig"
}

verify() { # verify <dir> <allowed-signers> <release> <arch> <pins-digest>
  local dir=$1 signers=$2 name
  name=$(only_bundle "$dir")
  [ -f "$signers" ] || die "no allowed signers at $signers"
  [ -f "$dir/$name.json.sig" ] || die "$dir/$name.json is not signed"
  ssh-keygen -Y verify -f "$signers" -I "$identity" -n "$namespace" -s "$dir/$name.json.sig" < "$dir/$name.json" >/dev/null 2>&1 ||
    die "$dir/$name.json: the signature is not one of $signers"
  check_manifest "$dir" "$name" "$3" "$4" "$5"
  echo "verify: $name, signed, sha256 $(jq -r .sha256 "$dir/$name.json")"
}

# The store. A file store keeps <root>/<release>/<name>.{tar.zst,json,json.sig}; a gh store is a GitHub release.
# store_has, store_get, store_put each take the store and a file name; put never replaces a file that is there.
store_kind() {
  case $1 in
    file:///*) echo file ;;
    gh:*/*@v*) echo gh ;;
    *) die "the store '$1' is neither file:///<dir> nor gh:<owner>/<repo>@<tag>" ;;
  esac
}
store_dir() { echo "${1#file://}/$2"; }
gh_repo() { local s=${1#gh:}; echo "${s%@*}"; }
gh_tag() { echo "${1##*@}"; }
store_has() { # store_has <store> <release> <file>
  case $(store_kind "$1") in
    file) [ -f "$(store_dir "$1" "$2")/$3" ] ;;
    gh) gh release view "$(gh_tag "$1")" -R "$(gh_repo "$1")" --json assets --jq '.assets[].name' | grep -cxF -- "$3" >/dev/null ;;
  esac
}
store_get() { # store_get <store> <release> <file> <destination>
  case $(store_kind "$1") in
    file) cp "$(store_dir "$1" "$2")/$3" "$4" ;;
    gh) gh release download "$(gh_tag "$1")" -R "$(gh_repo "$1")" -p "$3" -O "$4" --clobber ;;
  esac
}
store_put() { # store_put <store> <release> <file path>; refuses to replace
  local base
  base=$(basename "$3")
  case $(store_kind "$1") in
    file)
      local d
      d=$(store_dir "$1" "$2")
      mkdir -p "$d"
      cp "$3" "$d/.$base.part.$$"
      chmod 0444 "$d/.$base.part.$$"
      # A hard link is created whole or not at all, and never over a file that is there.
      ln "$d/.$base.part.$$" "$d/$base" 2>/dev/null || { rm -f "$d/.$base.part.$$"; die "$d/$base exists; a store file is never replaced"; }
      rm -f "$d/.$base.part.$$"
      ;;
    gh) gh release upload "$(gh_tag "$1")" -R "$(gh_repo "$1")" "$3" ;;
  esac
  echo "publish: uploaded $base"
}

publish() { # publish <dir> <store> <allowed-signers>
  local dir=$1 store=$2 name release tmp f uploads=0
  store_kind "$store" >/dev/null
  name=$(only_bundle "$dir")
  verify "$dir" "$3" "" "" "" >/dev/null
  release=$(jq -r .release "$dir/$name.json")
  if [ "$(store_kind "$store")" = gh ] && [ "$(gh_tag "$store")" != "$release" ]; then
    die "the bundle is for $release, the store is the release $(gh_tag "$store")"
  fi
  tmp=$(mktemp -d)
  # shellcheck disable=SC2064 # the directory is fixed now
  trap "rm -rf '$tmp'" EXIT
  # A manifest there already decides: the same digest is this bundle, stored before; another is a collision.
  if store_has "$store" "$release" "$name.json"; then
    store_get "$store" "$release" "$name.json" "$tmp/stored.json"
    if [ "$(jq -r .sha256 "$tmp/stored.json")" = "$(jq -r .sha256 "$dir/$name.json")" ]; then
      echo "publish: $name is stored already with sha256 $(jq -r .sha256 "$dir/$name.json"); uploaded 0"
      return 0
    fi
    die "$name is stored already with sha256 $(jq -r .sha256 "$tmp/stored.json"), not $(jq -r .sha256 "$dir/$name.json"): a release's bundle is never replaced"
  fi
  # The payload and the signature first, the manifest last: a store with the manifest holds the whole bundle. A
  # payload left by an interrupted publish is kept only when it is these bytes.
  for f in "$name.tar.zst" "$name.json.sig"; do
    if store_has "$store" "$release" "$f"; then
      store_get "$store" "$release" "$f" "$tmp/$f"
      cmp -s "$tmp/$f" "$dir/$f" || die "$f is stored already with other bytes, from an earlier publish; it is never replaced"
      echo "publish: $f is stored already, the same bytes"
    else
      store_put "$store" "$release" "$dir/$f"
      uploads=$((uploads + 1))
    fi
  done
  store_put "$store" "$release" "$dir/$name.json"
  echo "publish: $name stored with sha256 $(jq -r .sha256 "$dir/$name.json"); uploaded $((uploads + 1))"
}

fetch() { # fetch <store> <release> <arch> <out>
  local name f
  valid_release "$2"
  valid_arch "$3"
  name=$(bundle_name "$2" "$3")
  mkdir -p "$4"
  for f in "$name.json" "$name.json.sig" "$name.tar.zst"; do
    store_has "$1" "$2" "$f" || die "the store $1 has no $f"
    store_get "$1" "$2" "$f" "$4/$f"
  done
  echo "fetch: $4/$name"
}

smoke() {
  local dir=$1 name root key want cmd out bad=0 tmp
  load_commands "$box"
  name=$(only_bundle "$dir")
  [ "$(jq -r .linux_arch "$dir/$name.json")" = "$(linux_arch)" ] || die "$name is not for $(linux_arch)"
  tmp=$(mktemp -d "${TMPDIR:-/tmp}/box-tools-smoke.XXXXXX")
  zstd -q -dc "$dir/$name.tar.zst" | tar -x -C "$tmp"
  root=$tmp/sandcastle-tools
  export MISE_CONFIG_DIR=$root/config/mise MISE_DATA_DIR=$root/data MISE_CACHE_DIR=$tmp/cache MISE_STATE_DIR=$tmp/state
  export MISE_OFFLINE=1 MISE_AUTO_INSTALL=0 MISE_YES=1 PATH=$root/data/shims:$root/bin:/usr/local/bin:/usr/bin:/bin
  mise reshim
  # As an installer would: the user's T3 home gets the bundle's runtime, so the launcher downloads nothing.
  export T3CODE_HOME=$tmp/t3home
  mkdir -p "$T3CODE_HOME/runtime/versions"
  ln -s "$root"/t3/runtime/versions/* "$T3CODE_HOME/runtime/versions/"
  # Nothing is missing: mise would otherwise reach for its installers.
  out=$(cd "$tmp" && mise ls --current --missing --no-header 2>&1) || die "mise ls failed: $out"
  [ -z "$out" ] || { echo "smoke: mise finds tools missing: $out" >&2; bad=1; }
  while IFS=$'\t' read -r key want; do
    cmd=${smoke_commands[$key]:-}
    [ -n "$cmd" ] || { echo "smoke: $key has no smoke command" >&2; bad=1; continue; }
    want=$(jq -r --arg k "$key" '.tools[] | select(.name == $k) | .version' "$dir/$name.json")
    # shellcheck disable=SC2086 # the command is meant to split
    out=$(cd "$tmp" && timeout 60 $cmd 2>&1 </dev/null) || { echo "smoke: $cmd failed: $out" >&2; bad=1; continue; }
    if grep -qF -- "$want" <<<"$out"; then
      echo "ok   $cmd: $(grep -F -- "$want" <<<"$out" | sed -n 1p)"
    else
      echo "FAIL $cmd: want $want, got $(head -1 <<<"$out")" >&2
      bad=1
    fi
  done < <(jq -r '.tools[] | select(.name != "mise") | [.name, .version] | @tsv' "$dir/$name.json")
  want=$(jq -r '.tools[] | select(.name == "mise") | .version' "$dir/$name.json")
  out=$(mise --version)
  if [[ $out == "$want "* ]]; then
    echo "ok   mise --version: $out"
  else
    echo "FAIL mise --version: want $want, got $out" >&2
    bad=1
  fi
  [ "$bad" = 0 ] || { echo "smoke: the payload stays at $tmp, to look into" >&2; exit 1; }
  rm -rf "$tmp"
  echo "smoke: every tool's command answers with its version, offline"
}

usage="usage: scripts/box-tools.sh lock-check|pins-digest [--box DIR]
       scripts/box-tools.sh build --release R --out DIR [--box DIR]
       scripts/box-tools.sh sign DIR --key KEY
       scripts/box-tools.sh verify DIR --allowed-signers FILE [--release R] [--arch A] [--pins-digest D]
       scripts/box-tools.sh publish DIR --store STORE --allowed-signers FILE
       scripts/box-tools.sh fetch --store STORE --release R --arch A --out DIR
       scripts/box-tools.sh smoke DIR"
command=${1:-}
[ $# -eq 0 ] || shift
dir='' release='' out='' key='' signers='' arch='' pins='' store=''
while [ $# -gt 0 ]; do
  case $1 in
    --box | --release | --out | --key | --allowed-signers | --arch | --pins-digest | --store)
      [ $# -ge 2 ] || die "$1 needs a value"
      case $1 in
        --box) box=$(cd "$2" && pwd) ;;
        --release) release=$2 ;;
        --out) out=$2 ;;
        --key) key=$2 ;;
        --allowed-signers) signers=$2 ;;
        --arch) arch=$2 ;;
        --pins-digest) pins=$2 ;;
        --store) store=$2 ;;
      esac
      shift ;;
    -*) die "unknown argument '$1'" ;;
    *) [ -z "$dir" ] || die "$usage"; dir=$1 ;;
  esac
  shift
done
need() { local v; for v in "$@"; do [ -n "${!v}" ] || die "$usage"; done; }
case $command in
  lock-check) lock_check "$box" ;;
  pins-digest) pins_digest "$box" ;;
  build) need release out; build "$release" "$out" ;;
  sign) need dir key; sign "$dir" "$key" ;;
  verify) need dir signers; verify "$dir" "$signers" "$release" "$arch" "$pins" ;;
  publish) need dir store signers; publish "$dir" "$store" "$signers" ;;
  fetch) need store release arch out; fetch "$store" "$release" "$arch" "$out" ;;
  smoke) need dir; smoke "$dir" ;;
  *) die "$usage" ;;
esac
