#!/usr/bin/env bash
# images/box/install-bundle.sh in a home made for the test, offline: payloads in the bundle's format, built here,
# whose mise is a script, as a Box receives and installs them. Each case says what the login user sees.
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
for tool in zstd jq flock sha256sum base64; do
  command -v "$tool" >/dev/null || { echo "skip: $tool not found"; exit 0; }
done
tmp=$(mktemp -d)
trap 'chmod -R u+w "$tmp" 2>/dev/null; rm -rf "$tmp"' EXIT
arch=$(case $(uname -m) in x86_64) echo amd64 ;; aarch64) echo arm64 ;; esac)
other=$([ "$arch" = amd64 ] && echo arm64 || echo amd64)

# The mise of a test payload. Under its own name it reshims, lists and prints its version; under a shim's name it
# runs that command from the shared installs (mise's shared_install_dirs: the environment's, else the home's
# conf.d file) or its own data directory.
cat > "$tmp/fake-mise" <<'SH'
#!/usr/bin/env bash
self=${0##*/}
shared=${MISE_SHARED_INSTALL_DIRS:-$(sed -n 's/^shared_install_dirs = \["\(.*\)"\]$/\1/p' "$HOME/.config/mise/conf.d/sandcastle-tools.toml" 2>/dev/null)}
data=${MISE_DATA_DIR:-$HOME/.local/share/mise}
if [ "$self" != mise ]; then
  for b in "$shared"/*/*/bin/"$self" "$data"/installs/*/*/bin/"$self"; do [ -x "$b" ] && exec "$b" "$@"; done
  echo "mise: no $self" >&2; exit 127
fi
case "$1" in
  --version) echo "2026.1.1 linux-x64 (2026-01-01)" ;;
  reshim)
    mkdir -p "$data/shims"
    find "$data/shims" -mindepth 1 -delete
    for b in "$shared"/*/*/bin/* "$data"/installs/*/*/bin/*; do [ ! -e "$b" ] || ln -sf "$0" "$data/shims/${b##*/}"; done ;;
  ls) cat "$shared/../missing" 2>/dev/null || true ;;
esac
SH
chmod +x "$tmp/fake-mise"

# The versions of a test payload, by tool-commands.tsv key; claude's is CLAUDE. Not images/box's: its mise.toml names
# "latest", and a bundle's config carries exact versions.
version_of() { echo "1.$(cksum <<<"$1" | cut -c1-4).0"; }

# payload <release> [VAR=value...]: a bundle in $tmp/out/<release>/, the payload and its manifest, for this machine's
# architecture. CLAUDE=<version> names another Claude Code; WRONG=<command> makes it print another version; EXTRA=1
# adds a command; OUTSIDE=1 adds a path outside sandcastle-tools/; MISSING=1 makes mise report a tool missing;
# ARCH=<arch> names another architecture in the manifest.
payload() {
  local rel=$1 CLAUDE=2.1.336 WRONG='' EXTRA='' OUTSIDE='' MISSING='' ARCH=$arch
  shift
  local kv
  for kv in "$@"; do local "${kv?}"; done
  local out=$tmp/out/$rel st root key cmd version name dir
  rm -rf "$out" && mkdir -p "$out"
  st=$(mktemp -d "$tmp/stage.XXXXXX")
  root=$st/sandcastle-tools
  mkdir -p "$root/bin" "$root/config/mise/locks/npm-t3" "$root/data/installs" "$root/t3/runtime/versions/0.1.13"
  cp "$tmp/fake-mise" "$root/bin/mise"
  # The release is in the bytes, so two releases never share a digest.
  echo "# $rel" > "$root/config/mise/mise.lock"
  echo "$rel" > "$root/config/mise/locks/npm-t3/package.json"
  : > "$root/t3/runtime/versions/0.1.13/.install-complete"
  echo '[tools]' > "$root/config/mise/config.toml"
  [ -z "$MISSING" ] || echo "claude 2.1.336 (missing)" > "$root/data/missing"
  local tools='[]'
  while IFS=$'\t' read -r key cmd; do
    name=${cmd%% *}
    version=$(version_of "$key")
    [ "$key" != claude ] || version=$CLAUDE
    echo "\"$key\" = \"$version\"" >> "$root/config/mise/config.toml"
    dir=$root/data/installs/${key//[:\/]/-}/$version/bin
    mkdir -p "$dir"
    printf '#!/bin/sh\necho "%s %s"\n' "$name" "$([ "$WRONG" = "$name" ] && echo 9.9.9 || echo "$version")" > "$dir/$name"
    chmod +x "$dir/$name"
    tools=$(jq -c --arg n "$key" --arg v "$version" '. + [{name: $n, version: $v}]' <<<"$tools")
  done < images/box/tool-commands.tsv
  if [ -n "$EXTRA" ]; then
    mkdir -p "$root/data/installs/claude/$CLAUDE/bin"
    printf '#!/bin/sh\necho extra\n' > "$root/data/installs/claude/$CLAUDE/bin/claude-extra"
    chmod +x "$root/data/installs/claude/$CLAUDE/bin/claude-extra"
  fi
  tools=$(jq -c '. + [{name: "mise", version: "2026.1.1"}]' <<<"$tools")
  [ -z "$OUTSIDE" ] || echo x > "$st/elsewhere"
  name=sandcastle-tools-$rel-linux-$ARCH
  local top=(sandcastle-tools)
  [ -z "$OUTSIDE" ] || top+=(elsewhere)
  tar --sort=name --mtime=@0 --owner=0 --group=0 -C "$st" -cf - "${top[@]}" | zstd -q -o "$out/$name.tar.zst"
  jq -n --arg rel "$rel" --arg arch "$ARCH" --argjson tools "$tools" --arg uri "$name.tar.zst" \
    --argjson size "$(wc -c < "$out/$name.tar.zst")" --arg sha "$(sha256sum < "$out/$name.tar.zst" | cut -d' ' -f1)" \
    '{schema: "sandcastle.tool-bundle/v1", release: $rel, linux_arch: $arch, pins_digest: "sha256:0", tools: $tools,
      format: "tar+zstd", artifact_uri: $uri, size: $size, sha256: $sha}' > "$out/$name.json"
  rm -rf "$st"
  echo "$out/$name"
}

# The Box: a home with box/ where a Launch sends it, and a systemctl that plays the user's T3 unit and its keeper.
# With $HOME/t3-active the unit runs; its stop notes which release current named at that moment. With
# $HOME/keeper-active the keeper kitchen-t3-keep.target upholds the unit: a stop of the unit alone starts it again.
# fresh_box makes a new one: a Box that never had a bundle.
h=$tmp/home
fresh_box() {
  chmod -R u+w "$h" 2>/dev/null; rm -rf "$h"
  mkdir -p "$h/.kitchen-setup" "$h/stub" "$h/run"
  cp -r images/box "$h/.kitchen-setup/box"
  cat > "$h/stub/systemctl" <<'SH'
#!/usr/bin/env bash
echo "systemctl $*" >> "$HOME/calls"
case "$*" in
  "--user -q is-active kitchen-t3.service") [ -e "$HOME/t3-active" ] ;;
  "--user stop kitchen-t3-keep.target kitchen-t3.service")
    echo "stopped T3 at $(readlink "$HOME/.local/share/sandcastle-tools/current")" >> "$HOME/calls"; rm -f "$HOME/t3-active" "$HOME/keeper-active" ;;
  "--user stop kitchen-t3.service")
    echo "stopped T3 at $(readlink "$HOME/.local/share/sandcastle-tools/current")" >> "$HOME/calls"
    [ -e "$HOME/keeper-active" ] || rm -f "$HOME/t3-active" ;;
esac
SH
  chmod +x "$h/stub/systemctl"
  # The network is out of reach: curl and wget fail and note that they were called.
  # shellcheck disable=SC2016 # the stub expands them
  for c in curl wget; do printf '#!/bin/sh\necho "%s $*" >> "$HOME/network"\nexit 7\n' "$c" > "$h/stub/$c"; chmod +x "$h/stub/$c"; done
}
fresh_box
# env -i: no XDG_RUNTIME_DIR or DBUS_SESSION_BUS_ADDRESS, so nothing reaches the systemd of the computer the test runs
# on; the stub systemctl is first on PATH, and the test stops unless it is the one a Box script finds.
on_box() { (cd "$h" && env -i HOME="$h" USER=tester PATH="$h/stub:$h/.local/bin:$h/.local/share/mise/shims:/usr/bin:/bin" "$@"); }
[ "$(on_box bash -c 'command -v systemctl')" = "$h/stub/systemctl" ] || { echo "FAIL the stub systemctl is not first on PATH"; exit 1; }
ib() { on_box bash "$h/.kitchen-setup/box/install-bundle.sh" "$@"; }
manifest=$h/.kitchen-setup/tool-bundle/manifest.json
send() { # send <bundle> [<payload file>]: what the Kitchen sends, the manifest and the payload
  ib receive "$(base64 -w0 "$1.json")" --payload < "${2:-$1.tar.zst}"
}
install() { ib install "$manifest" 2>&1; echo "rc=$?"; }
sha_of() { jq -r .sha256 "$1.json"; }
tools_root=$h/.local/share/sandcastle-tools
# shellcheck disable=SC2329 # check calls it
in_home() { on_box "$@" 2>&1; }

a=$(payload v1.0.0)
check "a manifest alone, with no payload sent, is no install" "the tool bundle v1.0.0 (linux-$arch, sha256 $(sha_of "$a" | cut -c1-12)) is not on this Box and was not sent" \
  bash -c "$(declare -f ib on_box); h='$h'; ib receive \"\$(base64 -w0 '$a.json')\" && ib install '$manifest'"
check "and it fails" "rc=1" install
exact "and leaves no release" "absent" ib state "$(sha_of "$a")"
head -c 1000 "$a.tar.zst" > "$tmp/truncated"
check "a payload that broke off in transit is refused, by its release" "the tool bundle v1.0.0 (linux-$arch, sha256 $(sha_of "$a" | cut -c1-12)) arrived as 1000 bytes" send "$a" "$tmp/truncated"
exact "and nothing of it is kept" "0" sh -c "ls -A '$tools_root/incoming' | wc -l"
cp "$a.tar.zst" "$tmp/tampered"
printf 'X' | dd of="$tmp/tampered" bs=1 seek=500 conv=notrunc status=none
check "a payload whose bytes changed in transit is refused" "arrived with sha256 $(sha256sum < "$tmp/tampered" | cut -d' ' -f1): the bytes changed in transit" send "$a" "$tmp/tampered"
exact "and nothing of it is kept" "0" sh -c "ls -A '$tools_root/incoming' | wc -l"
exact "a Box without a bundle holds none" "tool-bundle:arch$arch" ib probe

# A bundle that fails its own check installs nothing: the Box keeps the tools it had, and box.sh installs them by
# mise. They run before T3 starts, as a first bundle does (a Box whose T3 serves gets none, below).
b=$(payload v0.9.0 CLAUDE=2.2.0 WRONG=claude)
send "$b" >/dev/null
failed=$(install)
check "a bundle whose command answers with another version is refused, by name" "!! claude --version: want 2.2.0, got claude 9.9.9" echo "$failed"
check "the refusal names the release" "install-bundle: the tool bundle v0.9.0 (linux-$arch, sha256 $(sha_of "$b" | cut -c1-12)): a pinned command does not answer with its version" echo "$failed"
check "and exits 1" "rc=1" echo "$failed"
exact "and leaves no current bundle" "0" sh -c "ls -A '$tools_root' | grep -c -x current"
exact "nor any release directory" "0" sh -c "ls -d '$tools_root'/releases/*/ 2>/dev/null | wc -l"
exact "nor a config the login user's mise reads" "0" sh -c "ls '$h/.config/mise/config.toml' 2>/dev/null | wc -l"
exact "nothing stopped T3" "0" sh -c "cat '$h/calls' 2>/dev/null | grep -c stop"
m=$(payload v0.9.1 MISSING=1)
send "$m" >/dev/null
check "a bundle in which mise finds a tool missing is refused" "lacks what it pins: claude 2.1.336 (missing)" install
o=$(payload v0.9.2 OUTSIDE=1)
send "$o" >/dev/null
check "a payload with paths outside sandcastle-tools/ is refused" "holds paths outside sandcastle-tools/" install
w=$(payload v0.9.3 ARCH="$other")
send "$w" >/dev/null
check "a bundle for another architecture is refused before it is unpacked" "is for linux-$other, this Box is linux-$arch. The installed tools stay" install
c=$(payload v0.9.4)
send "$c" >/dev/null
printf 'X' | dd of="$tools_root/incoming/$(sha_of "$c").tar.zst" bs=1 seek=500 conv=notrunc status=none
check "a payload that changed on the Box after it arrived is refused before it is unpacked" "is no longer the bytes that arrived; it is removed" install
exact "and removed" "absent" ib state "$(sha_of "$c")"
rm -f "$h/t3-active" "$h/calls"

# The first bundle: what a person or a repository put in the home stays.
mkdir -p "$h/.local/share/mise/installs/ripgrep/14.1.1/bin" "$h/.config/mise/conf.d"
printf '#!/bin/sh\necho "rg 14.1.1"\n' > "$h/.local/share/mise/installs/ripgrep/14.1.1/bin/rg"
chmod +x "$h/.local/share/mise/installs/ripgrep/14.1.1/bin/rg"
echo '[tools]' > "$h/.config/mise/conf.d/mine.toml"
a=$(payload v1.0.0 EXTRA=1)
check "the payload that arrives whole is kept" "tool-bundle: received the tool bundle v1.0.0" send "$a"
exact "as received" "received" ib state "$(sha_of "$a")"
touch "$h/t3-active" "$h/keeper-active"
exact "a Box without a bundle whose T3 serves says so in the probe, so the Kitchen sends none" "tool-bundle:arch${arch}tool-bundle:t3serves" ib probe
serving=$(install)
check "a first bundle on a Box whose T3 serves is not installed" "tool-bundle: T3 serves on this Box, so the tool bundle v1.0.0 (linux-$arch, sha256 $(sha_of "$a" | cut -c1-12)) is not installed: it would stop T3 and every agent session; the tools move by mise" echo "$serving"
check "and exits 10" "rc=10" echo "$serving"
exact "and T3 was not stopped" "0" sh -c "grep -c 'stopped T3' '$h/calls' || true"
exact "and T3 still serves" "1" sh -c "ls '$h' | grep -c -x t3-active"
exact "and the payload sent for it is not kept" "absent" ib state "$(sha_of "$a")"
rm -f "$h/t3-active" "$h/keeper-active"
send "$a" >/dev/null
first=$(install)
check "the first install on a Box without a running T3 installs it for the login user" "the tool bundle v1.0.0 (linux-$arch, sha256 $(sha_of "$a" | cut -c1-12)) for tester: claude 2.1.336, codex $(version_of codex)" echo "$first"
check "and exits 0" "rc=0" echo "$first"
exact "and stopped no T3" "0" sh -c "grep -c 'stopped T3' '$h/calls' || true"
exact "it is current" "current" ib state "$(sha_of "$a")"
exact "and the probe names it current, so the Kitchen sends no bundle again" "tool-bundle:arch${arch}tool-bundle:current$(sha_of "$a")" ib probe
while IFS=$'\t' read -r key cmd; do
  want=$(jq -r --arg k "$key" '.tools[] | select(.name == $k) | .version' "$a.json")
  # shellcheck disable=SC2086 # the command is meant to split
  check "the login user's $cmd answers with the bundle's version" "${cmd%% *} $want" in_home $cmd
done < images/box/tool-commands.tsv
check "mise is the bundle's" "2026.1.1" in_home mise --version
check "a command the bundle adds gets its shim" "extra" in_home claude-extra
exact "the home's mise is a link through current" "$tools_root/current/bin/mise" readlink "$h/.local/bin/mise"
check "mise reads the bundle's installs from current" "shared_install_dirs = [\"$tools_root/current/data/installs\"]" cat "$h/.config/mise/conf.d/sandcastle-tools.toml"
exact "the home's versions are the bundle's, the Box's starting versions" "" diff "$tools_root/current/config/mise/config.toml" "$h/.config/mise/config.toml"
exact "and so is its lock" "" diff "$tools_root/current/config/mise/mise.lock" "$h/.config/mise/mise.lock"
exact "with the npm dependency locks beside it" "" diff -r "$tools_root/current/config/mise/locks" "$h/.config/mise/locks"
exact "T3's runtime is linked, so t3 downloads nothing" "$tools_root/current/t3/runtime/versions/0.1.13" readlink "$h/.t3/runtime/versions/0.1.13"
exact "the release cannot be written" "0" sh -c "find '$tools_root/releases' -mindepth 1 -maxdepth 1 -type d -perm -u+w | wc -l"
exact "the payload is gone once installed" "0" sh -c "ls -A '$tools_root/incoming' | wc -l"
check "the user's own tool stays" "rg 14.1.1" in_home "$h/.local/share/mise/installs/ripgrep/14.1.1/bin/rg"
exact "and their own mise file" "[tools]" cat "$h/.config/mise/conf.d/mine.toml"
exact "no installer reached for the network" "0" sh -c "cat '$h/network' 2>/dev/null | wc -l"
rm -f "$h/calls"

# A Box with a bundle keeps it: from now on mise moves each tool at every Launch, and box.sh writes config.toml.
touch "$h/t3-active" "$h/keeper-active"
again=$(install)
check "the same bundle again changes nothing and says so" "tool-bundle: this Box has the tool bundle $(sha_of "$a" | cut -c1-12) already; its tools move by mise at every Launch" echo "$again"
check "and exits 10" "rc=10" echo "$again"
echo '"claude" = "2.9.0"' > "$tmp/box-chose"
cp "$tmp/box-chose" "$h/.config/mise/config.toml"
before=$(cd "$tools_root" && find releases current -printf '%p %y %s %T@ %l\n' | sort | sha256sum | cut -d' ' -f1)
u=$(payload v2.0.0 CLAUDE=2.3.0)
send "$u" >/dev/null
newer=$(install)
check "a newer bundle on a Box with one is not installed" "tool-bundle: this Box has the tool bundle $(sha_of "$a" | cut -c1-12) already; its tools move by mise at every Launch" echo "$newer"
check "and exits 10" "rc=10" echo "$newer"
exact "nothing stops T3" "0" sh -c "cat '$h/calls' 2>/dev/null | grep -c stop"
exact "T3 still runs" "2" sh -c "ls '$h' | grep -c -e t3-active -e keeper-active"
exact "config.toml keeps the versions box.sh chose" "" diff "$tmp/box-chose" "$h/.config/mise/config.toml"
exact "current still names the first bundle" "current" ib state "$(sha_of "$a")"
exact "and its payload is not kept" "absent" ib state "$(sha_of "$u")"
exact "the bundle's directory is as it was" "$before" sh -c "cd '$tools_root' && find releases current -printf '%p %y %s %T@ %l\n' | sort | sha256sum | cut -d' ' -f1"
check "the login user's claude is the first bundle's" "claude 2.1.336" in_home claude --version
rm -f "$h/t3-active" "$h/keeper-active"

# An edit inside the installed release is drift, which the probe reports; the Box keeps it anyway.
cur=$(readlink -f "$tools_root/current")
chmod u+w "$cur/data/installs/claude/2.1.336/bin" "$cur/data/installs/claude/2.1.336/bin/claude"
printf '#!/bin/sh\necho "claude edited"\n' > "$cur/data/installs/claude/2.1.336/bin/claude"
exact "an edit inside the installed release is drift" "drifted" ib state "$(sha_of "$a")"
exact "the probe still names it current: the Box keeps it, and the Kitchen sends no bundle" "tool-bundle:arch${arch}tool-bundle:current$(sha_of "$a")" ib probe
check "a Box with a drifted bundle is not installed again" "rc=10" install

# An interrupted run: a release directory without its stamp, a link never renamed into place.
mkdir -p "$tools_root/releases/$(sha_of "$u").123"
ln -sfn /nowhere "$tools_root/current.new"
check "the next install leaves the Box's bundle" "rc=10" install
exact "and removes the unstamped directory and the stray link" "0" sh -c "ls -d '$tools_root/releases/$(sha_of "$u").123' '$tools_root/current.new' 2>/dev/null | wc -l"

# Two installs at once on a Box without a bundle take turns: the lock, then the first one's work.
fresh_box
d=$(payload v3.0.0 CLAUDE=3.0.0)
send "$d" >/dev/null
(install > "$tmp/c1") & (install > "$tmp/c2") & wait
exact "two installs at once: one installs, one finds a bundle" "rc=0rc=10" sh -c "cat '$tmp/c1' '$tmp/c2' | grep -o 'rc=[0-9]*' | sort | tr -d '\n'"
exact "with one directory for the release" "1" sh -c "ls -d '$tools_root'/releases/$(sha_of "$d").*/ | wc -l"
check "and the new tools" "claude 3.0.0" in_home claude --version

# A T3 runtime T3 downloaded itself stays.
fresh_box
mkdir -p "$h/.t3/runtime/versions/0.1.13"
send "$d" >/dev/null
check "a Box whose T3 downloaded its own runtime installs the bundle" "rc=0" install
exact "and its runtime directory is left alone" "0" sh -c "ls -l '$h/.t3/runtime/versions' | grep -c -- '->'"
exact "no install reached for the network" "0" sh -c "cat '$h/network' 2>/dev/null | wc -l"

exit $bad
