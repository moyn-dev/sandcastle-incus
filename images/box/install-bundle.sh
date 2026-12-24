#!/usr/bin/env bash
# The Box's side of the tool bundle (issues 472 and 574, README.md "The tool bundle on a Box"): it takes the payload
# the Kitchen streams, checks it against the manifest, and installs it for the login user, offline, on a Box that has
# no bundle yet. That bundle is the Box's starting tools; from then on box.sh moves each tool by mise at every Launch,
# and no later bundle is installed. Runs as the login user; reaches no network.
#   install-bundle.sh probe                     "tool-bundle: arch <amd64|arm64>"; on a Box with a bundle (a current
#                                               link) "tool-bundle: current <sha256>", which no later bundle replaces,
#                                               so the Kitchen sends none; else "tool-bundle: holds <sha256>" for each
#                                               staged bundle that is intact
#   install-bundle.sh receive <manifest-base64> [--payload]
#                                               writes the manifest to ~/.kitchen-setup/tool-bundle/manifest.json;
#                                               with --payload stdin is the payload, kept only when its size and
#                                               sha256 are the manifest's
#   install-bundle.sh install <manifest>        on a Box without a bundle (no current link): installs the
#                                               manifest's bundle, switches to it and writes the home's config.toml
#                                               and mise.lock from it. Exit 0 when it installed it. On a Box with a
#                                               bundle (any digest) it prints "tool-bundle: this Box has the tool
#                                               bundle <sha256:12> already; its tools move by mise at every Launch",
#                                               changes nothing, stops nothing, and exits 10. Exit 1 when it failed:
#                                               the tools installed before stay in place
#   install-bundle.sh state <sha256>            absent, received, verified, current or drifted
#
# Under $SANDCASTLE_TOOLS_HOME (default ~/.local/share/sandcastle-tools), one directory per state:
#   incoming/<sha256>.tar.zst   received: the payload, its size and digest checked
#   releases/<sha256>.<id>/     staged: the payload's sandcastle-tools/, unpacked, read-only
#   releases/<sha256>.<id>.verified
#                               verified: every pinned command answered with its version from this directory, and
#                               the fingerprint of its files (paths, types, modes, sizes, times). A directory whose
#                               files no longer match is drifted
#   current                     switched: a link to a verified directory, made once in one rename
# The login user's tools then start from current: ~/.local/bin/mise is the bundle's mise, which reads every
# install of the bundle from current/data/installs (mise's shared_install_dirs, ~/.config/mise/conf.d/sandcastle-tools.toml)
# and makes its shims in its own ~/.local/share/mise; T3's runtime is linked into ~/.t3/runtime/versions. A
# repository's own mise tools install into ~/.local/share/mise as on any Box.
set -euo pipefail
umask 022

root=${SANDCASTLE_TOOLS_HOME:-$HOME/.local/share/sandcastle-tools}
setup=$HOME/.kitchen-setup
box=$(cd "$(dirname "$0")" && pwd)
unit=kitchen-t3.service
die() { echo "install-bundle: $*" >&2; exit 1; }

linux_arch() {
  case $(uname -m) in
    x86_64 | amd64) echo amd64 ;;
    aarch64 | arm64) echo arm64 ;;
    *) echo "unknown-$(uname -m)" ;;
  esac
}
sha256_of() { sha256sum < "$1" | cut -d' ' -f1; }
size_of() { wc -c < "$1" | tr -d ' '; }

# fingerprint <dir>: every entry by path, type and mode, and of a file or link its size, time and target. A tool
# that writes into the directory, or a person who edits it, changes it; reading does not.
fingerprint() {
  (cd "$1" && find . \( -type d -printf '%P d %m\n' \) -o -printf '%P %y %m %s %T@ %l\n') | LC_ALL=C sort | sha256sum | cut -d' ' -f1
}
stamp_of() { echo "$1.verified"; }
intact() { # intact <release dir>: verified, and its files as they were then
  local stamp
  stamp=$(stamp_of "$1")
  [ -d "$1" ] && [ -f "$stamp" ] && [ "$(sed -n 's/^fingerprint //p' "$stamp")" = "$(fingerprint "$1")" ]
}
# The release directories of a digest, newest first.
releases_of() { find "$root/releases" -mindepth 1 -maxdepth 1 -type d -name "$1.*" 2>/dev/null | sort -r; }
# The directory a link names, nothing when there is no link: readlink -f names a missing path too.
link_dir() { [ -L "$1" ] && readlink -f "$1" 2>/dev/null || true; }
current_dir() { link_dir "$root/current"; }
digest_of_dir() { local b; b=$(basename "$1"); echo "${b%%.*}"; }
writable() { [ ! -e "$1" ] || chmod -R u+w "$1"; }
remove_release() { writable "$1"; rm -rf "$1" "$(stamp_of "$1")"; }

state() { # state <sha256>
  local cur d
  cur=$(current_dir)
  if [ -n "$cur" ] && [ "$(digest_of_dir "$cur")" = "$1" ]; then
    if intact "$cur"; then echo current; else echo drifted; fi
    return
  fi
  while read -r d; do
    [ -n "$d" ] || continue
    if intact "$d"; then echo verified; return; fi
  done < <(releases_of "$1")
  if [ -f "$root/incoming/$1.tar.zst" ]; then echo received; elif [ -n "$(releases_of "$1")" ]; then echo drifted; else echo absent; fi
}

probe() {
  local d cur
  echo "tool-bundle: arch $(linux_arch)"
  cur=$(current_dir)
  if [ -n "$cur" ]; then echo "tool-bundle: current $(digest_of_dir "$cur")"; return 0; fi
  # A Box whose T3 serves gets no first bundle (install), so the Kitchen sends it none.
  if t3_serves; then echo "tool-bundle: t3 serves"; return 0; fi
  [ -d "$root/releases" ] || return 0
  for d in "$root"/releases/*.verified; do
    [ -e "$d" ] || continue
    d=${d%.verified}
    if intact "$d"; then echo "tool-bundle: holds $(digest_of_dir "$d")"; fi
  done | sort -u
}

# The manifest's fields this script uses, checked: m_release, m_arch, m_sha, m_size, and the tools in m_tools.
read_manifest() {
  local m=$1
  [ -f "$m" ] || die "no manifest at $m"
  jq -e 'type == "object" and .schema == "sandcastle.tool-bundle/v1" and .format == "tar+zstd"' "$m" >/dev/null 2>&1 ||
    die "$m is no sandcastle.tool-bundle/v1 manifest of a tar+zstd payload"
  m_release=$(jq -r '.release' "$m") m_arch=$(jq -r '.linux_arch' "$m") m_sha=$(jq -r '.sha256' "$m")
  m_size=$(jq -r '.size' "$m")
  [[ $m_release =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]] || die "the manifest names no release: $m_release"
  [[ $m_sha =~ ^[0-9a-f]{64}$ ]] || die "the manifest of $m_release names no sha256"
  [[ $m_size =~ ^[0-9]+$ ]] || die "the manifest of $m_release names no size"
  m_tools=$(jq -r '.tools[] | [.name, .version] | @tsv' "$m")
  m_what="the tool bundle $m_release (linux-$m_arch, sha256 ${m_sha:0:12})"
}

receive() { # receive <manifest-base64> [--payload]
  local m=$setup/tool-bundle/manifest.json part got_size got_sha
  mkdir -p "${m%/*}"
  base64 -d <<<"$1" > "$m.new" 2>/dev/null || { rm -f "$m.new"; die "the manifest did not arrive as base64"; }
  mv "$m.new" "$m"
  read_manifest "$m"
  [ "${2:-}" = --payload ] || return 0
  mkdir -p "$root"
  exec 9>"$root.lock"
  flock -w 600 9 || die "another install holds $root.lock"
  mkdir -p "$root/incoming"
  part=$root/incoming/.$m_sha.part.$$
  # shellcheck disable=SC2064 # the path is fixed now
  trap "rm -f '$part'" EXIT
  cat > "$part"
  got_size=$(size_of "$part")
  [ "$got_size" = "$m_size" ] ||
    die "$m_what arrived as $got_size bytes, not $m_size: the transfer broke off. The installed tools stay; launching again sends it again"
  got_sha=$(sha256_of "$part")
  [ "$got_sha" = "$m_sha" ] ||
    die "$m_what arrived with sha256 $got_sha: the bytes changed in transit. The installed tools stay; launching again sends it again"
  mv "$part" "$root/incoming/$m_sha.tar.zst"
  trap - EXIT
  echo "tool-bundle: received $m_what, $got_size bytes"
}

# stage: the received payload unpacked into a new release directory, read-only, then every pinned command run from
# it in a scratch mise and T3 home, as the login user's will run them. Prints the directory. The directory is
# verified only once the stamp is written, so an interrupted stage leaves nothing that counts.
stage() {
  local payload=$root/incoming/$m_sha.tar.zst dir tmp got name want cmd out key bad=0
  [ -f "$payload" ] || die "$m_what is not on this Box and was not sent: launching again sends it"
  # Checked again before a byte of it is unpacked: the file can have changed since it arrived.
  [ "$(size_of "$payload")" = "$m_size" ] && [ "$(sha256_of "$payload")" = "$m_sha" ] || {
    rm -f "$payload"
    die "$m_what on this Box is no longer the bytes that arrived; it is removed, and launching again sends it again"
  }
  dir=$root/releases/$m_sha.$(date +%s%N)
  mkdir -p "$dir"
  tmp=$(mktemp -d)
  # shellcheck disable=SC2064 # the paths are fixed now
  trap "rm -rf '$tmp'; [ -f '$(stamp_of "$dir")' ] || { chmod -R u+w '$dir' 2>/dev/null; rm -rf '$dir'; }" EXIT
  # One top directory, sandcastle-tools/, and nothing outside it.
  if zstd -q -dc -- "$payload" | tar -t | grep -c -v -E '^sandcastle-tools(/|$)' >/dev/null; then
    die "$m_what holds paths outside sandcastle-tools/"
  fi
  zstd -q -dc -- "$payload" | tar -x --no-same-owner --no-same-permissions -C "$dir" --strip-components=1 sandcastle-tools ||
    die "$m_what did not unpack"
  [ -x "$dir/bin/mise" ] || die "$m_what has no bin/mise"
  chmod -R a-w "$dir"
  local env=(env -i HOME="$HOME" USER="${USER:-}" LANG=C.UTF-8 PATH="$tmp/data/shims:$dir/bin:/usr/local/bin:/usr/bin:/bin"
    MISE_CONFIG_DIR="$dir/config/mise" MISE_DATA_DIR="$tmp/data" MISE_CACHE_DIR="$tmp/cache" MISE_STATE_DIR="$tmp/state"
    MISE_SHARED_INSTALL_DIRS="$dir/data/installs" MISE_OFFLINE=1 MISE_AUTO_INSTALL=0 MISE_YES=1 T3CODE_HOME="$tmp/t3")
  mkdir -p "$tmp/t3/runtime/versions"
  for got in "$dir"/t3/runtime/versions/*; do [ ! -e "$got" ] || ln -s "$got" "$tmp/t3/runtime/versions/"; done
  (cd "$tmp" && "${env[@]}" mise reshim) || die "$m_what: mise could not make its shims"
  out=$(cd "$tmp" && "${env[@]}" mise ls --current --missing --no-header 2>&1) || die "$m_what: mise ls failed: $out"
  [ -z "$out" ] || die "$m_what lacks what it pins: $out"
  while IFS=$'\t' read -r name want; do
    [ -n "$name" ] || continue
    if [ "$name" = mise ]; then
      out=$("${env[@]}" mise --version 2>&1) || true
      [[ $out == "$want "* ]] || { echo "!! mise --version: want $want, got ${out%%$'\n'*}"; bad=1; }
      continue
    fi
    cmd=''
    while IFS=$'\t' read -r key got; do [ "$key" != "$name" ] || cmd=$got; done < "$box/tool-commands.tsv"
    [ -n "$cmd" ] || { echo "!! $name has no command in tool-commands.tsv"; bad=1; continue; }
    # shellcheck disable=SC2086 # the command is meant to split
    if ! out=$(cd "$tmp" && timeout 60 "${env[@]}" $cmd 2>&1 </dev/null); then
      echo "!! $cmd failed: ${out%%$'\n'*}"
      bad=1
    elif [[ $out != *"$want"* ]]; then
      echo "!! $cmd: want $want, got ${out%%$'\n'*}"
      bad=1
    fi
  done <<<"$m_tools"
  [ "$bad" = 0 ] || die "$m_what: a pinned command does not answer with its version (above)"
  echo "fingerprint $(fingerprint "$dir")" > "$(stamp_of "$dir")"
  rm -rf "$tmp"
  trap - EXIT
  rm -f "$payload"
  staged=$dir
}

# The login user's side, written when it differs. Idempotent: an interrupted run is finished here.
put_file() { # put_file <file>: stdin, when the file holds other bytes
  local new
  new=$(cat)
  if [ ! -f "$1" ] || [ "$new" != "$(cat "$1")" ]; then printf '%s\n' "$new" > "$1"; fi
}
wire() {
  local cur=$root/current t3=${T3CODE_HOME:-$HOME/.t3} v link d
  mkdir -p "$HOME/.local/bin" "$HOME/.config/mise/conf.d"
  if [ "$(readlink "$HOME/.local/bin/mise" 2>/dev/null)" != "$cur/bin/mise" ]; then
    rm -f "$HOME/.local/bin/mise"
    ln -s "$cur/bin/mise" "$HOME/.local/bin/mise"
  fi
  printf '# Written by box/install-bundle.sh: the tools of the Kitchen'"'"'s tool bundle.\n[settings]\nshared_install_dirs = ["%s"]\n' \
    "$cur/data/installs" | put_file "$HOME/.config/mise/conf.d/sandcastle-tools.toml"
  # The versions mise reads in the home: the bundle's, which are the Box's starting versions. box.sh owns the file
  # from then on.
  put_file "$HOME/.config/mise/config.toml" < "$cur/config/mise/config.toml"
  put_file "$HOME/.config/mise/mise.lock" < "$cur/config/mise/mise.lock"
  if [ -d "$cur/config/mise/locks" ] && ! diff -rq "$cur/config/mise/locks" "$HOME/.config/mise/locks" >/dev/null 2>&1; then
    rm -rf "$HOME/.config/mise/locks"
    cp -R "$cur/config/mise/locks" "$HOME/.config/mise/locks"
    chmod -R u+w "$HOME/.config/mise/locks"
  fi
  # T3's runtime: a link per version, through current. A version T3 downloaded itself stays as it is.
  mkdir -p "$t3/runtime/versions"
  for d in "$cur"/t3/runtime/versions/*; do
    [ -e "$d" ] || continue
    v=${d##*/} link=$t3/runtime/versions/$v
    if [ -L "$link" ] || [ ! -e "$link" ]; then
      [ "$(readlink "$link" 2>/dev/null)" = "$cur/t3/runtime/versions/$v" ] || { rm -f "$link"; ln -s "$cur/t3/runtime/versions/$v" "$link"; }
    fi
  done
  for link in "$t3"/runtime/versions/*; do
    [ -L "$link" ] && [ ! -e "$link" ] && [[ $(readlink "$link") == "$root/"* ]] || continue
    rm -f "$link"
  done
  # The shims, which run ~/.local/bin/mise.
  (cd "$HOME" && MISE_OFFLINE=1 MISE_AUTO_INSTALL=0 "$HOME/.local/bin/mise" reshim) || die "mise could not make the login user's shims"
}

# T3 runs the agents with the tools: before they change it stops, and box.sh's step t3 starts it after the setup.
# Its keeper (Upholds=) stops in the same job, or systemd would start T3 again at once (#488); the step t3 starts
# the keeper again too.
t3_serves() {
  export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
  systemctl --user -q is-active "$unit" 2>/dev/null
}

quiesce() {
  export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
  if systemctl --user -q is-active "$unit" 2>/dev/null; then
    echo "stopping $unit and its keeper before its tools change; the step t3 starts both after the setup"
    systemctl --user stop kitchen-t3-keep.target "$unit"
  fi
}

switch() { # switch <release dir>
  quiesce
  rm -f "$root/current.new"
  # One rename: whoever reads current finds no bundle or this one, never half of it.
  ln -s "$1" "$root/current.new"
  mv -Tf "$root/current.new" "$root/current"
}

# Every release but current goes, and every payload that is not this one's.
collect() {
  local keep_cur d
  keep_cur=$(current_dir)
  for d in "$root"/releases/*; do
    [ -d "$d" ] || continue
    [ "$d" = "$keep_cur" ] || remove_release "$d"
  done
  for d in "$root"/releases/*.verified; do [ -e "$d" ] && [ ! -d "${d%.verified}" ] && rm -f "$d"; done
  find "$root/incoming" -mindepth 1 -maxdepth 1 ! -name "$m_sha.tar.zst" -exec rm -f {} + 2>/dev/null || true
}

install() { # install <manifest>
  local m=$1 s dir='' d
  read_manifest "$m"
  mkdir -p "$root/releases"
  exec 9>"$root.lock"
  flock -w 600 9 || die "another install holds $root.lock"
  # Left by an interrupted run: a release without its stamp, a link that was never renamed into place.
  rm -f "$root/current.new"
  for d in "$root"/releases/*; do [ -d "$d" ] && [ ! -f "$(stamp_of "$d")" ] && remove_release "$d"; done
  # A Box with a bundle keeps it: box.sh moves its tools by mise, and a switch here would stop T3 and write over
  # the versions box.sh chose.
  if [ -n "$(current_dir)" ]; then
    # A payload sent for it is never installed.
    rm -f "$root/incoming/$m_sha.tar.zst"
    echo "tool-bundle: this Box has the tool bundle $(digest_of_dir "$(current_dir)" | cut -c1-12) already; its tools move by mise at every Launch"
    exit 10
  fi
  # A first bundle on a Box whose T3 serves would stop T3, and every agent session with it, and write older versions
  # over the ones box.sh chose: it waits for a Box without a running T3 (#574). The tools move by mise meanwhile.
  if t3_serves; then
    rm -f "$root/incoming/$m_sha.tar.zst"
    echo "tool-bundle: T3 serves on this Box, so $m_what is not installed: it would stop T3 and every agent session; the tools move by mise"
    exit 10
  fi
  [ "$m_arch" = "$(linux_arch)" ] || die "$m_what is for linux-$m_arch, this Box is linux-$(linux_arch). The installed tools stay"
  s=$(state "$m_sha")
  case $s in
    verified)
      while read -r d; do intact "$d" && { dir=$d; break; }; done < <(releases_of "$m_sha") ;;
    *)
      [ "$s" != drifted ] || echo "!! $m_what changed on this Box since it was installed: it is installed again"
      staged=''
      stage "$m" || exit 1
      dir=$staged ;;
  esac
  switch "$dir"
  wire
  collect
  echo "$m_what for ${USER:-$(id -un)}: $(jq -r '[.tools[] | "\(.name) \(.version)"] | join(", ")' "$m")"
}

case ${1:-} in
  probe) probe ;;
  receive) [ $# -ge 2 ] || die "usage: install-bundle.sh receive <manifest-base64> [--payload]"; receive "$2" "${3:-}" ;;
  install) [ $# -eq 2 ] || die "usage: install-bundle.sh install <manifest>"; install "$2" ;;
  state) [ $# -eq 2 ] || die "usage: install-bundle.sh state <sha256>"; state "$2" ;;
  *) die "usage: install-bundle.sh probe | receive <manifest-base64> [--payload] | install <manifest> | state <sha256>" ;;
esac
