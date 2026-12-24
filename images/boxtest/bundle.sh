#!/usr/bin/env bash
# scripts/box-tools.sh without the network: mise is a script that resolves, locks and installs a small file for every
# tool, curl answers for 1Password, and gh is a script that answers for one release. Each case says what a user of the bundle sees.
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

# The box the build reads, made from tool-commands.tsv and not from images/box/mise.toml, whose content moves: every
# tool "latest", node its major line, agy and sandcastle with their options.
lbox=$tmp/lbox
mkdir -p "$lbox"
cp -R images/box/. "$lbox/"
rm -rf "$lbox/mise.lock" "$lbox/.mise"
{
  echo '[tools]'
  while IFS=$'\t' read -r key _; do
    case $key in
      node) echo 'node = "24"' ;;
      github:google-antigravity/antigravity-cli) echo "\"$key\" = { version = \"latest\", rename_exe = \"agy\" }" ;;
      github:moyn-dev/sandcastle-incus) echo "\"$key\" = { version = \"latest\", matching = \"sandcastle\" }" ;;
      *) echo "\"$key\" = \"latest\"" ;;
    esac
  done < images/box/tool-commands.tsv
} > "$lbox/mise.toml"
cp "$lbox/tool-commands.tsv" "$tmp/tool-commands.tsv"

# mise: latest prints a tool's newest release from a table (node@24 is 24.30.0, any other tool 1.0.0); lock writes
# mise.lock beside config.toml with every platform, and an npm tool's dependency lock under locks/; install writes,
# for every tool of the lock, installs/<dir>/<version>/bin/<command>, a script that prints its version, plus what a
# real install leaves that a bundle must not carry: downloads/, shims/ linked to mise by its absolute path, and an
# npm store recorded by absolute path. FAKE_LEAK writes the data directory into a file, FAKE_TOKEN the GITHUB_TOKEN,
# FAKE_WRONG=<command> makes that command print another version, FAKE_NO_PLATFORM=<tool>:<platform> leaves that
# download out of the lock. The build runs mise in an empty environment, so the fake reads its switches from
# $tmp/fake.env.
cat > "$tmp/bin/mise" <<'SH'
#!/usr/bin/env bash
fake=FAKEDIR
# shellcheck disable=SC1091 # written by the cases below
[ ! -f "$fake/fake.env" ] || . "$fake/fake.env"
echo "mise $* versions-host=${MISE_USE_VERSIONS_HOST:-} locked=${MISE_LOCKED:-} token=${GITHUB_TOKEN:+set}" >> "$fake/calls"
case $1 in
  --version) echo "2026.1.1 linux-x64 (2026-01-01)" ;;
  latest)
    case $2 in
      claude) echo 2.1.400 ;; codex) echo 0.180.0 ;; npm:t3) echo 0.1.20 ;; node@24) echo 24.30.0 ;;
      github:google-antigravity/antigravity-cli) echo 1.6.0 ;; *@*) exit 1 ;; *) echo 1.0.0 ;;
    esac ;;
  lock)
    [ "$*" = "lock --global --platform linux-x64,linux-arm64,macos-arm64" ] || exit 2
    python3 - "$MISE_CONFIG_DIR" <<'PY'
import os, sys, tomllib
cfg = sys.argv[1]
skip = os.environ.get("FAKE_NO_PLATFORM", "")
out = ["lockfile_version = 4", ""]
for key, pin in tomllib.load(open(cfg + "/config.toml", "rb"))["tools"].items():
    v = pin["version"] if isinstance(pin, dict) else pin
    out += [f'[[tools."{key}"]]', f'version = "{v}"', f'backend = "{key}"']
    if key.startswith("npm:"):
        path = f"locks/{key.replace(':', '-')}/{v}"
        os.makedirs(os.path.join(cfg, path))
        open(os.path.join(cfg, path, "package.json"), "w").write("{}\n")
        open(os.path.join(cfg, path, "aube-lock.yaml"), "w").write("lockfileVersion: 1\n")
        out += [f'aube = {{ path = "{path}", digest = "sha256:00" }}', ""]
        continue
    out.append("")
    for platform in ("linux-arm64", "linux-x64", "macos-arm64"):
        if skip == f"{key}:{platform}":
            continue
        out += [f'[tools."{key}"."platforms.{platform}"]', 'checksum = "sha256:00"', f'url = "https://example.com/{key}/{v}/{platform}"', ""]
open(cfg + "/mise.lock", "w").write("\n".join(out))
PY
    ;;
  install)
    python3 - "$MISE_CONFIG_DIR/mise.lock" "$MISE_DATA_DIR" "$fake/tool-commands.tsv" <<'PY'
import os, re, sys, tomllib
lock, data, tsv = sys.argv[1:4]
commands = dict((line.split("\t")[0], line.split("\t")[1].split()[0]) for line in open(tsv) if line.strip())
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
# curl: 1Password's update endpoint, which names its newest CLI.
cat > "$tmp/bin/curl" <<'SH'
#!/usr/bin/env bash
echo "curl $*" >> "$CALLS"
[ "${*: -1}" = https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N ] || exit 22
echo '{"version":"2.44.0","url":"https://app-updates.agilebits.com/download/CLI2"}'
SH
chmod +x "$tmp/bin/curl"
# fake <VAR=value...>   the switches of the next build; none without arguments
fake() { : > "$tmp/fake.env"; [ $# -eq 0 ] || printf 'export %s\n' "$@" > "$tmp/fake.env"; }
export PATH=$tmp/bin:$PATH
run() { "$@" 2>&1; }

# Without a lock: images/box has none now, so lock-check checks the smoke commands alone, and says so.
check "a box without a lock gets its smoke commands checked, and is told so" "has no mise.lock, so only the smoke commands were checked" run "$bt" lock-check --box "$lbox"
new_box() { box=$(mktemp -d "$tmp/box.XXXXXX"); cp -R "$lbox/." "$box/"; }
new_box
echo 'ripgrep = "latest"' >> "$box/mise.toml"
check "a tool without a smoke command is refused" "ripgrep has no smoke command" run "$bt" lock-check --box "$box"

# The pins digest: sha256 over <path> NUL <size> NUL <bytes> of mise.toml, mise.lock and .mise/, those that exist.
exact "the pins digest is stable" "$("$bt" pins-digest --box "$lbox")" "$bt" pins-digest --box "$lbox"
exact "without a lock it covers mise.toml alone" "sha256:$({ printf 'mise.toml\0%s\0' "$(wc -c < "$lbox/mise.toml")"; cat "$lbox/mise.toml"; } | sha256sum | cut -d' ' -f1)" "$bt" pins-digest --box "$lbox"
new_box
mkdir -p "$box/.mise/locks" && echo x > "$box/.mise/locks/x" && echo '# lock' > "$box/mise.lock"
if [ "$("$bt" pins-digest --box "$box")" != "$("$bt" pins-digest --box "$lbox")" ]; then
  echo "ok   a mise.lock or a file under .mise/ is part of the pins digest when it exists"
else
  echo "FAIL a mise.lock and .mise/ do not change the pins digest"
  bad=1
fi

# Build: the latest releases, resolved now and locked in the build's own config; a clean home; the payload without
# caches, shims or the builder's paths.
arch=$(case $(uname -m) in x86_64) echo amd64 ;; aarch64) echo arm64 ;; esac)
rel=v0.0.0-test.1
name=sandcastle-tools-$rel-linux-$arch
: > "$CALLS"
fake
out=$(run env GITHUB_TOKEN=ghs_ratelimit574 "$bt" build --release "$rel" --out "$tmp/b1" --box "$lbox")
check "build writes the payload and the manifest" "build: $tmp/b1/$name.tar.zst" echo "$out"
check "build says which release each tool resolved to" "build: node 24 is 24.30.0" echo "$out"
check "build checks the lock it made" "lock-check: every tool is locked for linux-x64 linux-arm64 macos-arm64 and has a smoke command" echo "$out"
check "build asks mise for the latest release, with its versions host off" "mise latest claude versions-host=false" cat "$CALLS"
check "and a spec's newest release inside it" "mise latest node@24 versions-host=false" cat "$CALLS"
check "with the build's GITHUB_TOKEN, for GitHub's rate limit" "mise latest codex versions-host=false locked= token=set" cat "$CALLS"
check "1Password's CLI from 1Password's update endpoint" "curl -fsS https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N" cat "$CALLS"
exact "which mise is not asked about" "0" grep -c "mise latest aqua:1password/cli" "$CALLS"
check "build locks the resolved tools for the three platforms" "mise lock --global --platform linux-x64,linux-arm64,macos-arm64" cat "$CALLS"
check "build installs with that lock, in a new home" "mise install --quiet versions-host= locked=1" cat "$CALLS"
m=$tmp/b1/$name.json
check "the manifest names the release and the architecture" "\"$rel\" \"$arch\"" jq -r '"\"" + .release + "\" \"" + .linux_arch + "\""' "$m"
check "the manifest names the box's tools" "$("$bt" pins-digest --box "$lbox")" jq -r .pins_digest "$m"
exact "the manifest lists node at the release resolved" "24.30.0" jq -r '.tools[] | select(.name == "node") | .version' "$m"
exact "and claude" "2.1.400" jq -r '.tools[] | select(.name == "claude") | .version' "$m"
exact "and T3" "0.1.20" jq -r '.tools[] | select(.name == "npm:t3") | .version' "$m"
exact "and agy" "1.6.0" jq -r '.tools[] | select(.name == "github:google-antigravity/antigravity-cli") | .version' "$m"
exact "and 1Password's CLI, from its endpoint" "2.44.0" jq -r '.tools[] | select(.name == "aqua:1password/cli") | .version' "$m"
check "the manifest lists the mise that built it" "2026.1.1" jq -r '.tools[] | select(.name == "mise") | .version' "$m"
list=$(zstd -q -dc "$tmp/b1/$name.tar.zst" | tar -tv)
exact "the payload holds no downloads" "0" grep -c '/downloads' <<<"$list"
exact "the payload holds no shims" "0" grep -c '/shims' <<<"$list"
check "the payload holds T3's runtime, which the npm launcher would download" "sandcastle-tools/t3/runtime/versions/0.1.20/.install-complete" echo "$list"
exact "and none of T3's state" "0" grep -c 'state.sqlite' <<<"$list"
check "the payload holds the mise that built it" "sandcastle-tools/bin/mise" echo "$list"
check "the payload holds its own lock" "sandcastle-tools/config/mise/mise.lock" echo "$list"
check "and the npm dependency lock beside it" "sandcastle-tools/config/mise/locks/npm-t3/0.1.20/aube-lock.yaml" echo "$list"
pcfg=$(zstd -q -dc "$tmp/b1/$name.tar.zst" | tar -xO sandcastle-tools/config/mise/config.toml)
check "the payload's config names each tool at its exact version" '"claude" = "2.1.400"' echo "$pcfg"
check "and keeps a tool's options" '"github:google-antigravity/antigravity-cli" = { version = "1.6.0", rename_exe = "agy" }' echo "$pcfg"
check "and matching too" '"github:moyn-dev/sandcastle-incus" = { version = "1.0.0", matching = "sandcastle" }' echo "$pcfg"
exact "and no spec" "0" grep -c '"latest"' <<<"$pcfg"
check "the npm store is recorded relative to its node_modules" '"virtualStoreDir": ".mise"' sh -c "zstd -q -dc '$tmp/b1/$name.tar.zst' | tar -xO --wildcards '*/.modules.yaml'"
check "the npm store's state records the mtime tar gives its lock" '"mtime_secs":0,"mtime_nanos":0' sh -c "zstd -q -dc '$tmp/b1/$name.tar.zst' | tar -xO --wildcards '*/.mise-state/state.json'"
exact "the payload's files belong to nobody in particular" "0" sh -c "grep -vc ' 0/0 ' <<'EOF'
$list
EOF"
# The generated lock, checked as lock-check checks any: a directory with config.toml and mise.lock.
lockdir=$tmp/lockdir
mkdir -p "$lockdir"
zstd -q -dc "$tmp/b1/$name.tar.zst" | tar -x -C "$lockdir" --strip-components=3 sandcastle-tools/config/mise
check "lock-check passes the generated lock" "every tool is locked for linux-x64 linux-arm64 macos-arm64" run "$bt" lock-check --box "$lockdir"
sed -i 's/^"claude" = "2.1.400"/"claude" = "2.1.401"/' "$lockdir/config.toml"
check "a tool locked at another version than its config's is refused" "claude wants 2.1.401 but is locked at 2.1.400" run "$bt" lock-check --box "$lockdir"
rm -rf "$lockdir/locks"
check "an npm tool without its dependency lock is refused" "npm:t3 has no dependency lock" run "$bt" lock-check --box "$lockdir"
run "$bt" build --release "$rel" --out "$tmp/b2" --box "$lbox" >/dev/null
exact "the same releases build the same bytes" "$(jq -r .sha256 "$m")" jq -r .sha256 "$tmp/b2/$name.json"
fake FAKE_NO_PLATFORM=claude:linux-arm64
out=$(run "$bt" build --release "$rel" --out "$tmp/noplat" --box "$lbox"; echo "rc=$?")
fake
check "a generated lock without a platform's download is refused" "claude has no locked linux-arm64 download" echo "$out"
exact "and fails" "rc=1" tail -1 <<<"$out"
exact "and leaves nothing behind" "0" sh -c "ls '$tmp/noplat' 2>/dev/null | wc -l"
check "build refuses to write over a bundle" "holds $name already" run "$bt" build --release "$rel" --out "$tmp/b1" --box "$lbox"
check "build refuses a release that is no version" "the release 'latest' is no v<major>" run "$bt" build --release latest --out "$tmp/b3" --box "$lbox"
fake FAKE_LEAK=1
check "build refuses a payload that names the builder's directory" "the payload names the builder's directory" run "$bt" build --release "$rel" --out "$tmp/leak" --box "$lbox"
fake
exact "and leaves nothing behind" "0" sh -c "ls '$tmp/leak' 2>/dev/null | wc -l"
fake FAKE_TOKEN=1
check "build refuses a payload that holds its token" "the payload holds the build's GITHUB_TOKEN" run env GITHUB_TOKEN=ghs_secret472 "$bt" build --release "$rel" --out "$tmp/tok" --box "$lbox"
fake
exact "and leaves nothing behind" "0" sh -c "ls '$tmp/tok' 2>/dev/null | wc -l"

# Sign and verify.
ssh-keygen -q -t ed25519 -N '' -C test -f "$tmp/key"
ssh-keygen -q -t ed25519 -N '' -C other -f "$tmp/other"
echo "tool-bundle@sandcastle namespaces=\"sandcastle-tool-bundle\" $(cat "$tmp/key.pub")" > "$tmp/signers"
echo "tool-bundle@sandcastle namespaces=\"sandcastle-tool-bundle\" $(cat "$tmp/other.pub")" > "$tmp/other-signers"
check "an unsigned bundle is refused" "is not signed" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/signers"
check "sign writes the signature" "sign: $tmp/b1/$name.json.sig" run "$bt" sign "$tmp/b1" --key "$tmp/key"
check "a signed bundle verifies" "verify: $name, signed" run "$bt" verify "$tmp/b1" --allowed-signers "$tmp/signers" --release "$rel" --arch "$arch" --pins-digest "$("$bt" pins-digest --box "$lbox")"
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
forbidden "a payload without a pinned tool is refused" "codex 0.180.0: not installed in the payload" 'rm -rf data/installs/codex'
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
"$bt" build --release "$rel" --out "$tmp/d" --box "$lbox" >/dev/null 2>&1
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
check "smoke runs T3 offline at its version" "ok   t3 --version: t3 0.1.20" echo "$out"
check "smoke runs agy" "ok   agy --version: agy 1.6.0" echo "$out"
check "smoke runs the box's sandcastle" "ok   sandcastle version" echo "$out"
check "smoke runs the mise of the bundle" "ok   mise --version: 2026.1.1" echo "$out"
check "smoke passes every tool's command" "every tool's command answers with its version, offline" echo "$out"
check "smoke runs mise offline" "MISE_OFFLINE" sh -c "grep -c reshim '$CALLS' >/dev/null && grep -n MISE_OFFLINE '$bt' | sed -n 1p"
out=$(run "$bt" smoke "$tmp/d"; echo "rc=$?")
check "smoke fails a command at another version" "FAIL claude --version: want 2.1.400, got claude 9.9.9" echo "$out"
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
