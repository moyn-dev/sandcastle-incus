#!/usr/bin/env bash
# scripts/box-tools.sh without the network: mise is a script that installs a small file for every pin, and gh a
# script that answers for one release. Each case says what a user of the bundle sees.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
bad=0
check() { # check <name> <expected text> <command...>
  local name=$1 want=$2 out
  shift 2
  out=$("$@" 2>&1)
  if [[ $out == *"$want"* ]]; then echo "ok   $name"; else echo "FAIL $name"; echo "     ${out//$'\n'/$'\n'     }"; bad=1; fi
}
exact() { # exact <name> <expected> <command...>: the whole output, without spaces
  local name=$1 want=$2 out
  shift 2
  out=$("$@" 2>&1)
  if [ "${out//[[:space:]]/}" = "$want" ]; then echo "ok   $name"; else echo "FAIL $name"; echo "     want $want, got $out"; bad=1; fi
}
for tool in zstd ssh-keygen jq; do
  command -v "$tool" >/dev/null || { echo "skip: $tool not found"; exit 0; }
done
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin"
export CALLS=$tmp/calls
# The build's fixed directory, here inside the test's own.
export BOX_TOOLS_WORK=$tmp/work
bt=$PWD/scripts/box-tools.sh

# mise: install writes, for every pin of the lock, installs/<dir>/<version>/bin/<command>, a script that prints its
# version, plus what a real install leaves that a bundle must not carry: downloads/, shims/ linked to mise by its
# absolute path, and an npm store recorded by absolute path. FAKE_LEAK writes the data directory into a file,
# FAKE_TOKEN the GITHUB_TOKEN, FAKE_WRONG=<command> makes that command print another version.
# The build runs mise in an empty environment, so the fake reads its switches from $tmp/fake.env.
cat > "$tmp/bin/mise" <<'SH'
#!/usr/bin/env bash
fake=FAKEDIR
# shellcheck disable=SC1091 # written by the cases below
[ ! -f "$fake/fake.env" ] || . "$fake/fake.env"
echo "mise $*" >> "$fake/calls"
case $1 in
  --version) echo "2026.1.1 linux-x64 (2026-01-01)" ;;
  install)
    python3 - "$MISE_CONFIG_DIR/mise.lock" "$MISE_DATA_DIR" <<'PY'
import os, re, sys, tomllib
commands = {"claude": "claude", "codex": "codex", "gh": "gh", "github:moyn-dev/homebrew-jot": "jot",
            "github:superradcompany/microsandbox": "msb", "github:google-antigravity/antigravity-cli": "agy",
            "node": "node", "npm:t3": "t3", "github:moyn-dev/sandcastle-incus": "sandcastle", "aqua:1password/cli": "op"}
lock, data = sys.argv[1], sys.argv[2]
for key, entries in tomllib.load(open(lock, "rb"))["tools"].items():
    version = entries[0]["version"]
    command = commands[key]
    shown = "9.9.9" if os.environ.get("FAKE_WRONG") == command else version
    base = os.path.join(data, "installs", re.sub(r"[:/]", "-", key))
    d = os.path.join(base, version)
    if key.startswith("npm:"):
        d = os.path.join(base, version + "~aube~0123")
        os.makedirs(os.path.join(d, "node_modules"))
        open(os.path.join(d, "node_modules", ".modules.yaml"), "w").write(
            '{\n  "virtualStoreDir": "%s/node_modules/.mise",\n  "packageManager": "aube@2.11.3"\n}' % d)
        os.makedirs(os.path.join(d, "node_modules", ".mise-state"))
        open(os.path.join(d, "node_modules", ".mise-state", "state.json"), "w").write(
            '{"lockfile_meta":{"size":434,"mtime_secs":%d,"mtime_nanos":%d}}' % (os.getpid(), os.getpid()))
    os.makedirs(os.path.join(d, "bin"))
    p = os.path.join(d, "bin", command)
    open(p, "w").write(f"#!/bin/sh\necho '{command} {shown}'\n")
    os.chmod(p, 0o755)
    os.symlink("./" + os.path.basename(d), os.path.join(base, "latest"))
os.makedirs(os.path.join(data, "downloads")); open(os.path.join(data, "downloads", "x.tar.gz"), "w").write("x")
os.makedirs(os.path.join(data, "shims")); os.symlink("/usr/local/bin/mise", os.path.join(data, "shims", "claude"))
if os.environ.get("FAKE_LEAK"):
    open(os.path.join(data, "installs", "node", "leak"), "w").write(data)
if os.environ.get("FAKE_TOKEN"):
    open(os.path.join(data, "installs", "node", "token"), "w").write(os.environ["GITHUB_TOKEN"])
PY
    ;;
  reshim)
    mkdir -p "$MISE_DATA_DIR/shims"
    for b in "$MISE_DATA_DIR"/installs/*/*/bin/*; do ln -sf "$b" "$MISE_DATA_DIR/shims/${b##*/}"; done ;;
  ls) ;;
  # exec -- t3 --version: the npm launcher's first run, which puts T3's runtime and some state in $T3CODE_HOME.
  exec)
    [ "$3" = t3 ] || exit 1
    v=$(ls "$MISE_DATA_DIR/installs/npm-t3" | grep '~aube~' | sed -n 1p | cut -d'~' -f1)
    mkdir -p "$T3CODE_HOME/runtime/versions/$v"
    echo "$v" > "$T3CODE_HOME/runtime/versions/$v/.install-complete"
    printf '#!/bin/sh\necho "t3 v%s"\n' "$v" > "$T3CODE_HOME/runtime/versions/$v/t3"
    chmod +x "$T3CODE_HOME/runtime/versions/$v/t3"
    echo state > "$T3CODE_HOME/state.sqlite" ;;
esac
SH
sed -i "s#^fake=FAKEDIR#fake=$tmp#" "$tmp/bin/mise"
chmod +x "$tmp/bin/mise"
# fake <VAR=value...>   the switches of the next build; none without arguments
fake() { : > "$tmp/fake.env"; [ $# -eq 0 ] || printf 'export %s\n' "$@" > "$tmp/fake.env"; }
export PATH=$tmp/bin:$PATH
run() { "$@" 2>&1; }

# Lock completeness, on a copy of images/box.
check "the box's locks are complete" "every pin is locked for linux-x64 linux-arm64 macos-arm64" run "$bt" lock-check
new_box() { box=$(mktemp -d "$tmp/box.XXXXXX"); cp -R images/box/. "$box/"; }
new_box
python3 - "$box/mise.lock" <<'PY'
import re, sys
p = sys.argv[1]; s = open(p).read()
s = re.sub(r'\[tools\.claude\."platforms\.linux-arm64"\]\n(?:[^\[\n].*\n)*\n?', "", s)
open(p, "w").write(s)
PY
check "a pin without a linux-arm64 download is refused" "claude has no locked linux-arm64 download" run "$bt" lock-check --box "$box"
new_box
sed -i 's/^codex = "0.174.0"/codex = "0.175.0"/' "$box/mise.toml"
check "a pin that differs from its lock is refused" "codex is pinned to 0.175.0 but locked at 0.174.0" run "$bt" lock-check --box "$box"
new_box
echo 'ripgrep = "14.1.1"' >> "$box/mise.toml"
check "a pin missing from the lock is refused" "ripgrep is pinned in mise.toml but not locked in mise.lock" run "$bt" lock-check --box "$box"
check "and a pin without a smoke command too" "ripgrep has no smoke command" run "$bt" lock-check --box "$box"
new_box
rm -rf "$box/.mise"
check "an npm pin without its dependency lock is refused" "npm:t3 has no dependency lock" run "$bt" lock-check --box "$box"
exact "the pins digest is stable" "$("$bt" pins-digest)" "$bt" pins-digest
new_box
echo '# moved' >> "$box/.mise/locks/npm-t3/0.1.13/package.json"
check "an npm dependency lock is part of the pins digest" "sha256:" run "$bt" pins-digest --box "$box"
if [ "$("$bt" pins-digest --box "$box")" != "$("$bt" pins-digest)" ]; then
  echo "ok   and changes it"
else
  echo "FAIL the npm lock does not change the pins digest"
  bad=1
fi

# Build: a clean home, the payload without caches, shims or the builder's paths.
arch=$(case $(uname -m) in x86_64) echo amd64 ;; aarch64) echo arm64 ;; esac)
rel=v0.0.0-test.1
name=sandcastle-tools-$rel-linux-$arch
: > "$CALLS"
out=$(run "$bt" build --release "$rel" --out "$tmp/b1")
check "build writes the payload and the manifest" "build: $tmp/b1/$name.tar.zst" echo "$out"
m=$tmp/b1/$name.json
check "the manifest names the release and the architecture" "\"$rel\" \"$arch\"" jq -r '"\"" + .release + "\" \"" + .linux_arch + "\""' "$m"
check "the manifest pins the box's pins" "$("$bt" pins-digest)" jq -r .pins_digest "$m"
check "the manifest lists node at its locked version" "24.23.0" jq -r '.tools[] | select(.name == "node") | .version' "$m"
check "the manifest lists the mise that built it" "2026.1.1" jq -r '.tools[] | select(.name == "mise") | .version' "$m"
check "the manifest lists T3" "0.1.13" jq -r '.tools[] | select(.name == "npm:t3") | .version' "$m"
check "the manifest lists agy" "1.5.31" jq -r '.tools[] | select(.name == "github:google-antigravity/antigravity-cli") | .version' "$m"
list=$(zstd -q -dc "$tmp/b1/$name.tar.zst" | tar -tv)
exact "the payload holds no downloads" "0" grep -c '/downloads' <<<"$list"
exact "the payload holds no shims" "0" grep -c '/shims' <<<"$list"
check "the payload holds T3's runtime, which the npm launcher would download" "sandcastle-tools/t3/runtime/versions/0.1.13/.install-complete" echo "$list"
exact "and none of T3's state" "0" grep -c 'state.sqlite' <<<"$list"
check "the payload holds the mise that built it" "sandcastle-tools/bin/mise" echo "$list"
check "the payload holds mise's config and locks" "sandcastle-tools/config/mise/.mise/locks/npm-t3/0.1.13/aube-lock.yaml" echo "$list"
check "the npm store is recorded relative to its node_modules" '"virtualStoreDir": ".mise"' sh -c "zstd -q -dc '$tmp/b1/$name.tar.zst' | tar -xO --wildcards '*/.modules.yaml'"
check "the npm store's state records the mtime tar gives its lock" '"mtime_secs":0,"mtime_nanos":0' sh -c "zstd -q -dc '$tmp/b1/$name.tar.zst' | tar -xO --wildcards '*/.mise-state/state.json'"
exact "the payload's files belong to nobody in particular" "0" sh -c "grep -vc ' 0/0 ' <<'EOF'
$list
EOF"
check "build installs with the lock, in a new home" "mise install --quiet" cat "$CALLS"
run "$bt" build --release "$rel" --out "$tmp/b2" >/dev/null
exact "the same pins build the same bytes" "$(jq -r .sha256 "$m")" jq -r .sha256 "$tmp/b2/$name.json"
check "build refuses to write over a bundle" "holds $name already" run "$bt" build --release "$rel" --out "$tmp/b1"
check "build refuses a release that is no version" "the release 'latest' is no v<major>" run "$bt" build --release latest --out "$tmp/b3"
fake FAKE_LEAK=1
check "build refuses a payload that names the builder's directory" "the payload names the builder's directory" run "$bt" build --release "$rel" --out "$tmp/leak"
fake
exact "and leaves nothing behind" "0" sh -c "ls '$tmp/leak' 2>/dev/null | wc -l"
fake FAKE_TOKEN=1
check "build refuses a payload that holds its token" "the payload holds the build's GITHUB_TOKEN" run env GITHUB_TOKEN=ghs_secret472 "$bt" build --release "$rel" --out "$tmp/tok"
fake
exact "and leaves nothing behind" "0" sh -c "ls '$tmp/tok' 2>/dev/null | wc -l"

# Sign and verify.
ssh-keygen -q -t ed25519 -N '' -C test -f "$tmp/key"
ssh-keygen -q -t ed25519 -N '' -C other -f "$tmp/other"
echo "tool-bundle@sandcastle namespaces=\"sandcastle-tool-bundle\" $(cat "$tmp/key.pub")" > "$tmp/signers"
echo "tool-bundle@sandcastle namespaces=\"sandcastle-tool-bundle\" $(cat "$tmp/other.pub")" > "$tmp/other-signers"
check "an unsigned bundle is refused" "is not signed" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/signers"
check "sign writes the signature" "sign: $tmp/b1/$name.json.sig" run "$bt" sign "$tmp/b1" --key "$tmp/key"
check "a signed bundle verifies" "verify: $name, signed" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/signers" --release "$rel" --arch "$arch" --pins-digest "$("$bt" pins-digest)"
check "a signature by another key is refused" "the signature is not one of" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/other-signers"
check "a bundle for another release is refused" "for release $rel, not v9.9.9" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/signers" --release v9.9.9
other_arch=$([ "$arch" = amd64 ] && echo arm64 || echo amd64)
check "a bundle for another architecture is refused" "for linux_arch $arch, not $other_arch" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/signers" --arch "$other_arch"
check "a bundle of other pins is refused" "not sha256:00" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/signers" --pins-digest sha256:00
copy_bundle() { rm -rf "$2"; cp -R "$1" "$2"; }
copy_bundle "$tmp/b1" "$tmp/t"
jq '.size += 1' "$tmp/t/$name.json" > "$tmp/t/x" && mv "$tmp/t/x" "$tmp/t/$name.json"
check "a manifest changed after signing is refused" "the signature is not one of" run "$bt" verify "$tmp/t" --allowed-signers "$tmp/signers"
copy_bundle "$tmp/b1" "$tmp/t"
head -c 1000 "$tmp/b1/$name.tar.zst" > "$tmp/t/$name.tar.zst"
check "a truncated payload is refused" "1000 bytes, the manifest says" run "$bt" verify "$tmp/t" --allowed-signers "$tmp/signers"
copy_bundle "$tmp/b1" "$tmp/t"
printf 'X' | dd of="$tmp/t/$name.tar.zst" bs=1 seek=100 conv=notrunc status=none
check "a payload with other bytes is refused" "the manifest says $(jq -r .sha256 "$m")" run "$bt" verify "$tmp/t" --allowed-signers "$tmp/signers"
rm -f "$tmp/t/$name.json"
check "a bundle without a manifest is refused" "holds 0 manifests" run "$bt" verify "$tmp/t" --allowed-signers "$tmp/signers"
check "sign refuses a payload that differs from its manifest" "the manifest says" sh -c "copy_dir=\$(mktemp -d '$tmp/s.XXXX'); cp '$tmp/b1/$name.json' '$tmp/b1/$name.tar.zst' \"\$copy_dir\"; printf X >> \"\$copy_dir/$name.tar.zst\"; $bt sign \"\$copy_dir\" --key '$tmp/key' 2>&1"

# Forbidden paths: a payload that carries what a bundle must not is refused even when signed. Each case adds one
# entry to the built payload and signs the result.
forbidden() { # forbidden <name> <expected> <shell code run in the unpacked sandcastle-tools/>
  local d=$tmp/f stage=$tmp/fstage
  rm -rf "$d" "$stage"; mkdir -p "$d" "$stage"
  zstd -q -dc "$tmp/b1/$name.tar.zst" | tar -x -C "$stage"
  (cd "$stage/sandcastle-tools" && eval "$3")
  tar --sort=name -C "$stage" -cf - sandcastle-tools | zstd -q -o "$d/$name.tar.zst"
  jq --argjson s "$(wc -c < "$d/$name.tar.zst")" --arg h "$(sha256sum "$d/$name.tar.zst" | cut -d' ' -f1)" \
    '.size = $s | .sha256 = $h' "$m" > "$d/$name.json"
  ssh-keygen -q -Y sign -f "$tmp/key" -n sandcastle-tool-bundle "$d/$name.json" >/dev/null 2>&1
  check "$1" "$2" run "$bt" verify "$d" --allowed-signers "$tmp/signers"
}
forbidden "a payload with git metadata is refused" "data/installs/node/.git/config: a cache, VCS directory or user state" 'mkdir data/installs/node/.git && echo x > data/installs/node/.git/config'
forbidden "a payload with mise's downloads is refused" "sandcastle-tools/data/downloads: not bin/mise" 'mkdir data/downloads'
forbidden "a payload with shims is refused" "sandcastle-tools/data/shims: not bin/mise" 'mkdir data/shims'
forbidden "a payload with a cache is refused" "sandcastle-tools/cache: not bin/mise" 'mkdir cache'
forbidden "a payload with an agent's state is refused" "data/installs/claude/.claude/x: a cache, VCS directory or user state" 'mkdir -p data/installs/claude/.claude && echo x > data/installs/claude/.claude/x'
forbidden "a payload with an npm token is refused" "data/installs/node/.npmrc: may hold credentials" 'echo "//registry.npmjs.org/:_authToken=x" > data/installs/node/.npmrc'
forbidden "a payload with gh's hosts is refused" "data/installs/gh/hosts.yml: may hold credentials" 'echo "oauth_token: x" > data/installs/gh/hosts.yml'
forbidden "an empty .npmrc, as node ships one, is no credential" "verify: $name, signed" 'touch data/installs/node/.npmrc'
forbidden "a link out of the payload is refused" "links outside the payload, to /etc/passwd" 'ln -s /etc/passwd data/installs/node/passwd'
forbidden "a link that climbs out is refused" "links outside the payload, to ../../../../x" 'ln -s ../../../../x data/installs/node/up'
forbidden "a setuid file is refused" "setuid or setgid" 'chmod u+s bin/mise'
forbidden "a file anyone may write is refused" "writable by everyone" 'chmod o+w bin/mise'
forbidden "a fifo is refused" "neither file, directory nor symbolic link" 'mkfifo data/installs/node/pipe'
forbidden "a payload without a pinned tool is refused" "codex 0.174.0: not installed in the payload" 'rm -rf data/installs/codex'
forbidden "a payload without T3's runtime is refused" "the T3 runtime: not in the payload" 'rm -rf t3'
forbidden "a payload with T3's state is refused" "sandcastle-tools/t3/state.sqlite: not bin/mise" 'echo x > t3/state.sqlite'
forbidden "a payload without mise is refused" "sandcastle-tools/bin/mise: missing" 'rm bin/mise'

# Publish to a file store: once, then the same bytes change nothing and other bytes are refused.
store=file://$tmp/store
out=$(run "$bt" publish "$tmp/b1" --store "$store" --allowed-signers "$tmp/signers")
check "publish stores the bundle" "uploaded 3" echo "$out"
check "publish stores the manifest last" "uploaded $name.json" tail -2 <<<"$out"
exact "the store holds the payload, the manifest and its signature" "3" sh -c "ls '$tmp/store/$rel' | wc -l"
check "a stored file cannot be written" "r--r--r--" ls -l "$tmp/store/$rel/$name.tar.zst"
check "publishing the same bundle again uploads nothing" "stored already with sha256 $(jq -r .sha256 "$m"); uploaded 0" run "$bt" publish "$tmp/b1" --store "$store" --allowed-signers "$tmp/signers"
copy_bundle "$tmp/b1" "$tmp/d"
rm -f "$tmp/d"/*
fake FAKE_WRONG=claude
"$bt" build --release "$rel" --out "$tmp/d" >/dev/null 2>&1
fake
"$bt" sign "$tmp/d" --key "$tmp/key" >/dev/null
before=$(sha256sum "$tmp/store/$rel"/* | sha256sum | cut -d' ' -f1)
out=$(run "$bt" publish "$tmp/d" --store "$store" --allowed-signers "$tmp/signers"; echo "rc=$?")
check "a different bundle for the same release and architecture is refused" "a release's bundle is never replaced" echo "$out"
exact "and fails" "rc=1" tail -1 <<<"$out"
exact "and the store keeps the first" "$before" sh -c "sha256sum '$tmp/store/$rel'/* | sha256sum | cut -d' ' -f1"
check "an unsigned bundle is not published" "is not signed" run "$bt" publish "$tmp/b2" --store "file://$tmp/store2" --allowed-signers "$tmp/signers"
check "a store that is neither kind is refused" "is neither file:///<dir> nor gh:" run "$bt" publish "$tmp/b1" --store "s3://bucket" --allowed-signers "$tmp/signers"
# An interrupted publish: the payload is there, the manifest is not.
mkdir -p "$tmp/store3/$rel" && cp "$tmp/b1/$name.tar.zst" "$tmp/store3/$rel/"
check "a publish after an interruption keeps the payload it left" "uploaded 2" run "$bt" publish "$tmp/b1" --store "file://$tmp/store3" --allowed-signers "$tmp/signers"
mkdir -p "$tmp/store4/$rel" && cp "$tmp/d/$name.tar.zst" "$tmp/store4/$rel/"
check "a payload left with other bytes is refused" "stored already with other bytes" run "$bt" publish "$tmp/b1" --store "file://$tmp/store4" --allowed-signers "$tmp/signers"

# Fetch and smoke.
check "fetch copies the bundle out of the store" "fetch: $tmp/got/$name" run "$bt" fetch --store "$store" --release "$rel" --arch "$arch" --out "$tmp/got"
check "the fetched bundle verifies" "verify: $name, signed" run "$bt" verify "$tmp/got" --allowed-signers "$tmp/signers" --release "$rel" --arch "$arch"
check "fetch says what the store lacks" "has no sandcastle-tools-v9.9.9-linux-$arch.json" run "$bt" fetch --store "$store" --release v9.9.9 --arch "$arch" --out "$tmp/none"
out=$(run "$bt" smoke "$tmp/got")
check "smoke runs T3 offline at its version" "ok   t3 --version: t3 0.1.13" echo "$out"
check "smoke runs agy" "ok   agy --version: agy 1.5.31" echo "$out"
check "smoke runs the box's sandcastle" "ok   sandcastle version" echo "$out"
check "smoke runs the mise of the bundle" "ok   mise --version: 2026.1.1" echo "$out"
check "smoke passes every pinned command" "every pinned command answers with its version, offline" echo "$out"
check "smoke runs mise offline" "MISE_OFFLINE" sh -c "grep -c reshim '$CALLS' >/dev/null && grep -n MISE_OFFLINE '$bt' | sed -n 1p"
out=$(run "$bt" smoke "$tmp/d"; echo "rc=$?")
check "smoke fails a command at another version" "FAIL claude --version: want 2.1.336, got claude 9.9.9" echo "$out"
exact "and exits 1" "rc=1" tail -1 <<<"$out"
copy_bundle "$tmp/b1" "$tmp/t"
jq --arg a "$other_arch" '.linux_arch = $a' "$m" > "$tmp/t/$name.json"
check "smoke refuses a bundle for another architecture" "is not for $arch" run "$bt" smoke "$tmp/t"

# Publish to a GitHub release, gh answering. ASSETS is the release's assets, a file of names; an asset is in
# $tmp/release/.
mkdir -p "$tmp/release"
cat > "$tmp/bin/gh" <<'SH'
#!/usr/bin/env bash
echo "gh $*" >> "$CALLS"
r=$(dirname "$CALLS")/release
verb="$1 $2"
shift 3 # release <verb> <tag>
n='' o='' f=''
while [ $# -gt 0 ]; do
  case $1 in -R) shift ;; -p) n=$2; shift ;; -O) o=$2; shift ;; --*) ;; *) f=$1 ;; esac
  shift
done
case $verb in
  "release view") ls "$r" ;;
  "release download") cp "$r/$n" "$o" ;;
  "release upload") [ ! -e "$r/${f##*/}" ] || { echo "asset exists" >&2; exit 1; }; cp "$f" "$r/" ;;
esac
SH
chmod +x "$tmp/bin/gh"
: > "$CALLS"
gstore=gh:moyn-dev/sandcastle-incus@$rel
check "publish uploads to the release" "uploaded 3" run "$bt" publish "$tmp/b1" --store "$gstore" --allowed-signers "$tmp/signers"
exact "with one upload per file" "3" grep -c "release upload" "$CALLS"
check "the manifest is uploaded last" "release upload $rel -R moyn-dev/sandcastle-incus $tmp/b1/$name.json" sh -c "grep 'release upload' '$CALLS' | tail -1"
: > "$CALLS"
check "publishing to the release again uploads nothing" "uploaded 0" run "$bt" publish "$tmp/b1" --store "$gstore" --allowed-signers "$tmp/signers"
exact "not one upload" "0" grep -c "release upload" "$CALLS"
check "a different bundle is refused by the release too" "a release's bundle is never replaced" run "$bt" publish "$tmp/d" --store "$gstore" --allowed-signers "$tmp/signers"
check "a bundle is published to its own release only" "the bundle is for $rel, the store is the release v9.9.9" run "$bt" publish "$tmp/b1" --store gh:moyn-dev/sandcastle-incus@v9.9.9 --allowed-signers "$tmp/signers"
exit $bad
