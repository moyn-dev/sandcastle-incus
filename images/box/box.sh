#!/usr/bin/env bash
# Runs on the Box, as the login user. The Kitchen's Launch calls it (README.md); a person can rerun it by hand.
#   box.sh <owner>/<repo> <issues|pull> <n> <proxy-url> <t3-port> [<branch>]
#                                                         <proxy-url> - is no model proxy; <branch> is another
#                                                         Box's own branch, box/<box name>, see branch()
#                                                         set the box up for issue or pull request <n>; every step
#                                                         skips what is already there
#   box.sh <owner>/<repo> repo - <proxy-url> <t3-port>   the same for the repo itself: its default branch, and a
#                                                         thread only when the launch gave one
#                                                         A launch that gives a first thread sends
#                                                         ~/.kitchen-setup/thread/: message, provider, model and
#                                                         maybe title. That thread starts in place of the default
#                                                         one, see the step thread
#   box.sh link <proxy-url> <t3-port>                     a Link Box (kitchen/docs/adr/0008-link-boxes.md): no
#                                                         repository and no GitHub token. It works in ~/link, with
#                                                         box/link.md as its AGENTS.md and CLAUDE.md, and opens
#                                                         T3's port alone
#   box.sh branch <issues|pull> <n> [<branch>]            in a clone: switch to the branch for <n>, see branch()
#   box.sh setup                                          in a clone: run the repo's mise task setup, if it has one
#   box.sh tools                                          only the packages and the latest release of each tool of
#                                                         box/mise.toml, then a check: what `mise run
#                                                         image:box:build-in-project` saves. Reads no secrets
#   box.sh kitchen                                        what ~/.kitchen-setup/kitchen-setup.toml asks for, see
#                                                         kitchen()
#   box.sh pair                                           print a T3 pairing link
#   box.sh compaction                                     only the step compaction, see compaction_step()
#   box.sh browser [<port>]                               T3's browser for the T3 on <port> and the one installed: its
#                                                         packages and t3 browser setup, then the note. A Launch
#                                                         starts it in the background, see image_browser()
#   box.sh pack <name>                                    only the step plugins, for that entry of box/plugins.toml,
#                                                         as ~/.kitchen-setup/packs.json has it. sc-skills runs it
#   box.sh packs                                          every entry of box/plugins.toml: on or off, why, and
#                                                         what each agent has of it. sc-skills prints it
#   box.sh generalize                                     take out what the Launch left (its secrets, the launcher's
#                                                         git name, T3's state, the agents' sessions, histories,
#                                                         credentials, the journal) before the Box is saved as a
#                                                         Repository image, see generalize(). Reads no secrets
#   box.sh secrets                                        stdin: the KEY=value lines a Launch sends:
#                                                         the tool's own and the ones the repo asks for.
#                                                         They go to ~/.kitchen-setup/env and, with a renewal
#                                                         secret, to ~/.kitchen-setup/github-renewal
# gh and git get the box's GitHub token through box/bin/gh, which github-token.sh keeps renewed. The token is the
# Kitchen's GitHub App token for this repository alone; the Box holds no personal GitHub token.
# KITCHEN_GIT_CACHE=1, a setting of the Launch in ~/.kitchen-setup/env, makes every git clone on the Box, the repo's
# and those of its setup task, take the Launch Project's git cache: box/bin/git, first on PATH, asks
# box/bin/kitchen-git-cache for a mirror.
set -euo pipefail
# Ubuntu's 002 leaves what the box makes group-writable, and msb refuses a store under a group-writable directory.
# T3, its agents and the repo's setup task start from here and keep this.
umask 022

home=$HOME/.kitchen-setup
export PATH=$home/box/bin:$HOME/.local/bin:$HOME/.local/share/mise/shims:$PATH
# A step is a line "-- <name>: <what>", its output, and a closing line "   <outcome> <n>s". The outcome is done,
# or what the step says of itself: `already` when what it sets up was there and is the same afterwards, `skipped`
# when the repo does not ask for it, `failed` when it failed and the box goes on. A step that stops the script
# has no closing line. "!! " starts a warning. The steps print in one stream, see one_stream.
# The Kitchen reads these lines (README.md, "Output"): a name is lower case, without spaces.
end() { [ -z "${step_at:-}" ] || printf '   %s %ss\n' "$outcome" $((SECONDS - step_at)); step_at=''; }
step() { end; step_at=$SECONDS outcome='done'; printf -- '-- %s\n' "$*"; }
already() { outcome=already; }
skipped() { outcome=skipped; }
# An error then stands under the step that made it, not wherever the other stream had got to.
one_stream() { exec 2>&1; }
# with_docker <command...>: the command with the group docker. A Box that got the group at this Launch has it in
# /etc/group, but this session and the user's systemd started without it. Ubuntu 26.04 has no sg or newgrp, and its
# sudo keeps no environment, so sudo -u "$USER" picks up the groups and env -i hands the environment back.
with_docker() {
  if id -nG | grep -cw docker >/dev/null || ! id -nG "$USER" 2>/dev/null | grep -cw docker >/dev/null; then
    "$@"
  else
    local vars
    mapfile -d '' vars < <(env -0)
    sudo -n -u "$USER" -- env -i "${vars[@]}" "$@"
  fi
}
# put <file>   stdin becomes the file, unless it holds those bytes already. Sets wrote when it wrote.
put() {
  local new
  new=$(mktemp)
  cat > "$new"
  if ! cmp -s "$new" "$1"; then
    # The copy can hold a key: it goes, also when the file cannot be written.
    cat "$new" > "$1" || { rm -f "$new"; return 1; }
    wrote=1
  fi
  rm -f "$new"
}
# copy <from> <to>   the same for a file. Sets wrote when it wrote.
copy() { cmp -s "$1" "$2" || { cp "$1" "$2"; wrote=1; }; }
# t3_guard <what>   before <what> stops T3: exits 1 with a line, and stops nothing, when this shell runs inside T3's
# own tree, as every agent's does. The stop would end this shell before anything starts T3 again (#488).
# KITCHEN_SELF_CGROUP names a file in place of /proc/self/cgroup, for the tests.
t3_guard() {
  grep -qE 'app-t3code|kitchen-t3\.service' "${KITCHEN_SELF_CGROUP:-/proc/self/cgroup}" 2>/dev/null || return 0
  echo "!! $1 stops T3, and this shell runs inside T3, so it would end with it: run it from a shell outside T3, such as sc connect"
  exit 1
}
# mise_tools   installs what the mise config of this directory asks for. Sets installed when a tool was missing,
# or when mise could not say. With none missing, mise install still runs, quietly: it repairs a lost shim.
mise_tools() {
  local missing
  installed=''
  if missing=$(mise ls --current --missing --no-header 2>/dev/null) && [ -z "$missing" ]; then
    mise install --quiet
  else
    mise install
    installed=1
  fi
}

# apt_install <packages> [<apt-get option>]   one word each. Asks dpkg for every package, so one added to a list
# reaches a box made from an older image. Sets installed when it installed.
apt_install() {
  installed=''
  # shellcheck disable=SC2086 # the list is meant to split
  if ! dpkg-query -W -f '${db:Status-Status}\n' $1 2>/dev/null | grep -c '^installed$' | grep -cx "$(wc -w <<<"$1")" >/dev/null; then
    sudo env DEBIAN_FRONTEND=noninteractive sh -c "apt-get update -q && apt-get install -y -q ${2:-} $1" || return
    installed=1
  fi
}

# The image's packages: the slow ones, from the distribution. python3 runs box/kitchen.py. Docker Engine and Compose
# v2 run a repository's own services, such as its database. incus-client gives an infra Box incus (README.md, "An infra
# Box"). browser_packages are what T3's built-in browser, a headless Chrome, needs of the host: the libraries and fonts
# `t3 browser setup` of T3 0.1.17 installs, in Ubuntu 26.04's names, without recommends as the setup installs them.
# libgbm1 brings Mesa and LLVM, most of their 125 MB. In the image, the step browser finds them there.
browser_packages='libnss3 libglib2.0-0t64 libatk1.0-0t64 libatk-bridge2.0-0t64 libatspi2.0-0t64 libdbus-1-3 libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 libxrandr2 libxkbcommon0 libgbm1 libasound2t64 libexpat1 fontconfig fonts-liberation'
packages='git curl ca-certificates gnupg python3 build-essential jq file tmux unzip xz-utils zstd ripgrep sqlite3 acl less docker.io docker-compose-v2 incus-client'
# What a box must answer to, image or not.
commands='git curl jq make python3 mise gh claude codex agy node t3 msb jot docker incus sc sc-adm op herdr'
# sshd's penalty for a connection that closes without trying to authenticate, set to nothing. The others stay.
sshd_set='PerSourcePenalties noauth:0'
# Before the base image's drop-ins: sshd keeps the first value it reads for each penalty.
sshd_conf=/etc/ssh/sshd_config.d/10-kitchen-box.conf
# Reads sshd -T: true when it has per-source penalties and noauth is one of them.
sshd_penalises_noauth() {
  local line
  line=$(grep -i '^persourcepenalties ' || true)
  [ -n "$line" ] && ! grep -qiE '^persourcepenalties (no|.* noauth:0(\.0+)?( .*)?)$' <<<"$line"
}

tools() {
  step "packages: $packages"
  apt_install "$packages"
  [ -n "$installed" ] || already

  # systemd sets /dev/kvm to 0660 and the group kvm at boot, whatever mode Incus gave the device. msb needs it.
  step "kvm: $USER in the group kvm, for msb's microVMs on /dev/kvm"
  if ! getent group kvm >/dev/null; then
    skipped
  elif getent group kvm | grep -cE "[:,]$USER(,|$)" >/dev/null; then
    already
  else
    sudo usermod -aG kvm "$USER"
  fi

  # Docker's containers start only on a Box with security.nesting. Without it Incus's AppArmor profile stops runc
  # when it reopens a /proc file: "open sysctl net.ipv4.ip_unprivileged_port_start file: reopen fd 8: permission
  # denied". Incus mounts /dev/.lxc/proc only with nesting. The Box stays unprivileged either way.
  step "docker: the daemon at every boot, $USER in the group docker"
  wrote=''
  if ! getent group docker | grep -cE "[:,]$USER(,|$)" >/dev/null; then
    sudo usermod -aG docker "$USER"
    wrote=1
  fi
  # Docker turns IP forwarding on when it starts and, when it was the one to turn it on, sets iptables' FORWARD
  # policy to DROP. At boot it is, and every other routed network on the Box stops, such as a nested Incus
  # bridge. ip-forward-no-drop leaves the policy as it was.
  local conf=/etc/docker/daemon.json restart=''
  if [ "$(jq -r '."ip-forward-no-drop" // false' "$conf" 2>/dev/null)" != true ]; then
    # -s reads a missing or empty file as no object at all, and keeps every other setting of one that is there.
    { cat "$conf" 2>/dev/null || true; } | jq -s '(.[0] // {}) + {"ip-forward-no-drop": true}' | sudo tee "$conf" >/dev/null
    restart=1 wrote=1
  fi
  if ! systemctl -q is-enabled docker.service 2>/dev/null || ! systemctl -q is-active docker.service 2>/dev/null; then
    sudo systemctl enable --now docker.service
    wrote=1
  elif [ -n "$restart" ]; then
    sudo systemctl restart docker.service
    # The DROP an earlier start set stays until the policy is set back to the Box's own ACCEPT.
    sudo iptables -P FORWARD ACCEPT
  fi
  # Docker asks box/bin/docker-credential-kitchen for ghcr.io: a `docker login ghcr.io` kept there, else the
  # Kitchen's pull token (#381). A login Docker kept in the file itself moves into the helper, so it still wins.
  # Every other key of the file stays. The link makes the helper Docker's wherever PATH lacks box/bin.
  if [ "$(readlink /usr/local/bin/docker-credential-kitchen 2>/dev/null)" != "$home/box/bin/docker-credential-kitchen" ]; then
    sudo ln -sfn "$home/box/bin/docker-credential-kitchen" /usr/local/bin/docker-credential-kitchen
    wrote=1
  fi
  local dconf=$HOME/.docker/config.json auth
  auth=$(jq -r '.auths["ghcr.io"].auth // ""' "$dconf" 2>/dev/null || true)
  if [ -n "$auth" ]; then
    base64 -d <<<"$auth" | jq -Rc '{ServerURL: "ghcr.io", Username: (split(":")[0]), Secret: (split(":")[1:] | join(":"))}' |
      "$home/box/bin/docker-credential-kitchen" store
  fi
  if [ "$(jq -r '.credHelpers["ghcr.io"] // ""' "$dconf" 2>/dev/null)" != kitchen ] || [ -n "$auth" ]; then
    mkdir -p "${dconf%/*}"
    { cat "$dconf" 2>/dev/null || true; } |
      jq -s '(.[0] // {}) | .credHelpers["ghcr.io"] = "kitchen" | del(.auths["ghcr.io"])' > "$dconf.new"
    mv "$dconf.new" "$dconf"
    wrote=1
  fi
  if [ -e /dev/incus/sock ] && [ ! -e /dev/.lxc/proc ]; then
    echo "!! this box has no security.nesting: Docker's daemon runs, but its containers do not start"
    outcome=failed
  fi
  [ -n "$wrote" ] || [ "$outcome" = failed ] || already

  # DHCP on the box network knows a box by a DUID made from /etc/machine-id, and a box made from the image settles
  # its machine-id during its first boot. The restart a launch makes for /dev/kvm then asked as another client and
  # got another address, which Sandcastle's DNS follows minutes late: until then T3's link answered 502. By its
  # MAC, a box keeps the address of its first boot. netplan names the network file for eth0 as below.
  step "dhcp: eth0 asks DHCP by its MAC, so a restart keeps the box's address"
  local dhcp=/etc/systemd/network/10-netplan-eth0.network.d/kitchen-setup-dhcp.conf want=$'[DHCPv4]\nClientIdentifier=mac'
  if [ "$(cat "$dhcp" 2>/dev/null)" = "$want" ]; then
    already
  else
    sudo mkdir -p "${dhcp%/*}"
    printf '%s\n' "$want" | sudo tee "$dhcp" >/dev/null
  fi

  # Every sc connect opens connections that never authenticate, for its ssh-keyscan. OpenSSH 9.8 and later count
  # each as noauth and refuse an address that does it often, and the Kitchen reaches a Box only by sc connect,
  # every few seconds (issue 298). Only that penalty goes. sshd stops at an option it does not know, so the
  # option is tried before it is written; a configuration already broken is reported as that.
  step "sshd: no penalty for connections that never authenticate, which sc connect's ssh-keyscan makes"
  local out
  if ! out=$(sudo sshd -t 2>&1); then
    echo "!! sshd refuses its configuration, so it is left as it is: $out"
    skipped
  elif ! out=$(sudo sshd -t -o "${sshd_set/ /=}" 2>&1); then
    echo "!! sshd refuses $sshd_set, so it is left as it is: $out"
    skipped
  elif ! sudo sshd -T 2>/dev/null | sshd_penalises_noauth; then
    already
  else
    sudo mkdir -p "${sshd_conf%/*}"
    printf '%s\n' "$sshd_set" | sudo tee "$sshd_conf" >/dev/null
    # A reload starts a new listener; the sessions it serves, this one too, keep running. A stopped sshd reads
    # the file when it starts.
    sudo systemctl try-reload-or-restart ssh
  fi

  tool_step "${1:-image}"
  tools_check "${1:-image}"
}

# The tools of box/mise.toml (README.md, "The tools"). box/mise.toml names each with "latest", or node with its major
# line, and the tools' options. box.sh owns ~/.config/mise/config.toml and writes there the exact version of each tool
# that the Box runs, with those options. Each tool moves on its own: have is the version config.toml names, want the
# newest release, from ~/.kitchen-setup/latest.tsv when the Launch sent it, else looked up here. A newer want is
# installed beside have and checked; only then does config.toml name it. Anything that fails leaves have, with a line
# "!! <tool>: ...; keeps <have>", and never fails the Launch.
cfg_file=$HOME/.config/mise/config.toml
mise_data=${MISE_DATA_DIR:-$HOME/.local/share/mise}
# T3 that is installed and has not served yet: the step t3 moves to it (README.md, "When T3 moves").
t3_next_file=$home/t3-next
op_tool=aqua:1password/cli
# t3_installed_version   the newest T3 installed: the one t3-next names, else the one config.toml names
t3_installed_version() { cat "$t3_next_file" 2>/dev/null || (cd && mise current npm:t3 2>/dev/null) || true; }
# t3_pinned_agents   one line "<install dir name> <version>" for each of codex, claude and agy whose install dir comes
# before mise's shims on the PATH of the T3 server under kitchen-t3.service: a T3 started through its shim keeps them
# for every session (README.md, "When T3 moves"). Reads only PATH of T3's environment and prints nothing else of it.
# The Kitchen's box_state.py reads the same (t3_agents); KITCHEN_PROC names another /proc, for the tests.
t3_pinned_agents() {
  local proc=${KITCHEN_PROC:-/proc} pid queue t3='' entry rest tool v
  pid=$(systemctl --user show -p MainPID --value kitchen-t3.service 2>/dev/null) || return 0
  [[ $pid =~ ^[1-9][0-9]*$ ]] || return 0
  queue=("$pid")
  while [ "${#queue[@]}" -gt 0 ]; do
    pid=${queue[0]} queue=("${queue[@]:1}")
    if [ "$(basename "$(readlink "$proc/$pid/exe" 2>/dev/null)" 2>/dev/null)" = t3 ]; then t3=$pid; break; fi
    # shellcheck disable=SC2207 # pids, one a word
    queue+=($(cat "$proc/$pid"/task/*/children 2>/dev/null))
  done
  [ -n "$t3" ] || return 0
  while IFS= read -r -d: entry; do
    [ "${entry%/}" != "$mise_data/shims" ] || break
    rest=${entry#"$mise_data/installs/"}
    tool=${rest%%/*} v=${rest#*/}
    v=${v%%/*}
    [ "$rest" != "$entry" ] && [ "$rest" != "$tool" ] && [ -n "$v" ] || continue
    # mise's aliases (latest, 0.174) are links to a version's directory: that version is what T3 keeps.
    [ ! -L "$mise_data/installs/$tool/$v" ] || v=$(basename "$(readlink -f "$mise_data/installs/$tool/$v")")
    [[ $v =~ ^[0-9]+(\.[0-9]+)+$ ]] || continue
    case $tool in codex | claude | github-google-antigravity-antigravity-cli) echo "$tool $v" ;; esac
  done < <(grep -z '^PATH=' "$proc/$t3/environ" 2>/dev/null | head -zn1 | tr -d '\0' | sed 's/^PATH=//'; printf ':') |
    awk '!seen[$1]++'
}
# t3_older_agents   "Codex 0.174.0 (0.180.0 installed)" for each agent CLI T3 keeps at another version than
# config.toml names, joined with ", "; nothing when T3 keeps none.
t3_older_agents() {
  local dir v tool name have out=()
  while read -r dir v; do
    case $dir in
      codex) tool=codex name=Codex ;;
      claude) tool=claude name='Claude Code' ;;
      *) tool=github:google-antigravity/antigravity-cli name=agy ;;
    esac
    have=$(cd && mise current "$tool" 2>/dev/null) || have=''
    [ -z "$have" ] || [ "$have" = "$v" ] || out+=("$name $v ($have installed)")
  done < <(t3_pinned_agents)
  local IFS=,
  [ "${#out[@]}" -eq 0 ] || printf '%s\n' "${out[*]}" | sed 's/,/, /g'
}
# A version as the Kitchen's table or a lookup gives it; anything else is no version.
valid_version() { [[ ${1:-} =~ ^[0-9][0-9A-Za-z.+-]*$ ]]; }
# newer <a> <b>   a is a later version than b
newer() { [ "$1" != "$2" ] && [ "$(printf '%s\n%s\n' "$1" "$2" | sort -V | tail -1)" = "$1" ]; }
# tool_env <command...>   the command in an environment of its own: HOME, USER, PATH, LANG and the MISE_* settings, so
# no install script of a tool sees PROXY_API_KEY, GH_TOKEN or a Repository secret. On github.com alone (GH_HOST unset)
# it gets MISE_GITHUB_TOKEN, from the Box's GH_TOKEN, else an image build's GITHUB_TOKEN: a token raises GitHub's limit
# from the 60 an hour that the Boxes behind one address share.
tool_env() {
  local e=(HOME="$HOME" USER="${USER:-$(id -un)}" PATH="$PATH" LANG="${LANG:-C.UTF-8}") v token=''
  for v in $(compgen -e); do
    if [[ $v == MISE_* ]] && [ "$v" != MISE_GITHUB_TOKEN ]; then e+=("$v=${!v}"); fi
  done
  [ -n "${GH_HOST:-}" ] || token=${GH_TOKEN:-${MISE_GITHUB_TOKEN:-${GITHUB_TOKEN:-}}}
  [ -z "$token" ] || e+=(MISE_GITHUB_TOKEN="$token")
  env -i "${e[@]}" "$@"
}
# tool_config <tool>=<version>...   writes config.toml: box/mise.toml's tools, in its order and with its options, each at
# the version given. A tool without one is left out. Sets wrote when it wrote.
tool_config() {
  mkdir -p "${cfg_file%/*}"
  python3 -c '
import json, sys, tomllib
specs = tomllib.load(open(sys.argv[1], "rb"))["tools"]
given = dict(a.rsplit("=", 1) for a in sys.argv[2:])
def value(v):
    return "true" if v is True else "false" if v is False else str(v) if isinstance(v, int) else json.dumps(v)
print("# Written by box/box.sh at every Launch: the tools of box/mise.toml at the versions this Box runs.")
print("[tools]")
for name, spec in specs.items():
    if name not in given:
        continue
    opts = dict(spec) if isinstance(spec, dict) else {}
    opts["version"] = given[name]
    if len(opts) == 1:
        print(json.dumps(name) + " = " + json.dumps(given[name]))
    else:
        print(json.dumps(name) + " = { " + ", ".join(k + " = " + value(v) for k, v in opts.items()) + " }")
' "$home/box/mise.toml" "$@" | put "$cfg_file"
}
# tool_latest <tool> <spec>   the newest stable release, as mise or 1Password give it. Else exit 1, the reason on
# stdout. mise's minimum_release_age cooldown is off: it hides releases younger than its age, and a Box takes the
# latest. mise's versions host is off too, so the answer is GitHub's own.
tool_latest() {
  local v=''
  if [ "$1" = "$op_tool" ]; then
    # mise lists no versions of it; 1Password's update endpoint names the newest.
    v=$(curl -fsS -m 20 https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N 2>/dev/null | jq -r '.version // empty' 2>/dev/null) ||
      { echo "1Password's update endpoint did not answer"; return 1; }
  else
    local q=$1
    [ "$2" = latest ] || q=$1@$2
    v=$(cd && tool_env env MISE_USE_VERSIONS_HOST=false MISE_MINIMUM_RELEASE_AGE=0 timeout 60 mise latest "$q" 2>/dev/null) ||
      { echo "mise latest $q failed"; return 1; }
  fi
  valid_version "$v" || { echo "the lookup gave no version"; return 1; }
  echo "$v"
}
# op_signed <version>   1Password's op of that version carries op.sig, its signature by 1Password's code signing key,
# box/1password.asc (3FEF9748469ADBE15DA7CA80AC2D62742012EA22). mise only makes a checksum of the download.
op_signed() {
  local d k rc=0
  d=$(cd && mise where "$op_tool@$1" 2>/dev/null) || return 1
  k=$(mktemp -d)
  GNUPGHOME=$k gpg --batch --dearmor < "$home/box/1password.asc" > "$k/key.gpg" 2>/dev/null &&
    GNUPGHOME=$k gpgv --keyring "$k/key.gpg" "$d/op.sig" "$d/op" >/dev/null 2>&1 || rc=1
  rm -rf "$k"
  return "$rc"
}
# tool_check <tool> <version>   the installed version answers its command of box/tool-commands.tsv, run from that
# install, with that version. Else exit 1, what failed on stdout. T3's npm launcher downloads its runtime here.
tool_check() {
  local cmd out
  cmd=$(awk -F'\t' -v t="$1" '$1 == t { print $2 }' "$home/box/tool-commands.tsv")
  [ -n "$cmd" ] || { echo "has no version command in box/tool-commands.tsv"; return 1; }
  if [ "$1" = "$op_tool" ] && ! op_signed "$2"; then echo "does not carry 1Password's signature (op.sig)"; return 1; fi
  # shellcheck disable=SC2086 # the command is meant to split
  out=$(cd && tool_env timeout 900 mise exec "$1@$2" -- $cmd 2>&1 </dev/null) || { echo "did not run: $cmd: ${out##*$'\n'}"; return 1; }
  [[ $out == *"$2"* ]] || { echo "answers $cmd with ${out%%$'\n'*}"; return 1; }
}
# tool_versions   config.toml written from ver, the version of each tool the Box runs
tool_versions() {
  local t args=()
  for t in "${tool_order[@]}"; do [ -z "${tool_ver[$t]:-}" ] || args+=("$t=${tool_ver[$t]}"); done
  tool_config "${args[@]}"
}
# tool_move <tool> <want> <have>   want installed beside have and checked, then the version the Box runs. T3 that has
# served on this Box waits in t3-next instead, for the step t3.
tool_move() {
  local t=$1 w=$2 h=$3 out what=''
  # A tool new to the Box is named first, so mise installs it with the options of box/mise.toml.
  [ -n "$h" ] || { tool_ver[$t]=$w; tool_versions; }
  if ! (cd && mise where "$t@$w" >/dev/null 2>&1); then
    out=$(cd && tool_env mise install --quiet "$t@$w" 2>&1) || what="did not install: ${out##*$'\n'}"
  fi
  [ -n "$what" ] || what=$(tool_check "$t" "$w") || true
  if [ -n "$what" ]; then
    (cd && mise uninstall --quiet "$t@$w" >/dev/null 2>&1) || true
    if [ -z "$h" ]; then unset "tool_ver[$t]"; tool_versions; fi
    echo "!! $t: $w $what; keeps ${h:-none, it is not on this Box}"
    return 0
  fi
  if [ "$t" = npm:t3 ] && [ -n "$h" ] && [ -d "$HOME/.t3/userdata" ]; then
    echo "$w" > "$t3_next_file"
    echo "npm:t3 $w installed beside $h, which serves"
  else
    tool_ver[$t]=$w
    echo "$t ${h:-none} -> $w"
  fi
  moved=1
}
# tool_prune   of each tool's installs, the one the Box runs, the one before it and any a process runs from stay, for
# T3 also the one in t3-next; older ones go. A tool bundle's installs are not mise's to remove.
tool_prune() {
  local running t v path keep prev line installs
  # Every process's program and arguments, read and never printed: an argument can hold a secret.
  running=$(for p in "${KITCHEN_PROC:-/proc}"/[0-9]*; do readlink "$p/exe"; tr '\0' '\n' < "$p/cmdline"; done 2>/dev/null) || running=''
  for t in "${tool_order[@]}"; do
    keep=" ${tool_ver[$t]:-} "
    [ "$t" != npm:t3 ] || keep+="$(cat "$t3_next_file" 2>/dev/null || true) "
    mapfile -t installs < <(cd && mise ls --installed "$t" --json 2>/dev/null | jq -r '.[] | [.version, .install_path] | @tsv' 2>/dev/null | sort -V || true)
    prev=''
    for line in "${installs[@]}"; do
      v=${line%%$'\t'*}
      [ -z "${tool_ver[$t]:-}" ] || ! newer "${tool_ver[$t]}" "$v" || prev=$v
    done
    keep+="$prev "
    for line in "${installs[@]}"; do
      v=${line%%$'\t'*} path=${line#*$'\t'}
      [[ $keep != *" $v "* ]] || continue
      [[ $path == "$mise_data/installs/"* ]] || continue
      [[ $'\n'$running$'\n' != *"$path/"* ]] || continue
      (cd && mise uninstall --quiet "$t@$v" >/dev/null 2>&1) && { echo "removed $t $v"; moved=1; } || true
    done
  done
}

# tool_step <launch|image>   the step tools
tool_step() {
  local mode=$1 bundle=$home/tool-bundle/manifest.json table=$home/latest.tsv rc t v r spec h w why
  declare -gA tool_ver=() tool_want=() tool_whynot=() tool_specs=()
  moved=''
  # A Launch that sent a tool bundle (README.md, "The tool bundle on a Box") installs it on a Box that has none: the
  # versions to start from, offline. A Box with one has it already, and its tools move by mise like any Box's.
  if [ "$mode" = launch ] && [ -f "$bundle" ]; then
    step "tools: the tool bundle $(jq -r .release "$bundle") for linux-$(jq -r .linux_arch "$bundle"), offline, on a Box without one"
    rc=0
    bash "$home/box/install-bundle.sh" install "$bundle" || rc=$?
    case $rc in
      0) ;;
      10) already ;;
      *) echo "!! the tool bundle $(jq -r .release "$bundle") did not install (above): mise installs the tools"; outcome=failed ;;
    esac
  fi
  step "tools: box/mise.toml's tools at their latest releases, each on its own"
  wrote=''
  command -v mise >/dev/null || { curl -fsSL https://mise.run | sh; wrote=1; }
  # Made group-writable by images built before the umask above; msb keeps its stores under ~/.local/share.
  local d
  for d in "$HOME/.local" "$HOME/.local/share"; do
    [ -z "$(find "$d" -maxdepth 0 -perm /022 2>/dev/null)" ] || { chmod go-w "$d"; wrote=1; }
  done
  # Left by older images: T3's own pins, an msb outside mise that would come first on PATH, and the committed lock of
  # the pins, which config.toml no longer names.
  [ ! -e "$HOME/.config/mise/conf.d/t3.toml" ] || { rm "$HOME/.config/mise/conf.d/t3.toml"; wrote=1; }
  [ ! -L "$HOME/.local/bin/msb" ] || { rm "$HOME/.local/bin/msb"; wrote=1; }
  [ ! -e "$HOME/.config/mise/mise.lock" ] || { rm -rf "$HOME/.config/mise/mise.lock" "$HOME/.config/mise/.mise" "$HOME/.config/mise/locks"; wrote=1; }
  mapfile -t tool_order < <(python3 -c 'import sys, tomllib; [print(k) for k in tomllib.load(open(sys.argv[1], "rb"))["tools"]]' "$home/box/mise.toml")
  while IFS=$'\t' read -r t spec; do tool_specs[$t]=$spec; done < <(python3 -c '
import sys, tomllib
for k, v in tomllib.load(open(sys.argv[1], "rb"))["tools"].items():
    print(k + "\t" + (v["version"] if isinstance(v, dict) else v))' "$home/box/mise.toml")
  # have: what the Box runs now, by config.toml. A spec there that is no exact version, node = "24" of an older Box,
  # is the version mise resolves it to.
  while IFS=$'\t' read -r t v; do
    [ -z "${tool_specs[$t]:-}" ] || ! valid_version "$v" || tool_ver[$t]=$v
  done < <(cd && mise ls --current --json 2>/dev/null | jq -r 'to_entries[] | [.key, (.value[0] | select(.installed) | .version)] | @tsv' 2>/dev/null || true)
  # want: the Kitchen's table, one line a tool: <tool> TAB <version>, or <tool> TAB - TAB <why no release is known>.
  if [ -f "$table" ]; then
    while IFS=$'\t' read -r t v r; do
      case $t in '' | '#'*) continue ;; esac
      if [ "$v" = - ]; then tool_whynot[$t]=${r:-the Kitchen gave no reason}
      elif valid_version "$v"; then tool_want[$t]=$v
      else tool_whynot[$t]="the Kitchen's table gives '$v', which is no version"; fi
    done < "$table"
  fi
  for t in "${tool_order[@]}"; do
    spec=${tool_specs[$t]} h=${tool_ver[$t]:-} w=${tool_want[$t]:-}
    if [ -z "$w" ] && [ -f "$table" ]; then
      why=${tool_whynot[$t]:-"the Kitchen's table of releases does not name it"}
    elif [ -z "$w" ]; then
      w=$(tool_latest "$t" "$spec") || { why=$w; w=''; }
    fi
    if [ -z "$w" ]; then
      echo "!! $t: no release known ($why); keeps ${h:-none, it is not on this Box}"
      continue
    fi
    # A major line, node = "24": a release of another major is a change in the repository.
    if [[ $spec =~ ^[0-9]+$ ]] && [[ $w != "$spec".* ]]; then
      echo "!! $t: $w is not of the line $spec of box/mise.toml; keeps ${h:-none, it is not on this Box}"
      continue
    fi
    if [ "$t" = npm:t3 ] && [ -n "$h" ] && [ "$(cat "$t3_next_file" 2>/dev/null)" = "$w" ] && (cd && mise where "$t@$w" >/dev/null 2>&1); then
      continue
    fi
    if [ -z "$h" ] || newer "$w" "$h"; then tool_move "$t" "$w" "$h"; fi
  done
  # t3-next names a T3 newer than the one config.toml names, or nothing.
  v=$(cat "$t3_next_file" 2>/dev/null || true)
  if [ -n "$v" ] && { [ -z "${tool_ver[npm:t3]:-}" ] || ! newer "$v" "${tool_ver[npm:t3]}" || ! (cd && mise where "npm:t3@$v" >/dev/null 2>&1); }; then
    rm -f "$t3_next_file"
  fi
  tool_versions
  # Installs what config.toml names and the Box lacks, and repairs a lost shim. Offline, with every tool there.
  cd "$HOME"
  if ! out=$(tool_env mise install --quiet 2>&1); then
    printf '%s\n' "$out"
    echo "!! mise could not install every tool config.toml names (above)"
  fi
  cd - >/dev/null
  tool_prune
  [ -n "$wrote$moved" ] || already
}

# The step check, the same with and without a tool bundle. In a Launch only a base command, or T3, missing stops it: a
# tool of mise that is missing is a line. The image build needs every one.
base_commands='git curl jq make python3 mise docker incus t3'
tools_check() {
  step "check: $commands"
  local c missing=''
  for c in $commands; do command -v "$c" >/dev/null || missing+=" $c"; done
  if [ -n "$missing" ]; then
    if [ "$1" = launch ]; then
      for c in $missing; do
        [[ " $base_commands " != *" $c "* ]] || { echo "box.sh: missing on this box:$missing" >&2; exit 1; }
      done
      echo "!! missing on this box:$missing. The Launch goes on; the next Launch installs them again"
    else
      echo "box.sh: missing on this box:$missing" >&2
      exit 1
    fi
  fi
  ! command -v jot >/dev/null || jot version >/dev/null || [ "$1" = launch ]
  (cd "$HOME" && mise ls --current --no-header)
  # sshd's whole configuration as it reads it, so a drop-in read earlier that sets the penalty counts too.
  local effective
  effective=$(sudo sshd -T 2>&1) || { echo "box.sh: sshd refuses its configuration: $effective" >&2; exit 1; }
  grep -i '^persourcepenalties ' <<<"$effective" || true
  if sshd_penalises_noauth <<<"$effective"; then
    echo "box.sh: sshd penalises connections that never authenticate (noauth)" >&2
    exit 1
  fi
}

# skill_version <dir> [<marker>]   the skill's content version as sc computes it (internal/agentskill/embed.go,
# Version): the first 12 hex digits of SHA-256 over every file but the marker (.sc-skill-version), sorted by path, each
# as path NUL size NUL bytes NUL.
skill_version() {
  (cd "$1" && find . -type f ! -name "${2:-.sc-skill-version}" | sed 's|^\./||' | LC_ALL=C sort | while IFS= read -r f; do
    printf '%s\0%s\0' "$f" "$(wc -c < "$f" | tr -d ' ')"
    cat "$f"
    printf '\0'
  done) | sha256sum | cut -c1-12
}

# The agent plugins of box/plugins.toml, in each of Claude Code, Codex and agy that is on the Box. kitchen.py prints one
# line a plugin: name, plugin@marketplace, repository, pin, tag prefix and agy source, "-" where there is none. The
# loop sets p_* from it; the functions per harness read them.
#   plugins image    the image build: each plugin at its pin, whatever the repository asks. A failure stops the build
#   plugins update   a Launch: each plugin the repository wants at its latest release. A failure is a line "!! ", never
#                    the end of the Launch: the Box keeps the copy it had
# Claude Code and Codex read versions from their own files, never from `plugin list`, which waits for a terminal. agy
# has no such file: the version it was last given is in ~/.kitchen-setup/plugins/agy-<name>.
# plugin_gate   whether another plugin command may run: not after a timeout, and not once the step's time budget is
# spent. The first refusal for the budget is one "!! " line.
plugin_gate() {
  [ -z "$plugins_stalled" ] || return 1
  if [ "$SECONDS" -ge "$plugins_deadline" ]; then
    plugins_stalled=1
    plugin_failed=1
    echo "!! the plugins' ${plugin_budget}s are spent; the rest of the plugin step is left out"
    return 1
  fi
}
# plugin_wait   the timeout of the next command: plugin_timeout, or what is left of the budget when that is less.
plugin_wait() {
  local left=$((plugins_deadline - SECONDS))
  if [ "$left" -lt "$plugin_timeout" ]; then echo "$left"; else echo "$plugin_timeout"; fi
}
# try <what> <command...>   the command under timeout, silent unless it fails. A failure is one "!! " line, and a
# timeout stops the commands after it, so a GitHub that does not answer costs one timeout.
try() {
  local what=$1 out rc wait
  shift
  plugin_gate || return 1
  wait=$(plugin_wait)
  out=$(timeout "$wait" "$@" </dev/null {plugins_lock}>&- 2>&1) && return 0
  rc=$?
  plugin_failed=1
  if [ "$rc" = 124 ]; then
    plugins_stalled=1
    echo "!! $what did not answer in ${wait}s; the other plugin commands are left out"
  else
    echo "!! $what failed (exit $rc): $(tail -n 2 <<<"$out" | tr '\n' ' ')"
  fi
  return 1
}
claude_version() { jq -r --arg id "$p_id" '.plugins[$id][0].version // empty' "$HOME/.claude/plugins/installed_plugins.json" 2>/dev/null || true; }
codex_version() { { ls "$HOME/.codex/plugins/cache/$p_mkt/${p_id%@*}" 2>/dev/null || true; } | sort -V | tail -1; }
agy_version() { cat "$home/plugins/agy-$p_name" 2>/dev/null || true; }
# <harness>_sync <tag>   $1 is the release's tag to pin the marketplace to, or empty for its newest. A marketplace
# added with a tag stays on it, so moving off a pin removes the marketplace and adds it again.
claude_sync() {
  local have want=${1:--} src=$p_repo
  [ -z "${1:-}" ] || src+="#$1"
  have=$(jq -r --arg m "$p_mkt" 'if has($m) then (.[$m].source.ref // "-") else "" end' "$HOME/.claude/plugins/known_marketplaces.json" 2>/dev/null || true)
  if [ "$have" = "$want" ]; then
    [ "$want" != - ] || try "claude plugin marketplace update $p_mkt" claude plugin marketplace update "$p_mkt" || return 1
  else
    { [ -z "$have" ] || try "claude plugin marketplace remove $p_mkt" claude plugin marketplace remove "$p_mkt"; } &&
      try "claude plugin marketplace add $src" claude plugin marketplace add "$src" || return 1
  fi
  if [ -n "$(claude_version)" ]; then
    try "claude plugin update $p_id" claude plugin update "$p_id"
  else
    try "claude plugin install $p_id" claude plugin install "$p_id"
  fi
}
# Codex's marketplace is a git one at the tag, or, for an entry of plugins.toml with codex = "local", a local one: the
# clone of the tag in ~/.kitchen-setup/marketplaces/<marketplace>-<tag>, with the plugin's entry in its
# .agents/plugins/marketplace.json made {"source": "local", "path": "./"}. ponytail's entry there points at its main
# branch, so a git marketplace at the tag would install main. have is the ref of the git marketplace, "-" for none, or
# local:<dir>.
codex_sync() {
  local have want=${1:--} ref=() dir d
  [ -z "${1:-}" ] || ref=(--ref "$1")
  have=$(awk -v s="[marketplaces.$p_mkt]" '
    $0 == s { seen = 1; inside = 1; next }
    /^\[/ { inside = 0 }
    inside && /^ref[ ]*=/ { r = $0; sub(/^ref[ ]*=[ ]*"/, "", r); sub(/"$/, "", r) }
    inside && /^source_type[ ]*=[ ]*"local"/ { l = 1 }
    inside && /^source[ ]*=/ { d = $0; sub(/^source[ ]*=[ ]*"/, "", d); sub(/"$/, "", d) }
    END { if (seen) print (l ? "local:" d : r == "" ? "-" : r) }' "$HOME/.codex/config.toml" 2>/dev/null || true)
  case $p_codex in
    local)
      dir=$home/marketplaces/$p_mkt-$1
      if [ "$have" != "local:$dir" ] || [ ! -d "$dir" ]; then
        codex_local "$1" "$dir" &&
          { [ -z "$have" ] || try "codex plugin marketplace remove $p_mkt" codex plugin marketplace remove "$p_mkt"; } &&
          try "codex plugin marketplace add $dir" codex plugin marketplace add "$dir" || return 1
        for d in "$home/marketplaces/$p_mkt"-*; do [ "$d" = "$dir" ] || rm -rf "$d"; done
      fi
      ;;
    *)
      if [ "$have" = "$want" ]; then
        [ "$want" != - ] || try "codex plugin marketplace upgrade $p_mkt" codex plugin marketplace upgrade "$p_mkt" || return 1
      else
        { [ -z "$have" ] || try "codex plugin marketplace remove $p_mkt" codex plugin marketplace remove "$p_mkt"; } &&
          try "codex plugin marketplace add $p_repo" codex plugin marketplace add "$p_repo" "${ref[@]}" || return 1
      fi
      ;;
  esac
  try "codex plugin add $p_id" codex plugin add "$p_id"
}
# codex_local <tag> <dir>   the clone of the tag at dir, with the plugin's marketplace entry made local
codex_local() {
  local tmp m=.agents/plugins/marketplace.json new
  mkdir -p "$home/marketplaces"
  tmp=$(mktemp -d "$home/marketplaces/.new-XXXXXX")
  if ! try "git clone $p_repo at $1" git clone -q --depth 1 --branch "$1" "https://github.com/$p_repo.git" "$tmp"; then
    rm -rf "$tmp"
    return 1
  fi
  # shellcheck disable=SC2016 # $p is jq's
  if ! new=$(jq -e --arg p "${p_id%@*}" '.plugins |= map(if .name == $p then .source = {source: "local", path: "./"} else . end)' "$tmp/$m" 2>/dev/null); then
    echo "!! $p_repo has no $m at $1 that Codex could read"
    plugin_failed=1
    rm -rf "$tmp"
    return 1
  fi
  printf '%s\n' "$new" > "$tmp/$m"
  rm -rf "$2"
  mv "$tmp" "$2"
}
# agy_sync <version>   installs the plugin at the release and notes the version. pstack comes from its npm package at
# that version, which stages the plugin and runs agy plugin install; the other plugins from a shallow clone of the tag.
# A failure leaves the old note.
agy_sync() {
  local tmp rc
  case $p_agy in
    npm:*) try "npx ${p_agy#npm:}@$1 --only agy" npx -y "${p_agy#npm:}@$1" --only agy ;;
    *)
      tmp=$(mktemp -d)
      try "git clone $p_repo at $p_prefix$1" git clone -q --depth 1 --branch "$p_prefix$1" "https://github.com/$p_repo.git" "$tmp/$p_name" &&
        try "agy plugin install $p_name" agy plugin install "$tmp/$p_name"
      rc=$?
      rm -rf "$tmp"
      [ "$rc" = 0 ]
      ;;
  esac || return 1
  mkdir -p "$home/plugins"
  echo "$1" > "$home/plugins/agy-$p_name"
}
# ls_remote <pattern>   sets out to what git ls-remote says of p_repo's refs that match the pattern. Not in a subshell:
# a timeout stops the step's other commands, as with try. Any other failure leaves out empty.
ls_remote() {
  local rc wait
  out=''
  plugin_gate || return 1
  wait=$(plugin_wait)
  out=$(timeout "$wait" git ls-remote "https://github.com/$p_repo.git" "$1" </dev/null {plugins_lock}>&- 2>/dev/null) && rc=0 || rc=$?
  if [ "$rc" = 124 ]; then
    plugins_stalled=1
    plugin_failed=1
    echo "!! git ls-remote $p_repo did not answer in ${wait}s; the other plugin commands are left out"
    return 1
  fi
}
# latest_tag   sets latest to the newest release of p_repo, without its tag prefix; fails when GitHub does not answer
# or the repository has none.
latest_tag() {
  latest=''
  # A tag's peeled line, v1.2.3^{}, has no version at its end.
  ls_remote 'refs/tags/*' || return 1
  latest=$(sed -n "s|.*refs/tags/$p_prefix\([0-9][0-9.]*\)\$|\1|p" <<<"$out" | sort -V | tail -1)
  [ -n "$latest" ]
}
# pack_hook <when> [<arg>...]   runs <pack>_<when> for the pack p_name (a "-" in its name is "_"), when box.sh has
# one: what a pack needs beside its install. The step calls it at three points:
#   before             ahead of the install in the agents on the Box, whether that succeeds or not
#   after              once the agents were given the release
#   removed <harness>  after the pack is taken out of the harness
pack_hook() {
  local f=${p_name//-/_}_$1
  ! declare -F "$f" >/dev/null || "$f" "${@:2}"
}
# ponytail_before   ponytail installed but not always on, and without its ledger: its config.json gets
# "defaultMode": "off" when it has no defaultMode, and Claude Code's settings.json ledger false for ponytail when it has
# no ledger. A value already there is the user's and stays; so does a file that is not a JSON object, with a line.
# Before the install, so no session starts with ponytail on. Sets changed when it wrote.
ponytail_before() {
  local cfg=${XDG_CONFIG_HOME:-$HOME/.config}/ponytail/config.json settings=${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json new
  mkdir -p "${cfg%/*}"
  if [ ! -e "$cfg" ] || ! grep -q '[^[:space:]]' "$cfg"; then
    jq -n '{defaultMode: "off"}' > "$cfg"
    echo "ponytail: $cfg written, always-on off"
    changed=1
  elif ! new=$(jq -e 'if type != "object" then error elif has("defaultMode") then false else .defaultMode = "off" end' "$cfg" 2>/dev/null); then
    [ "$new" = false ] || echo "!! $cfg is not a JSON object, so it is left alone and ponytail keeps its own default mode"
  else
    printf '%s\n' "$new" > "$cfg"
    echo "ponytail: $cfg has defaultMode off"
    changed=1
  fi
  [[ " ${present[*]} " == *" claude "* ]] || return 0
  mkdir -p "${settings%/*}"
  # shellcheck disable=SC2016 # $id is jq's
  if new=$({ cat "$settings" 2>/dev/null || true; } | jq -s -e --arg id "$p_id" '(.[0] // {}) |
    if type != "object" then error elif (.pluginConfigs[$id].options // {}) | has("ledger") then false
    else .pluginConfigs[$id].options.ledger = false end' 2>/dev/null); then
    wrote=''
    put "$settings" <<<"$new"
    echo "ponytail: Claude Code's ledger is off in $settings"
    changed=1
  elif [ "$new" != false ]; then
    echo "!! $settings is not a JSON object, so ponytail's ledger is left as it is"
  fi
}
# pstack_after   each agent's pstack-models.md, when it has none: every role on the session's model
pstack_after() {
  local h sheet
  for h in "${present[@]}"; do
    sheet=$(pstack_sheet "$h")
    [ ! -e "$sheet" ] || continue
    mkdir -p "${sheet%/*}"
    pstack_models > "$sheet"
    echo "$h: $sheet written, every pstack role on the session's model"
    changed=1
  done
}
# pstack_removed <harness>   the harness's pstack-models.md goes, but only the one the Launch wrote: one the user
# changed stays.
pstack_removed() {
  local sheet
  sheet=$(pstack_sheet "$1")
  if [ -e "$sheet" ] && cmp -s "$sheet" <(pstack_models); then
    rm "$sheet"
    echo "$1: $sheet removed"
    changed=1
  fi
}
# pstack_sheet <harness>   where the harness reads pstack's model configuration
pstack_sheet() {
  case $1 in claude) echo "$HOME/.claude/pstack-models.md" ;; codex) echo "$HOME/.codex/pstack-models.md" ;; *) echo "$HOME/.gemini/config/pstack-models.md" ;; esac
}
# pstack's roles run on the session's own model: the model proxy serves none of pstack's default names.
pstack_models() {
  local role
  echo '# pstack model configuration'
  echo
  echo 'Written by box/box.sh: every role runs on the parent session'"'"'s model, which is the one the model proxy serves.'
  echo
  for role in 'feature, refactoring' bug-fix perf-issue hillclimb 'judgment and prose' 'strongest judgment' 'swarm workers' \
    'thermos reviewers' 'no-comments reviewer'; do
    echo "$role: inherit-parent"
  done
  for role in 'arena runners' 'arena cross-judge pool' 'interrogate reviewers'; do
    echo "$role: inherit-parent, inherit-parent, inherit-parent, inherit-parent"
  done
  echo
  echo 'default effort: session'
  echo 'session hook: on'
}
# plugin_present <harness>   whether the harness has p_name, read from the files it keeps
plugin_present() {
  case $1 in
    claude) [ -n "$(claude_version)" ] ;;
    codex) grep -qxF "[plugins.\"$p_id\"]" "$HOME/.codex/config.toml" 2>/dev/null ;;
    *) [ -e "$home/plugins/agy-$p_name" ] ;;
  esac
}
# plugin_remove <harness>   takes p_name out of the harness. Sets changed when it did.
plugin_remove() {
  local h=$1
  plugin_present "$h" || return 0
  case $h in
    claude) try "claude plugin uninstall $p_id" claude plugin uninstall "$p_id" ;;
    codex) try "codex plugin remove $p_id" codex plugin remove "$p_id" ;;
    *) try "agy plugin uninstall $p_name" agy plugin uninstall "$p_name" && rm -f "$home/plugins/agy-$p_name" ;;
  esac || return 0
  echo "$p_name removed ($h)"
  changed=1
}
# agy_skills   the skills of agy's plugins for agy in T3. T3 starts agy with a GEMINI_HOME of its own, which links
# ~/.gemini/config/skills and ~/.gemini/config/skills.json but not plugins/ (T3 0.1.13): there agy would have tstack and
# none of the plugins. $home/agy-skills.json names the skill directories of each plugin the Box gave agy, as the
# plugin lists them (plugin.json's skills, else skills/), and ~/.gemini/config/skills.json inherits it. agy outside T3
# finds each of those skills at the one path it already had, and loads it once. A skills.json that is not a JSON object
# is the user's and stays, with a line. Sets changed when it wrote.
agy_skills() {
  local cfg=$HOME/.gemini/config want=$home/agy-skills.json entries='[]' rec name dir list new
  for rec in "$home"/plugins/agy-*; do
    name=${rec##*/agy-}
    dir=$cfg/plugins/$name
    [ -d "$dir/skills" ] || continue
    list=$(for f in .antigravity-plugin/plugin.json plugin.json .claude-plugin/plugin.json; do
      [ ! -f "$dir/$f" ] || cat "$dir/$f"
    done | jq -cs '[.[] | objects | .skills | arrays] | first // null' 2>/dev/null) || list=null
    entries=$(jq -c --arg dir "$dir" --argjson list "${list:-null}" '. + if $list == null then [{path: "\($dir)/skills"}]
      else $list | map(sub("^\\./"; "") | split("/")) | group_by(.[:-1]) |
        map({path: "\($dir)/\(.[0][:-1] | join("/"))", include_only: map(.[-1])}) end' <<<"$entries")
  done
  new=$(jq -n --argjson e "$entries" '{entries: $e}')
  if [ "$new" != "$(cat "$want" 2>/dev/null)" ]; then
    printf '%s\n' "$new" > "$want"
    echo "agy: $want names $(jq length <<<"$entries") directories of its plugins' skills, for agy in T3"
    changed=1
  fi
  mkdir -p "$cfg"
  # An empty file is no settings yet: jq reads nothing from it and succeeds.
  if [ ! -e "$cfg/skills.json" ] || ! grep -q '[^[:space:]]' "$cfg/skills.json"; then
    jq -n --arg p "$want" '{inherits: [{path: $p}]}' > "$cfg/skills.json"
  elif jq -e --arg p "$want" 'any(.inherits[]?; .path == $p)' "$cfg/skills.json" >/dev/null 2>&1; then
    return 0
  elif new=$(jq --arg p "$want" 'if type == "object" then .inherits = (.inherits // []) + [{path: $p}] else error end' \
    "$cfg/skills.json" 2>/dev/null); then
    printf '%s\n' "$new" > "$cfg/skills.json"
  else
    echo "!! $cfg/skills.json is not a JSON object with an inherits list, so it is left alone and agy in T3 has no plugin's skills"
    return 0
  fi
  echo "agy: $cfg/skills.json inherits $want"
  changed=1
}
# The sets of skills of box/plugins.toml (tstack), for Claude Code, Codex and agy: no plugin, but a copy of each
# skills/<name>/ of the repository at a commit, with the files beside its SKILL.md. agy reads user skills from
# ~/.gemini/config/skills/<name>/. kitchen.py skills prints one line a set: name, repository, branch and
# commit. Each copy holds the marker .kitchen-skill: the set, the commit, and the version of its files as skill_version
# computes it. A Launch replaces or removes only a copy whose files still have that version; one without the marker, of
# another set, or changed since it was put there is someone's own and stays, with a line. What a harness was last given
# is in ~/.kitchen-setup/plugins/<harness>-<set>: the commit, then the set's skills, a name a line.
skills_dir() {
  case $1 in
    claude) echo "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/skills" ;;
    codex) echo "${CODEX_HOME:-$HOME/.codex}/skills" ;;
    *) echo "$HOME/.gemini/config/skills" ;;
  esac
}
# skillset_marker <commit> <version>
skillset_marker() {
  printf '# written by box/box.sh from %s; a Launch replaces or removes this skill only while its files are as it put them\nset=%s\ncommit=%s\nversion=%s\n' \
    "$p_repo" "$p_name" "$1" "$2"
}
# skillset_ours <dir>   whether dir is a copy of p_name, as the Box put it there. A line says why it is not.
skillset_ours() {
  local m=$1/.kitchen-skill
  if [ ! -f "$m" ]; then
    echo "!! $1 has no .kitchen-skill, so it is someone's own and left as it is"
  elif ! grep -qxF "set=$p_name" "$m"; then
    echo "!! $1 is not $p_name's, so it is left as it is"
  elif ! grep -qxF "version=$(skill_version "$1" .kitchen-skill)" "$m"; then
    echo "!! $1 was changed after the Box put it there, so it is left as it is"
  else
    return 0
  fi
  return 1
}
# skillset_put <from> <dir> <commit>   the skill at from becomes dir, with the marker, unless dir is someone's own. Sets
# put when the skill's files changed.
skillset_put() {
  local version new
  version=$(skill_version "$1" .kitchen-skill)
  if [ -e "$2" ]; then
    skillset_ours "$2" || return 0
    if grep -qxF "version=$version" "$2/.kitchen-skill"; then
      skillset_marker "$3" "$version" > "$2/.kitchen-skill"
      return 0
    fi
  fi
  new=$(mktemp -d "${2%/*}/.${2##*/}.new-XXXXXX") || return 1
  chmod 755 "$new"
  if ! { cp -R "$1/." "$new/" && skillset_marker "$3" "$version" > "$new/.kitchen-skill"; }; then
    rm -rf "$new"
    return 1
  fi
  rm -rf "$2" && mv "$new" "$2" || return 1
  put=1
}
# skillset_drop <harness> [<name>...]   takes each copy of p_name that is as the Box put it out of the harness, but the
# named ones. Sets changed when it did.
skillset_drop() {
  local h=$1 m dir keep=" ${*:2} "
  for m in "$(skills_dir "$h")"/*/.kitchen-skill; do
    { [ -f "$m" ] && grep -qxF "set=$p_name" "$m"; } || continue
    dir=${m%/*}
    [[ $keep != *" ${dir##*/} "* ]] || continue
    skillset_ours "$dir" || continue
    rm -rf "$dir" || continue
    echo "$h: $p_name's ${dir##*/} removed"
    changed=1
  done
}
# skillset_version <harness>   the commit of p_name the harness was last given; empty for none
skillset_version() { head -1 "$home/plugins/$1-$p_name" 2>/dev/null || true; }
# skillset_current <harness> <commit>   whether the harness was given p_name at the commit and still has each skill
skillset_current() {
  local name rec=$home/plugins/$1-$p_name
  [ "$(skillset_version "$1")" = "$2" ] || return 1
  while IFS= read -r name; do
    [ -e "$(skills_dir "$1")/$name" ] || return 1
  done < <(tail -n +2 "$rec")
}
# skillset_sync <commit>   p_name at the commit, in each harness that does not have it. One fetch of the commit serves
# all. A failure is a line, and the harness keeps what it had.
skillset_sync() {
  local commit=$1 h tmp d name names=() need=() before ok put
  for h in "${present[@]}"; do skillset_current "$h" "$commit" || need+=("$h"); done
  [ "${#need[@]}" -gt 0 ] || return 0
  tmp=$(mktemp -d)
  # shellcheck disable=SC2016 # sh expands them
  if ! try "git fetch $p_repo ${commit:0:7}" sh -c 'git init -q "$1" && git -C "$1" fetch -q --depth 1 "https://github.com/$2.git" "$3" &&
    git -C "$1" -c advice.detachedHead=false checkout -q "$3"' sh "$tmp/src" "$p_repo" "$commit"; then
    rm -rf "$tmp"
    return 1
  fi
  for d in "$tmp/src/skills"/*/; do
    name=${d%/}
    name=${name##*/}
    [[ $name =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] && [ -f "$d/SKILL.md" ] && names+=("$name")
  done
  if [ "${#names[@]}" -eq 0 ]; then
    echo "!! $p_repo has no skills/<name>/SKILL.md at ${commit:0:7}"
    plugin_failed=1
    rm -rf "$tmp"
    return 1
  fi
  for h in "${need[@]}"; do
    before=$(skillset_version "$h")
    ok=1 put=''
    mkdir -p "$(skills_dir "$h")" "$home/plugins"
    for name in "${names[@]}"; do
      skillset_put "$tmp/src/skills/$name" "$(skills_dir "$h")/$name" "$commit" || {
        echo "!! $h: $p_name's $name could not be copied"
        plugin_failed=1 ok=''
      }
    done
    skillset_drop "$h" "${names[@]}"
    [ -n "$ok" ] || continue
    printf '%s\n' "$commit" "${names[@]}" > "$home/plugins/$h-$p_name"
    if [ "$before" != "$commit" ]; then
      before=${before:0:7}
      echo "$h: $p_name ${before:-none} → ${commit:0:7}"
      changed=1
    elif [ -n "$put" ]; then
      echo "$h: $p_name ${commit:0:7}, its missing skills put back"
      changed=1
    fi
  done
  rm -rf "$tmp"
}
# plugins <image|update> [<name>]   with a name, the step for that entry alone (box.sh pack). The step holds
# ~/.kitchen-setup/plugins.lock, so a Launch and sc-skills never run it at once; it waits for the other one at most its
# budget. A Launch reads the choices of ~/.kitchen-setup/packs.json (sc-skills) after kitchen-setup.toml's; the image
# has every entry.
plugins() {
  local mode=$1 only=${2:-} h present=() list sets all='' all_sets='' before after ref changed='' sheets packs none_asked='' target
  plugin_failed='' plugins_stalled=''
  if [ "$mode" = image ]; then
    plugin_timeout=900
    plugin_budget=86400
    step "plugins: box/plugins.toml's plugins at their pins, for the agents on this Box"
    sheets=/dev/null packs=/dev/null
  else
    plugin_timeout=${BOX_PLUGIN_TIMEOUT:-90}
    plugin_budget=${BOX_PLUGIN_BUDGET:-300}
    if [ -n "$only" ]; then
      step "plugins: $only as this Box and kitchen-setup.toml have it, at its latest release, for the agents on this Box"
    else
      step "plugins: box/plugins.toml's plugins at their latest release, for the agents on this Box"
    fi
    sheets=$home/kitchen-setup.toml packs=$home/packs.json
  fi
  plugins_deadline=$((SECONDS + plugin_budget))
  mkdir -p "$home"
  # plugins_lock is the descriptor of plugins.lock. Every agent and network command of the step runs through try or
  # ls_remote, which close it for that command, so a process one leaves running (a Codex app-server) never holds the
  # lock past the step.
  exec {plugins_lock}> "$home/plugins.lock"
  if ! flock -w "$plugin_budget" "$plugins_lock"; then
    echo "!! another plugin step held $home/plugins.lock for ${plugin_budget}s, so this one is left out"
    exec {plugins_lock}>&-
    plugin_failed=1 outcome=failed
    [ "$mode" != image ] || exit 1
    return 0
  fi
  for h in claude codex agy; do ! command -v "$h" >/dev/null || present+=("$h"); done
  # The second read warns of nothing new: the first printed what kitchen-setup.toml and packs.json have wrong.
  if ! list=$(python3 "$home/box/kitchen.py" plugins "$home/box/plugins.toml" "$sheets" "$packs") ||
    ! sets=$(python3 "$home/box/kitchen.py" skills "$home/box/plugins.toml" "$sheets" "$packs" 2>/dev/null); then
    echo "!! the plugins could not be read, so none is installed, updated or removed"
    plugin_failed=1
    list='' sets=''
  elif [ -z "$list$sets" ] && [ -z "$only" ]; then
    echo "no plugin is asked for"
    none_asked=1
  fi
  # A Launch also takes out the plugins of the registry that the repository or this Box leaves out.
  if [ "$mode" != image ] && [ -z "$plugin_failed" ]; then
    all=$(python3 "$home/box/kitchen.py" plugins "$home/box/plugins.toml" /dev/null) || all=''
    all_sets=$(python3 "$home/box/kitchen.py" skills "$home/box/plugins.toml" /dev/null) || all_sets=''
  fi
  if [ -n "$only" ]; then
    list=$(awk -F'\t' -v n="$only" '$1 == n' <<<"$list")
    sets=$(awk -F'\t' -v n="$only" '$1 == n' <<<"$sets")
    all=$(awk -F'\t' -v n="$only" '$1 == n' <<<"$all")
    all_sets=$(awk -F'\t' -v n="$only" '$1 == n' <<<"$all_sets")
    if [ -z "$plugin_failed$all$all_sets" ]; then
      echo "!! $home/box/plugins.toml has no entry $only"
      plugin_failed=1
    fi
  fi
  while IFS=$'\t' read -r p_name p_id p_repo p_version p_prefix p_agy p_codex; do
    [ -n "$p_name" ] || continue
    [ "$p_prefix" != - ] || p_prefix=''
    p_mkt=${p_id#*@}
    latest=''
    [ "${#present[@]}" -eq 0 ] || pack_hook before
    if [ "$mode" != image ] && [ "${#present[@]}" -gt 0 ] && ! latest_tag; then
      if [ -z "$plugins_stalled" ]; then
        echo "!! $p_name's releases at $p_repo could not be listed"
        plugin_failed=1
      fi
      continue
    fi
    for h in "${present[@]}"; do
      [ "$h" != agy ] || [ "$p_agy" != - ] || continue
      before=$("${h}_version")
      if [ "$mode" = image ]; then
        [ "$before" != "$p_version" ] || continue
        ref=$p_version
      else
        [ "$before" != "$latest" ] || continue
        ref=$latest
      fi
      if [ "$h" = agy ]; then
        agy_sync "$ref" || continue
      else
        "${h}_sync" "$p_prefix$ref" || continue
      fi
      after=$("${h}_version")
      if [ -z "$after" ]; then
        echo "!! $h: $p_name is not there after its install"
        plugin_failed=1
      elif [ "$after" != "$before" ]; then
        echo "$h: $p_name ${before:-none} → $after"
        changed=1
      fi
    done
    pack_hook after
  done <<<"$list"
  while IFS=$'\t' read -r p_name p_id p_repo p_version p_prefix p_agy p_codex; do
    [ -n "$p_name" ] || continue
    grep -q "^$p_name"$'\t' <<<"$list" && continue
    p_mkt=${p_id#*@}
    for h in "${present[@]}"; do
      plugin_remove "$h"
      pack_hook removed "$h"
    done
  done <<<"$all"
  [[ " ${present[*]} " != *" agy "* ]] || agy_skills
  while IFS=$'\t' read -r p_name p_repo p_branch p_commit; do
    [ -n "$p_name" ] && [ "${#present[@]}" -gt 0 ] || continue
    if [ "$mode" = image ]; then
      target=$p_commit
    else
      ls_remote "refs/heads/$p_branch" || continue
      target=$(awk -v r="refs/heads/$p_branch" '$2 == r { print $1 }' <<<"$out")
      if ! [[ $target =~ ^[0-9a-f]{40}$ ]]; then
        echo "!! $p_name's branch $p_branch at $p_repo could not be read"
        plugin_failed=1
        continue
      fi
    fi
    skillset_sync "$target" || true
  done <<<"$sets"
  while IFS=$'\t' read -r p_name p_repo p_branch p_commit; do
    [ -n "$p_name" ] || continue
    grep -q "^$p_name"$'\t' <<<"$sets" && continue
    # Only a harness that was given the set: a skill the user changed stays, with its line once.
    for h in "${present[@]}"; do
      [ -e "$home/plugins/$h-$p_name" ] || continue
      skillset_drop "$h"
      rm -f "$home/plugins/$h-$p_name"
    done
  done <<<"$all_sets"
  exec {plugins_lock}>&-
  if [ "$mode" = image ] && [ -n "$plugin_failed" ]; then
    echo "box.sh: a plugin did not install (above)" >&2
    exit 1
  fi
  if [ -n "$changed$plugin_failed" ]; then :; elif [ -n "$none_asked" ]; then skipped; else already; fi
}

# T3's built-in browser (#561) is a headless Chrome. T3 downloads it on first use into
# ~/.t3/tools/chrome-headless-shell/<platform>/<version>/, and `t3 browser setup` readies the host for it: an AppArmor
# profile where the kernel restricts user namespaces, which a container Box's kernel does not show it, and Chrome's
# libraries and fonts by apt. The setup checks the first Chrome it finds under ~/.t3/tools, whichever T3 runs it, and
# installs its own T3's list. The image build does all of it: the packages, T3's runtime, the Chrome box/browser.tsv
# pins for the image's T3, verified as T3 verifies it, then the setup. It leaves a note, ~/.kitchen-setup/browser-ready,
# of the package list and the T3 versions the setup ran for. A Launch compares only the note. When it lacks a line,
# on an older Box or with another T3, `box.sh browser` installs what is missing in the background, and writes the
# note when it is done.
browser_note=$home/browser-ready
browser_log=$home/browser.log
browser_platform() { case $(uname -m) in x86_64 | amd64) echo linux64 ;; aarch64 | arm64) echo linux-arm64 ;; esac; }
# browser_note_lines <t3 version...>   the lines a note of a Box set up for these versions holds
# browser_pin <t3 version>   box/browser.tsv's row for that T3 on this platform: <chrome> TAB <platform> TAB <bytes>
# TAB <sha256>. A T3 newer than box/browser.tsv, as every Launch may bring, has its pins read from its runtime, where T3
# keeps them, as scripts/t3-chrome-pins.sh reads them. Else nothing.
browser_pin() {
  local row runtime=$HOME/.t3/runtime/versions/$1/t3
  row=$(awk -F'\t' -v t="$1" -v p="$(browser_platform)" '$1 == t && $3 == p { print $2 "\t" $3 "\t" $4 "\t" $5 }' "$home/box/browser.tsv")
  if [ -z "$row" ] && [ -f "$runtime" ]; then
    # shellcheck disable=SC2016 # the backquotes are T3's own, in its JavaScript
    row=$(LC_ALL=C grep -aoE '`[0-9]+(\.[0-9]+){3}`,[A-Za-z_$][A-Za-z0-9_$]*=\{linux64:\{bytes:0x[0-9a-f]+,sha256:`[0-9a-f]{64}`\},"linux-arm64":\{bytes:0x[0-9a-f]+,sha256:`[0-9a-f]{64}`\}' "$runtime" 2>/dev/null |
      sed -n 1p | python3 -c '
import re, sys
s = sys.stdin.read()
m = re.match(r"`([0-9.]+)`", s)
for platform, size, sha in re.findall(r"\"?(linux64|linux-arm64)\"?:\{bytes:0x([0-9a-f]+),sha256:`([0-9a-f]{64})`", s):
    if m and platform == sys.argv[1]:
        print(m.group(1), platform, int(size, 16), sha, sep="\t")' "$(browser_platform)" 2>/dev/null || true)
  fi
  printf '%s\n' "$row" | sed '/^$/d'
}
# browser_executable <t3 version>   where T3 finds the Chrome box/browser.tsv pins for it, or nothing
browser_executable() {
  local chrome platform
  IFS=$'\t' read -r chrome platform _ <<<"$(browser_pin "$1")"
  [ -z "$chrome" ] || echo "$HOME/.t3/tools/chrome-headless-shell/$platform/$chrome/chrome-headless-shell"
}
browser_note_lines() {
  local v exe
  echo "packages $(printf '%s' "$browser_packages" | sha256sum | cut -c1-64)"
  for v in "$@"; do
    echo "t3 $v"
    exe=$(browser_executable "$v")
    [ -z "$exe" ] || echo "chrome $exe"
  done
}
# browser_ready <t3 version...>   0 when the note has every line those versions need, and each Chrome it names is there
browser_ready() {
  local line
  [ $# -gt 0 ] && [ -f "$browser_note" ] || return 1
  while read -r line; do
    grep -qxF "$line" "$browser_note" || return 1
    [ "${line%% *}" != chrome ] || [ -x "${line#chrome }" ] || return 1
  done < <(browser_note_lines "$@")
}
# browser_chrome <t3 version>   the Chrome that box/browser.tsv pins for that T3, in the place T3 looks, checked as T3
# checks its download: its size and sha256. It is unpacked beside its place and renamed into it, as T3 does, so no
# half of it is ever there. It must start, which needs every library. 1 and a line when it cannot.
browser_chrome() {
  local v=$1 chrome platform bytes sha dir tmp url
  IFS=$'\t' read -r chrome platform bytes sha <<<"$(browser_pin "$v")"
  [ -n "$chrome" ] || { echo "box/browser.tsv pins no Chrome for T3 $v on $(uname -m)"; return 1; }
  dir=$HOME/.t3/tools/chrome-headless-shell/$platform/$chrome
  if [ ! -x "$dir/chrome-headless-shell" ]; then
    url=https://storage.googleapis.com/chrome-for-testing-public/$chrome/$platform/chrome-headless-shell-$platform.zip
    mkdir -p "${dir%/*}" || return 1
    # What a run that was killed left.
    rm -rf "${dir%/*}"/.kitchen-install-*
    tmp=$(mktemp -d "${dir%/*}/.kitchen-install-XXXXXX") || return 1
    # A download that stalls for a minute ends, so no run waits for ever.
    curl -fsSL --retry 3 --speed-limit 10000 --speed-time 60 -o "$tmp/chrome.zip" "$url" ||
      { rm -rf "$tmp"; echo "$url did not download"; return 1; }
    if [ "$(stat -c %s "$tmp/chrome.zip")" != "$bytes" ] || ! echo "$sha  $tmp/chrome.zip" | sha256sum -c --quiet >/dev/null 2>&1; then
      rm -rf "$tmp"; echo "$url is not the Chrome T3 $v pins: its size or sha256 differ"; return 1
    fi
    unzip -q "$tmp/chrome.zip" "chrome-headless-shell-$platform/*" -d "$tmp" || { rm -rf "$tmp"; echo "$url does not unpack"; return 1; }
    rm -rf "$dir"
    mv "$tmp/chrome-headless-shell-$platform" "$dir" || { rm -rf "$tmp"; echo "Chrome $chrome did not move into ~/.t3/tools"; return 1; }
    rm -rf "$tmp"
    echo "Chrome $chrome for T3 $v in ~/.t3/tools"
  fi
  "$dir/chrome-headless-shell" --version >/dev/null 2>&1 || { echo "Chrome $chrome does not start: a library is missing"; return 1; }
}
# browser_needs_root <runtime>   0 when its setup, run as the user, would change the host
browser_needs_root() {
  local out rc=0
  out=$(cd / && "$1" browser setup --base-dir "$HOME/.t3" 2>&1) || rc=$?
  if [ "$rc" != 0 ]; then
    echo "!! t3 browser setup of T3 $v failed (exit $rc): $(tail -1 <<<"$out")"
    outcome=failed
    return 1
  fi
  grep -q 'This needs root' <<<"$out" || return 1
  echo "T3 $v: $(grep -v -e '^[[:space:]]*$' -e 'This needs root' -e 'browser setup' <<<"$out" | tr '\n' ' ')"
}
# not_mine   what under ~/.t3 the login user does not own, one path a line. A worktree's Docker data may be another
# user's on purpose, so the setup gives back only what a root run added. A directory it cannot read is no failure.
not_mine() { { find "$HOME/.t3" -xdev ! -uid "$(id -u)" 2>/dev/null || true; } | sort; }
# browser_setup <t3 version...>   `t3 browser setup` of each version's runtime: as the user, under sudo only when it
# says "This needs root", then as the user again. What the root run left under ~/.t3 goes back to the user. A failure
# is a !! line and sets outcome failed. Writes the note when every version's setup ran and found nothing missing.
browser_setup() {
  local v bin out rc before added was ran=''
  for v in "$@"; do
    bin=$HOME/.t3/runtime/versions/$v/t3
    if [ ! -x "$bin" ]; then
      echo "!! T3 $v has no runtime in ~/.t3/runtime/versions yet: its first start downloads it, the next Launch sets it up"
      outcome=failed
      continue
    fi
    was=$outcome
    if browser_needs_root "$bin"; then
      before=$(not_mine)
      rc=0
      out=$(cd / && sudo env DEBIAN_FRONTEND=noninteractive "$bin" browser setup --base-dir "$HOME/.t3" 2>&1) || rc=$?
      added=$(comm -13 <(printf '%s\n' "$before") <(not_mine))
      if [ -z "$added" ]; then
        :
      elif tr '\n' '\0' <<<"$added" | sudo xargs -0 chown -h "$(id -u):$(id -g)"; then
        echo "what the setup left under ~/.t3 belongs to $(id -un) again"
      else
        echo "!! what the setup left under ~/.t3 is not $(id -un)'s: $(head -1 <<<"$added")"
        outcome=failed
      fi
      if [ "$rc" != 0 ]; then
        echo "!! t3 browser setup of T3 $v as root failed (exit $rc): $(tail -1 <<<"$out")"
        outcome=failed
      elif browser_needs_root "$bin"; then
        echo "!! t3 browser setup of T3 $v ran as root and still finds the above missing: $(tail -1 <<<"$out")"
        outcome=failed
      elif [ "$outcome" = "$was" ]; then
        tail -1 <<<"$out"
      fi
    fi
    [ "$outcome" != "$was" ] || ran+=" $v"
  done
  [ "$outcome" != failed ] || return 0
  # shellcheck disable=SC2086 # one version a word
  browser_note_lines $ran > "$browser_note.new" && mv "$browser_note.new" "$browser_note"
}

# The image build's step browser: the packages, T3's runtime, its Chrome and the setup, else the build stops: an
# image without them would make every Box do it.
image_browser() {
  step "browser: T3's built-in browser, complete: its packages, T3's runtime, the Chrome it pins and t3 browser setup"
  local v
  rm -f "$browser_note"
  apt_install "$browser_packages" --no-install-recommends ||
    { echo "box.sh: the packages of T3's browser did not install (above)" >&2; exit 1; }
  v=$(cd && mise current npm:t3 2>/dev/null || true)
  [ -n "$v" ] || { echo "box.sh: no T3 is installed, so T3's browser cannot be set up" >&2; exit 1; }
  # The npm package is a launcher that downloads T3's runtime on its first run.
  [ -x "$HOME/.t3/runtime/versions/$v/t3" ] || (cd && t3 --version >/dev/null) ||
    { echo "box.sh: T3 $v's runtime did not download (above)" >&2; exit 1; }
  # A T3 that neither box/browser.tsv nor its runtime names a Chrome for downloads its own on first use.
  if [ -z "$(browser_pin "$v")" ]; then
    echo "!! neither box/browser.tsv nor T3 $v's runtime names its Chrome: T3 downloads it on first use"
  else
    browser_chrome "$v" >&2 || { echo "box.sh: T3's browser is not in the image (above)" >&2; exit 1; }
  fi
  browser_setup "$v"
  [ "$outcome" != failed ] || { echo "box.sh: t3 browser setup did not finish (above)" >&2; exit 1; }
  browser_ready "$v" || { echo "box.sh: t3 browser setup left no note" >&2; exit 1; }
}

# box.sh browser [<port>]: what a Launch starts in the background when the note lacks a line. Each run begins with a
# dated line in browser.log, and its !! lines are what the next Launch reports.
if [ "${1:-}" = browser ]; then
  one_stream
  outcome='done'
  echo "-- browser $(date -u +%FT%TZ)"
  # A note is only ever the word of a run that went through: until this one does, the Box is not set up.
  rm -f "$browser_note"
  # An agent or the repository's setup may hold apt's lock while this runs: it waits for it a while.
  if ! apt_install "$browser_packages" "--no-install-recommends -o DPkg::Lock::Timeout=300"; then
    echo "!! the packages of T3's browser did not install: the next Launch tries again"
    outcome=failed
  fi
  mapfile -t versions < <({ curl -fs -m 3 "http://127.0.0.1:${2:-0}/.well-known/t3/environment" | jq -r '.serverVersion // empty' 2>/dev/null || true
    t3_installed_version; } | awk 'NF && !seen[$0]++')
  [ "${#versions[@]}" -gt 0 ] || { echo "!! no T3 is installed"; exit 0; }
  # A T3 installed after the one that serves has no runtime until it first runs: the npm launcher downloads it, as the
  # step tools does, while the old T3 serves.
  installed_t3=$(t3_installed_version)
  if [ -n "$installed_t3" ] && [ ! -x "$HOME/.t3/runtime/versions/$installed_t3/t3" ]; then
    # A download that never ends would hold the unit, and every Launch after, for ever.
    (cd && tool_env timeout 900 mise exec "npm:t3@$installed_t3" -- t3 --version >/dev/null) || echo "!! T3 $installed_t3's runtime did not download"
  fi
  # The Chrome each T3 pins, as the image has it, so T3 downloads nothing on first use.
  for v in "${versions[@]}"; do
    [ -n "$(browser_pin "$v")" ] || continue
    if out=$(browser_chrome "$v"); then
      [ -z "$out" ] || echo "$out"
    else
      # What it did, then why it stopped: the last line.
      sed '$s/^/!! /' <<<"$out"
      outcome=failed
    fi
  done
  browser_setup "${versions[@]}"
  [ "$outcome" = failed ] || echo "T3's browser is ready for T3 ${versions[*]}"
  exit 0
fi

if [ "${1:-}" = tools ]; then
  one_stream
  tools
  plugins image
  image_browser
  end
  exit 0
fi

# The step plugins alone, as a Launch runs it.
if [ "${1:-}" = plugins ]; then
  one_stream
  plugins update
  end
  exit 0
fi

# The step plugins for one entry of box/plugins.toml (sc-skills). Exit 1 when a command of it failed: the choice holds,
# and the next Launch, or this again, tries once more.
if [ "${1:-}" = pack ]; then
  one_stream
  if ! [[ ${2:-} =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]]; then
    echo "box.sh pack: ${2:-<name>} is not the name of an entry of box/plugins.toml" >&2
    exit 2
  fi
  plugins update "$2"
  end
  [ -z "$plugin_failed" ]
  exit
fi

# The packs of box/plugins.toml as this Box has them (sc-skills): pack, on or off, why (default, kitchen-setup.toml or
# this Box), and per agent on the Box the version it has, or the commit of a set of skills; "-" for none.
if [ "${1:-}" = packs ]; then
  rows=$(python3 "$home/box/kitchen.py" packs "$home/box/plugins.toml" "$home/kitchen-setup.toml" "$home/packs.json") || exit 1
  present=()
  for h in claude codex agy; do ! command -v "$h" >/dev/null || present+=("$h"); done
  printf '%-18s %-4s %-19s' PACK ON WHY
  for h in "${present[@]}"; do printf ' %-10s' "$h"; done
  printf '\n'
  while IFS=$'\t' read -r p_name state why p_id; do
    p_mkt=${p_id#*@}
    printf '%-18s %-4s %-19s' "$p_name" "$state" "$why"
    for h in "${present[@]}"; do
      if [ "$p_id" = - ]; then v=$(skillset_version "$h" | cut -c1-7); else v=$("${h}_version"); fi
      printf ' %-10s' "${v:--}"
    done
    printf '\n'
  done <<<"$rows"
  exit 0
fi

# codex_rest   ~/.codex/config.toml without the Launch's part: every top-level model_provider (a second one makes Codex
# refuse the file; one inside a table, a profile's, is the user's and stays) and the table [model_providers.proxy]. What
# Codex wrote there (marketplaces, plugins) is as it was. The Launch puts its key first: TOML takes a top-level key only
# before the first table.
codex_rest() {
  awk '/^\[/ { top = 0; drop = ($0 == "[model_providers.proxy]") }
    BEGIN { top = 1 }
    !drop && !(top && /^[ \t]*model_provider[ \t]*=/) { print }' \
    "$HOME/.codex/config.toml" 2>/dev/null | sed '/./,$!d' || true
}
# codex_proxied   whether ~/.codex/config.toml holds what a Launch with a proxy wrote
codex_proxied() {
  awk '/^\[/ { top = 0 } BEGIN { top = 1 }
    top && /^[ \t]*model_provider[ \t]*=[ \t]*"proxy"/ { found = 1 }
    $0 == "[model_providers.proxy]" { found = 1 }
    END { exit !found }' "$HOME/.codex/config.toml" 2>/dev/null
}
agy_settings=$HOME/.gemini/antigravity-cli/settings.json
# proxy_out   takes what a Launch with a proxy wrote out of Codex's and agy's settings: it would send the agents to that
# proxy, with a key the Box no longer has. Codex's own tables stay; the settings file of agy goes when the provider is
# all it holds. Names what it changed, and sets wrote.
proxy_out() {
  local rest
  if codex_proxied; then
    rest=$(codex_rest)
    if [ -n "$rest" ]; then printf '%s\n' "$rest" > "$HOME/.codex/config.toml"; else rm "$HOME/.codex/config.toml"; fi
    echo "removed the model proxy from $HOME/.codex/config.toml"
    wrote=1
  fi
  if [ "$(jq -r '.modelProvider // ""' "$agy_settings" 2>/dev/null)" = gemini ]; then
    rest=$(jq -c 'del(.modelProvider)' "$agy_settings")
    if [ "$rest" = '{}' ]; then rm "$agy_settings"; else jq . <<<"$rest" > "$agy_settings.new" && mv "$agy_settings.new" "$agy_settings"; fi
    echo "removed the model proxy from $agy_settings"
    wrote=1
  fi
}

# Compaction in the thread (README.md, "Compaction in the thread"): a large context is summarized where it is, and no new
# thread starts. Claude Code gets box/bin/compact-handoff as its PreCompact hook and an autoCompactWindow of 400k,
# unless autoCompactWindow holds a value the Box did not write, recorded in ~/.kitchen-setup/claude-compact-window.
# The user's own hooks stay. Codex and agy compact on their own. An earlier Launch gave all three the context meter, a
# hook that is gone from box/bin: it is taken out.
compaction_step() {
  local settings=${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json given=$home/claude-compact-window was new window=400000
  local codex_hooks=${CODEX_HOME:-$HOME/.codex}/hooks.json agy_hooks=$HOME/.gemini/config/hooks.json
  step "compaction: Claude Code compacts in the thread, at 400k tokens and as a handoff"
  wrote=''
  was=$(cat "$given" 2>/dev/null) || was=''
  [[ $was =~ ^[0-9]+$ ]] || was=null
  mkdir -p "${settings%/*}"
  new=$(mktemp)
  # shellcheck disable=SC2016 # $c, $w and $was are jq's
  if { cat "$settings" 2>/dev/null || true; } | jq -s --arg c "$home/box/bin/compact-handoff" \
    --argjson w "$window" --argjson was "$was" '(.[0] // {})
    | .hooks = ((.hooks // {}) | map_values(map(.hooks |= map(select((.command // "")
        | endswith("/box/bin/context-meter claude") or endswith("/box/bin/compact-handoff") | not)) | select(.hooks != [])))
      # Added back before the empty events go, so PreCompact keeps its place among the hooks herdr and the user add.
      | .PreCompact += [{hooks: [{type: "command", command: $c}]}]
      | with_entries(select(.value != [])))
    | if .autoCompactWindow == null or .autoCompactWindow == $was then .autoCompactWindow = $w else . end' \
    > "$new" 2>/dev/null; then
    put "$settings" < "$new"
    if [ "$(jq .autoCompactWindow "$settings")" = "$window" ]; then
      [ "$was" = "$window" ] || echo "$window" > "$given"
    else
      echo "Claude Code's autoCompactWindow in $settings is the user's own, $(jq .autoCompactWindow "$settings"), and stays"
    fi
  else
    echo "!! $settings is not a JSON object, so it is left alone and Claude Code compacts by its own defaults"
  fi
  # Codex trusts a hook by its place in the file, so a meter before a hook of the user's leaves an empty group there.
  if grep -qs '/box/bin/context-meter codex"' "$codex_hooks" && jq '.hooks |= (map_values(
      map(if any(.hooks[]?; (.command // "") | endswith("/box/bin/context-meter codex")) then
        .hooks |= map(select((.command // "") | endswith("/box/bin/context-meter codex") | not)) else . end)
      | until(length == 0 or .[-1].hooks != []; .[:-1])) | with_entries(select(.value != [])))' \
      "$codex_hooks" > "$new" 2>/dev/null; then
    put "$codex_hooks" < "$new"
    echo "codex: the context meter is out of $codex_hooks"
  fi
  if grep -qs '"kitchen-context-meter"' "$agy_hooks" && jq 'del(.["kitchen-context-meter"])' "$agy_hooks" > "$new" 2>/dev/null; then
    put "$agy_hooks" < "$new"
    echo "agy: the context meter is out of $agy_hooks"
  fi
  rm -rf "$new" "$home/meter"
  [ -n "$wrote" ] || already
}

# A Repository image is the saved disk of a Box a Launch set up (docs/spec/box-caches.md, part B), and every Box made
# from it is someone else's. generalize takes out what that Launch left: its secrets and records, the launcher's git
# name, T3's state, the agents' sessions and sign-ins, the shells' histories, cached credentials, and the journal, which
# may hold what a program printed. What the setup made stays: the clone, the tools, the plugins, the skills, the
# instructions. The next Launch sends its own. Reads no secret.
# gone <path...>   removes each that is there and names it. Sets removed when it removed one.
gone() {
  local p
  for p in "$@"; do
    [ -e "$p" ] || [ -L "$p" ] || continue
    rm -rf "$p"
    echo "removed $p"
    removed=1
  done
}
# An image keeps what generalize could not take out, so a step that failed fails generalize, and the bake saves no image.
generalize() {
  local unit=kitchen-t3.service keep=kitchen-t3-keep.target units f before after dconf=$HOME/.docker/config.json failed=''
  t3_guard "box.sh generalize"
  export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
  # First, so T3 and the agents it started write nothing after. Disabled too: a T3 that started at the image's first
  # boot would have no Launch's environment, and the Launch's step t3 leaves a T3 that answers. Disabled, that step
  # enables it and starts it with the Launch's environment. A Box without the user's systemd has nothing to stop.
  # The keeper goes in the same job, or it starts T3 again. systemctl disables nothing when one unit it names has no
  # file, so a Box from before the keeper names the unit alone.
  step "t3: $keep and $unit stopped and disabled, T3's userdata removed; its runtime stays"
  removed=''
  # The browser's setup in the background may be in the middle of apt: it ends first, or no image is saved.
  local waited=0
  while systemctl --user -q is-active kitchen-browser.service 2>/dev/null; do
    if [ "$waited" -ge 600 ]; then
      echo "!! kitchen-browser.service still runs after 10 minutes: an image now could hold a half-done apt"
      outcome=failed failed=1
      break
    fi
    [ "$waited" != 0 ] || echo "waiting for T3's browser setup, kitchen-browser.service, to end"
    sleep 1
    waited=$((waited + 1))
  done
  units=("$unit")
  [ ! -e "$HOME/.config/systemd/user/$keep" ] || units=("$keep" "$unit")
  if systemctl --user -q is-enabled "${units[@]}" 2>/dev/null || systemctl --user -q is-active "${units[@]}" 2>/dev/null; then
    systemctl --user -q disable --now "${units[@]}"
    echo "${units[*]} stopped and disabled"
    removed=1
  fi
  # userdata holds the pairings, threads, sessions, settings, and T3's secret store with the Antigravity key.
  gone "$HOME/.t3/userdata"
  [ -n "$removed" ] || already

  step "kitchen-setup: the Launch's secrets and records in $home; box and shell.sh stay"
  removed=''
  # env and agent.env stay, empty: shell.sh sources both in every shell, before the next Launch writes them.
  for f in "$home/env" "$home/agent.env"; do
    [ -s "$f" ] || continue
    : > "$f"
    echo "emptied $f"
    removed=1
  done
  if [ -f "$home/kitchen-mcp/bridge.py" ] && codex mcp get kitchen --json 2>/dev/null |
    jq -e --arg bridge "$home/kitchen-mcp/bridge.py" '.transport.command == "python3" and .transport.args == [$bridge]' >/dev/null; then
    codex mcp remove kitchen
  fi
  gone "$home"/{.env,github-renewal,github-refresh,jot-token,kitchen-mcp,t3-antigravity-key,ports-opened,t3.log,t3.log.1,ghcr-login,browser.log} \
    "$home"/{kitchen-setup.toml,github-token.lock,github-grants,repository,packs.json,packs.lock,plugins.lock} "$home"/*.new
  # What the user gave the agents in a session (box/session.md, "Secrets").
  gone "$HOME/.sc-secrets"
  [ -n "$removed" ] || already

  # The step github sets them only where they are unset, so a name left here would sign every later launcher's commits.
  step "git: the launcher's user.name and user.email out of git's global config"
  removed=''
  for f in user.name user.email; do
    git config --global "$f" >/dev/null || continue
    git config --global --unset-all "$f"
    echo "removed git's $f"
    removed=1
  done
  [ -n "$removed" ] || already

  step "agents: Claude Code's and Codex's sessions, sign-ins and model proxy; plugins, skills and instructions stay"
  removed=''
  gone "$HOME"/.claude/{projects,sessions,session-env,history.jsonl,todos,shell-snapshots,statsig,file-history} \
    "$HOME"/.claude/{paste-cache,debug,plans,backups,.credentials.json} "$HOME/.claude.json" "$HOME"/.claude.json.backup* \
    "$HOME"/.codex/{sessions,archived_sessions,history.jsonl,log,auth.json,shell_snapshots} \
    "$HOME"/.codex/{state,logs,memories,goals,queue}_*.sqlite* "$home/meter"
  wrote=''
  proxy_out
  [ -n "$removed$wrote" ] || already

  step "history: the shells' and interpreters' histories"
  removed=''
  gone "$HOME"/{.bash_history,.zsh_history,.python_history,.node_repl_history,.lesshst,.sqlite_history} \
    "$HOME"/{.psql_history,.mysql_history,.viminfo} "$HOME/.local/share/fish/fish_history"
  [ -n "$removed" ] || already

  # github-token.sh caches the token in env and github-renewal, above; gh keeps a token of its own only after a gh
  # auth login. Docker's credential helpers are configuration and stay; the kitchen helper's login went above.
  step "credentials: gh's own sign-in, Incus's client certificate and remotes, and Docker's auths; Docker's credential helpers stay"
  removed=''
  gone "$HOME/.config/gh/hosts.yml"
  # An infra repository's setup writes the Incus admin client certificate and key here (README.md, "An infra Box").
  gone "$HOME/.config/incus"
  if jq -e '(.auths // {}) | length > 0' "$dconf" >/dev/null 2>&1; then
    jq 'del(.auths)' "$dconf" | put "$dconf"
    echo "removed the auths of $dconf"
    removed=1
  fi
  [ -n "$removed" ] || already

  # journald kept what the Launch's programs printed. Rotated, every journal is archived, and the vacuum removes the
  # archives. It is already so when the vacuum leaves the journals as large as they were.
  step "journal: rotated, and every archived journal removed"
  if ! sudo -n true 2>/dev/null; then
    echo "!! sudo asks for a password here, so the journal cannot be emptied"
    outcome=failed failed=1
  else
    before=$(sudo -n journalctl --disk-usage 2>&1 || true)
    if sudo -n journalctl --rotate && sudo -n journalctl --vacuum-time=1s; then
      after=$(sudo -n journalctl --disk-usage 2>&1 || true)
      [ "$before" != "$after" ] || already
    else
      echo "!! journalctl could not rotate or vacuum the journal"
      outcome=failed failed=1
    fi
  fi
  end
  [ -z "$failed" ]
}

if [ "${1:-}" = generalize ]; then
  one_stream
  # Not in an if: there set -e would let a step's failing command go on.
  generalize
  exit 0
fi

# The step meter alone, as a Launch runs it.
if [ "${1:-}" = compaction ]; then
  one_stream
  compaction_step
  end
  exit 0
fi

if [ "${1:-}" = secrets ]; then
  umask 077
  secrets=$(cat)
  # github-token.sh takes this lock: a renewal that is under way finishes before the new secrets replace its result.
  exec 9> "$home/github-token.lock"
  flock 9
  if grep -q '^KITCHEN_JOT_TOKEN=' <<<"$secrets"; then
    grep '^KITCHEN_JOT_TOKEN=' <<<"$secrets" > "$home/jot-token.new"
    mv "$home/jot-token.new" "$home/jot-token"
  else
    rm -f "$home/jot-token"
  fi
  # env first: cut short after it, the box keeps the record of the launch before, whose token still works.
  grep -v '^KITCHEN_JOT_TOKEN=\|^GH_RENEWAL_\|^GH_TOKEN_EXPIRES_AT=' <<<"$secrets" > "$home/env.new"
  mv "$home/env.new" "$home/env"
  # A box launched before the Kitchen handed out its own token holds the launcher's refresh token here.
  rm -f "$home/github-refresh"
  if grep -q '^GH_RENEWAL_SECRET=' <<<"$secrets"; then
    grep '^GH_TOKEN=\|^GH_RENEWAL_\|^GH_TOKEN_EXPIRES_AT=' <<<"$secrets" > "$home/github-renewal.new"
    mv "$home/github-renewal.new" "$home/github-renewal"
  else
    # A launch without a renewal secret leaves the box none: an older one would renew over the token just handed over.
    rm -f "$home/github-renewal"
  fi
  # A grant was the Kitchen's answer to the launch before, which may have had another audience: the box asks again.
  rm -rf "$home/github-grants"
  exit 0
fi

# T3 in the shells' environment, in the clone. The unit the step t3 writes runs this, at the launch and at every
# boot; its output goes to ~/.kitchen-setup/t3.log.
if [ "${1:-}" = serve ]; then
  [[ ${2:-} =~ ^[0-9]+$ ]] && [ -d "${3:-}" ] || { echo "usage: box.sh serve <port> <clone>" >&2; exit 1; }
  # shellcheck disable=SC1091 # written by the step shells
  . "$home/shell.sh"
  cd "$3"
  # Without GH_TOKEN: T3 takes a GH_TOKEN in its environment over `gh auth token`, and that copy dies at the
  # first renewal. Without it T3 asks gh, box/bin/gh, which hands over the token of the moment.
  # T3 starts the agents and their terminals, so they get the group docker from it.
  # T3 puts its hosted app, https://app.t3.codes, in each thread's link unless it is told another origin. The Box is
  # reached on the tailnet alone, so its links name the Box. T3 takes only https here, and its own default for the rest.
  sc_port=$(command -v sc-port || echo /.sc/platform/bin/sc-port)
  origin=$("$sc_port" url "$2" 2>/dev/null) || origin=''
  [[ $origin == https://* ]] || origin=https://$(hostname -f)
  export T3CODE_HOSTED_APP_URL=$origin
  # T3 sends usage analytics to https://ingest.t3.codes unless this is false.
  export T3CODE_TELEMETRY_ENABLED=false
  # T3 from its real paths, the node and the T3 that config.toml names, not through its shim: mise exec would put the
  # install directory of every tool first on T3's PATH, and every agent T3 starts would keep the version of T3's start.
  # This way each agent goes through its shim (box/bin, then mise's shims, as shell.sh has PATH), and runs the version
  # config.toml names when it starts. Without a node or T3 that mise can name, T3 starts through its shim.
  t3_cmd=(t3)
  if node_dir=$(cd && mise where node 2>/dev/null) && t3_dir=$(cd && mise where npm:t3 2>/dev/null) &&
    t3_bin=$(jq -r '.bin | if type == "object" then .t3 else . end // empty' "$t3_dir/node_modules/t3/package.json" 2>/dev/null) &&
    [ -x "$node_dir/bin/node" ] && [ -n "$t3_bin" ] && [ -f "$t3_dir/node_modules/t3/$t3_bin" ]; then
    t3_cmd=("$node_dir/bin/node" "$t3_dir/node_modules/t3/$t3_bin")
  fi
  with_docker env -u GH_TOKEN "${t3_cmd[@]}" serve --host 0.0.0.0 --port "$2" "$3"
  exit
fi

set -a
# shellcheck disable=SC1091 # written by box.sh secrets
. "$home/env"
set +a

# A unit that was just restarted answers once its program is up, and that takes as long as the disk needs: on a
# busy host T3's first start took up to 29 s, on a saturated one T3 took more than 30. So the
# wait is $wait_tries tries a second apart, and as many seconds at most, since a probe that hangs takes longer than
# its second. It says once that it waits. It ends early when waiting cannot help:
# the unit is no longer active or activating, or systemd has started it again $wait_restarts times since the wait
# began. Restart=on-failure brings a crashed unit back after RestartSec, so a crash loop never reads as failed.
wait_tries=180
wait_restarts=3
unit_answers() { # unit_answers <unit> <probe...>: 0 when the probe passes
  local unit=$1 try props state restarts first='' began=$SECONDS
  shift
  for try in $(seq "$wait_tries"); do
    "$@" && return 0
    props=$(systemctl --user show "$unit" -p ActiveState -p NRestarts 2>/dev/null) || props=''
    state=$(sed -n 's/^ActiveState=//p' <<<"$props")
    restarts=$(sed -n 's/^NRestarts=//p' <<<"$props")
    [[ $restarts =~ ^[0-9]+$ ]] || restarts=0
    : "${first:=$restarts}"
    case $state in
      failed | inactive) echo "!! $unit is $state: it ended"; return 1 ;;
    esac
    if [ $((restarts - first)) -ge "$wait_restarts" ]; then
      echo "!! $unit keeps failing: systemd has started it again $((restarts - first)) times"
      return 1
    fi
    [ "$try" != 15 ] || echo "$unit does not answer yet: waiting up to $((wait_tries / 60)) minutes while it starts"
    [ $((SECONDS - began)) -lt "$wait_tries" ] || break
    sleep 1
  done
  "$@" && return 0
  echo "!! $unit runs and did not answer in $try tries, $((SECONDS - began)) s"
  return 1
}

if [ "${1:-}" = pair ]; then
  # T3's own words can hold a link, so the Kitchen keeps none of them in a launch's log: this line it keeps.
  # On a line of its own, whatever T3 left unfinished.
  # Other people can pair at the same time. Match this invitation by its unique label.
  # box.sh pair [<ttl> [<label>]]: the Kitchen's "Open in T3" asks for a short one with its own label.
  ttl=${2:-15m}
  label="${3:-Kitchen launch} $(cat /proc/sys/kernel/random/uuid)"
  t3 pair --ttl "$ttl" --label "$label" || { rc=$?; printf '\n!! t3 pair failed (exit %s)\n' "$rc"; exit "$rc"; }
  t3 auth pairing list --json | jq -er --arg label "$label" '
    .[] | select(.label == $label) | "Pairing id: " + .id'
  exit 0
fi

# An issue's branch is issues/<n>: the local one, else the one on origin, else a new one from the default branch.
# A pull request's is its head branch. git switch and gh pr checkout stop rather than lose changes in the clone.
# A repo's is the default branch, which the clone starts on; a rerun leaves the branch a person switched to.
# Another Box of an issue or pull request (#547) is given a branch of its own, box/<its name>: the local one, else
# the one on origin, else a new one from the default branch for an issue and from the pull request's head for a pull
# request. It never takes issues/<n> or the head, so the Boxes of one target never push to one branch.
branch() {
  local kind=$1 n=$2 own=${3:-}
  if [ "$kind" = repo ]; then
    :
  elif [ -n "$own" ]; then
    git fetch -q origin
    if has_branch "$own"; then
      git switch -q "$own"
    elif [ "$kind" = pull ]; then
      pull_checkout "$n"
      git switch -q -c "$own"
    else
      git switch -q -c "$own" --no-track origin/HEAD
    fi
  elif [ "$kind" = pull ]; then
    pull_checkout "$n"
  else
    git fetch -q origin
    if has_branch "issues/$n"; then
      git switch -q "issues/$n"
    else
      git switch -q -c "issues/$n" --no-track origin/HEAD
    fi
  fi
  echo "on branch $(git rev-parse --abbrev-ref HEAD)"
}

has_branch() {
  git rev-parse -q --verify "refs/heads/$1" >/dev/null || git rev-parse -q --verify "refs/remotes/origin/$1" >/dev/null
}

# The name of another Box's own branch, as the Kitchen gives it: box/ and a Box name.
own_branch_ok() {
  [ -z "${1:-}" ] || [[ $1 =~ ^box/[a-z][a-z0-9-]{0,62}$ ]] || {
    echo "box.sh: $1 is no Box's own branch: box/<box name>" >&2
    exit 1
  }
}

# gh pr checkout fetches a fork's branch too, but the box's token cannot push to a fork.
pull_checkout() {
  local fork
  fork=$(gh pr view "$1" --json isCrossRepository --jq .isCrossRepository)
  [ "$fork" = false ] || { echo "box.sh: pull request #$1 is from a fork; the box cannot push to it" >&2; exit 1; }
  gh pr checkout "$1"
}

# What the repo's kitchen-setup.toml asks for, as the launch read it: the features are checked, then its packages.
# The repo's own setup is its mise task setup, see setup(). The note names the secrets the box was handed and the
# ones it was not, by name. Sets kitchen_note for the thread.
kitchen() {
  local vars nesting kvm packages secrets name secrets_set='' secrets_unset='' have=()
  kitchen_note='' installed=''
  if [ ! -f "$home/kitchen-setup.toml" ]; then
    echo "the repo has no kitchen-setup.toml"
    skipped
    return 0
  fi
  vars=$(python3 "$home/box/kitchen.py" box "$home/kitchen-setup.toml")
  eval "$vars"
  [ -z "$nesting" ] || have+=("security.nesting ($nesting)")
  # Incus refuses VMs without /dev/vsock; the launch adds it only where the host has it.
  if [ -n "$kvm" ]; then
    if [ -r /dev/kvm ] && [ -w /dev/kvm ] && [ -e /dev/vsock ]; then
      have+=("/dev/kvm and vsock (VMs)")
    elif [ "$kvm" = required ]; then
      echo "box.sh: kitchen-setup.toml requires kvm, and this box lacks a /dev/kvm it can use or /dev/vsock" >&2
      exit 1
    else
      echo "!! this box lacks a /dev/kvm it can use or /dev/vsock, so no VMs; kitchen-setup.toml marks kvm optional"
    fi
  fi
  local features=''
  [ ${#have[@]} -eq 0 ] || { features=$(printf '%s, ' "${have[@]}"); features=${features%, }; echo "features: $features"; }
  for name in $secrets; do
    if grep -q "^$name=" "$home/env" 2>/dev/null; then secrets_set+="${secrets_set:+ }$name"; else secrets_unset+="${secrets_unset:+ }$name"; fi
  done
  [ -z "$secrets_set" ] || echo "secrets: $secrets_set"
  [ -z "$secrets_unset" ] || echo "not set: $secrets_unset"
  if [ -n "$packages" ]; then
    echo "apt: $packages"
    apt_install "$packages"
  fi
  [ -n "$installed" ] || already
  kitchen_note="This box was set up from the repo's kitchen-setup.toml."
  [ -z "$features" ] || kitchen_note+=" It has $features."
  [ -z "$secrets_set" ] || kitchen_note+=" Its secrets, in ~/.kitchen-setup/env: $secrets_set."
  [ -z "$secrets_unset" ] || kitchen_note+=" Not set: $secrets_unset."
  [ -z "$packages" ] || kitchen_note+=" Its packages are installed: $packages."
}

if [ "${1:-}" = kitchen ]; then
  outcome='done'
  kitchen
  echo "${kitchen_note:-no note for the thread}"
  exit 0
fi

if [ "${1:-}" = branch ]; then
  [[ ${2:-}/${3:-} =~ ^(issues|pull)/[0-9]+$ ]] || { echo "usage: box.sh branch <issues|pull> <n> [<branch>]" >&2; exit 1; }
  own_branch_ok "${4:-}"
  branch "$2" "$3" "${4:-}"
  exit 0
fi

# A repo that needs more than its tools says so with a mise task named setup: more clones, packages, a database.
# It runs with the secrets the box was handed. A failure is printed and the box goes on: with T3 up, the box can
# be repaired from inside.
setup() {
  setup_note=''
  mise tasks info setup >/dev/null 2>&1 || { echo "the repo has no mise task setup"; skipped; return 0; }
  if with_docker mise run setup </dev/null; then
    setup_note="Its mise task setup ran."
  else
    echo "!! the repo's mise task setup failed. The box goes on; run 'mise run setup' in $PWD to see why."
    outcome=failed
    setup_note="Its mise task setup failed; run 'mise run setup' in $PWD to see why."
  fi
}

if [ "${1:-}" = setup ]; then
  outcome='done'
  setup
  exit 0
fi

# A Link Box has no repository: slug stays empty, and the steps that need one are left out.
if [ "${1:-}" = link ]; then
  [[ $# = 3 && ${3:-} =~ ^[0-9]+$ ]] || { echo "usage: box.sh link <proxy-url> <t3-port>" >&2; exit 1; }
  slug='' kind=link n='' proxy=$2 port=$3 work=$HOME/link
else
  slug=$1 kind=$2 n=$3 proxy=$4 port=$5 own_branch=${6:-}
  own_branch_ok "$own_branch"
  work=$HOME/${slug#*/}
  # github-token.sh reads a bare repository name in an ask as one in this owner, as the Kitchen does.
  printf '%s\n' "$slug" > "$home/repository"
fi
if [ "$kind" = repo ] || [ "$kind" = link ]; then
  title='' prompt=''
elif [ "$kind" = pull ]; then
  title="PR #$n" prompt="please read pull request $n"
else
  title="#$n" prompt="please read issue $n"
fi
thread_title=$title provider=claudeAgent model=claude-opus-5-5 about="the ${prompt#please read }" sent_thread=
# The launcher's own first thread, under the default title unless they gave one; a repo's is titled by the repo.
# $title stays the Box's: T3's unit names it, and a new title must not rewrite the unit.
if [ -s "$home/thread/message" ]; then
  prompt=$(<"$home/thread/message") about="the launcher's message"
  # thread/started is the step's note that it handled this message; a Launch that sends a message sends no note.
  [ -e "$home/thread/started" ] || sent_thread=1
  thread_title=${title:-${work##*/}}
  [ ! -s "$home/thread/title" ] || thread_title=$(<"$home/thread/title")
  [ ! -s "$home/thread/provider" ] || provider=$(<"$home/thread/provider")
  [ ! -s "$home/thread/model" ] || model=$(<"$home/thread/model")
fi

# The token is the Kitchen's GitHub App's, which cannot ask GitHub who the launcher is: the Launch names them.
git_identity() {
  git config --global user.name >/dev/null ||
    git config --global user.name "${GH_GIT_NAME:?the launch sent no GH_GIT_NAME. Launch the box again}"
  git config --global user.email >/dev/null ||
    git config --global user.email "${GH_GIT_EMAIL:?the launch sent no GH_GIT_EMAIL. Launch the box again}"
}

# The repository's steps: its token's git setup, its clone, what its kitchen-setup.toml asks and its mise task setup.
repository_steps() {
  step "github: gh and git with the box's token, commits in the launcher's name"
  before=$(git config --global --list 2>/dev/null || true)
  # What `gh auth setup-git` writes, but through box/bin/git-credential-kitchen and box/bin/gh: git then gets a renewed
  # token in programs that started with an older one, and a grant's token for a repository the box holds a grant for,
  # which it tells by the path git sends with useHttpPath.
  # GH_HOST, from the secrets of the Launch, is a GitHub Enterprise Server: gh then clones from it.
  for host in github.com gist.github.com ${GH_HOST:+"$GH_HOST"}; do
    git config --global --replace-all "credential.https://$host.helper" ''
    git config --global --add "credential.https://$host.helper" "!'$home/box/bin/git-credential-kitchen'"
    git config --global "credential.https://$host.useHttpPath" true
  done
  git_identity
  # A new issues/<n> has no upstream until its first push; this gives it origin's branch of the same name.
  git config --global push.autoSetupRemote true
  [ "$before" != "$(git config --global --list)" ] || already

  step "repo: $slug in $work, its branch and its mise tools"
  # The branch and its commit, also of a clone without a commit. A fetch alone is no change to the clone.
  at() { echo "$(git symbolic-ref -q --short HEAD || true) $(git rev-parse -q --verify HEAD || true)"; }
  before=''
  if [ -d "$work/.git" ]; then
    before=$(cd "$work" && at)
  else
    # gh's git clone is box/bin/git's, which takes the git cache when the Launch turns it on.
    gh repo clone "$slug" "$work"
  fi
  cd "$work"
  # Before branch(): git's credential helper is gh through mise's shim, which stops in a directory it does not trust.
  mise trust -q
  branch "$kind" "$n" "$own_branch"
  mise_tools
  [ "$before" != "$(at)" ] || [ -n "$installed" ] || already
  cd - >/dev/null

  # A read-only Box whose launcher has a fork the Box's token can push to (GH_FORK from the Launch, #458) gets it as the
  # remote fork. git's credential helper hands the Box's own token for it. A remote fork stays when a later Launch sends
  # no GH_FORK: the person may have added it.
  if [ -n "${GH_FORK:-}" ]; then
    step "fork: the remote fork of $work is $GH_FORK"
    fork_url="https://${GH_HOST:-github.com}/$GH_FORK.git"
    # The URL as set, not as get-url gives it after url.<base>.insteadOf, which the git cache adds.
    had=$(git -C "$work" config --get remote.fork.url || true)
    if [ "$had" = "$fork_url" ]; then
      already
    elif [ -n "$had" ]; then
      git -C "$work" remote set-url fork "$fork_url"
    else
      git -C "$work" remote add fork "$fork_url"
    fi
  fi

  step "kitchen-setup.toml: what the repo asks of the box"
  kitchen
  # After the repo's file, which says which plugins it wants; a failure is a line, never the end of the Launch.
  plugins update
  step "setup: the repo's mise task"
  # Not in a subshell: setup() sets setup_note for the thread.
  cd "$work"
  setup
  cd - >/dev/null
  [ -z "$setup_note" ] || kitchen_note+="${kitchen_note:+ }$setup_note"
}

# A Link Box runs a stranger's text, so it holds no GitHub token: no credential helper, and gh is not signed in. Its
# agents' rule is box/link.md, in the directory its threads work in.
link_steps() {
  local before name
  step "git: commits in the launcher's name, and no GitHub token"
  before=$(git config --global --list 2>/dev/null || true)
  git_identity
  [ "$before" != "$(git config --global --list)" ] || already

  step "link: $work, with the rule for its agents in AGENTS.md and CLAUDE.md"
  wrote=''
  mkdir -p "$work"
  for name in AGENTS.md CLAUDE.md; do copy "$home/box/link.md" "$work/$name"; done
  [ -n "$wrote" ] || already
  kitchen_note=''
  plugins update
}

one_stream
tools launch
if [ "$kind" = link ]; then link_steps; else repository_steps; fi

# T3's provider instance for Antigravity, which runs `agy acp`. T3 has it off by default. T3 hands agy no
# GEMINI_API_KEY from its own environment, only the instance's apiKey (T3 0.1.13), so the proxy's key goes into the
# file. T3 moves it into its secret store and leaves a mask, so the Launch notes a hash of the key it handed over.
# GOOGLE_GEMINI_BASE_URL reaches agy from agent.env.
t3_settings=$HOME/.t3/userdata/settings.json
t3_antigravity='{"driver": "antigravity", "enabled": true, "config": {"authMethod": "gemini-api-key"}}'
t3_key_given=$home/t3-antigravity-key
# t3_has_antigravity   whether T3's settings hold the Launch's instance, as written apart from the key
t3_has_antigravity() {
  jq -e --argjson a "$t3_antigravity" '.providerInstances.antigravity | del(.config.apiKey) == $a' "$t3_settings" >/dev/null 2>&1
}
key_hash() { printf '%s' "$1" | sha256sum | cut -d' ' -f1; }
# t3_has_proxy_key   whether T3 holds a key, and the last one a Launch handed it is the proxy's of this Launch
t3_has_proxy_key() {
  jq -e '.providerInstances.antigravity.config.apiKey // "" | length > 0' "$t3_settings" >/dev/null 2>&1 &&
    [ "$(cat "$t3_key_given" 2>/dev/null)" = "$(key_hash "$PROXY_API_KEY")" ]
}
# t3_settings_write <jq filter> [<what T3 lacks meanwhile>]   T3's settings through the filter, written only when jq
# succeeds. A file that is not a JSON object is left alone with a warning; the Launch goes on. A result of {} removes
# the file.
t3_settings_write() {
  local new
  new=$(mktemp)
  if { cat "$t3_settings" 2>/dev/null || true; } |
    jq -s --argjson a "$t3_antigravity" --arg k "${PROXY_API_KEY:-}" '(.[0] // {}) | if type == "object" then . else error("not an object") end | '"$1" > "$new" 2>/dev/null; then
    if [ "$(jq -c . "$new")" = '{}' ]; then
      rm -f "$t3_settings"
    else
      mkdir -p "${t3_settings%/*}"
      touch "$t3_settings" && chmod 600 "$t3_settings"
      put "$t3_settings" < "$new"
    fi
    wrote=1
  else
    echo "!! $t3_settings is not a JSON object, so it is left alone and ${2:-T3 offers no Antigravity} until it is fixed"
  fi
  rm -f "$new"
}
# A proxy-url of - is an install without a model proxy: the agents sign in on their own, and agent.env stays empty.
proxy_step() {
  local rest table
  wrote=''
  if [ "$proxy" = - ]; then
    step "proxy: none, Claude Code, Codex and agy sign in on their own"
    put "$home/agent.env" </dev/null
    proxy_out >/dev/null
    # T3's Antigravity instance goes only as the Launch wrote it: one a person changed is theirs.
    if t3_has_antigravity; then
      t3_settings_write 'del(.providerInstances.antigravity) | if .providerInstances == {} then del(.providerInstances) else . end'
    fi
    rm -f "$t3_key_given"
    skipped
    return 0
  fi
  step "proxy: $proxy for Claude Code, Codex and agy"
  # agy reads its model provider from its settings, and the proxy serves the Gemini API form.
  put "$home/agent.env" <<ENV
ANTHROPIC_BASE_URL=$proxy
ANTHROPIC_AUTH_TOKEN=$PROXY_API_KEY
GEMINI_API_KEY=$PROXY_API_KEY
GOOGLE_GEMINI_BASE_URL=$proxy
ENV
  mkdir -p "$HOME/.codex" "${agy_settings%/*}"
  table=$(cat <<TOML
[model_providers.proxy]
name = "model proxy"
base_url = "$proxy/v1"
wire_api = "responses"
requires_openai_auth = false
env_key = "PROXY_API_KEY"
TOML
)
  # A table the Launch wrote before is replaced where it stands, so what Codex added after it, as its
  # trust in a hook, stays in place. Else it goes after the rest.
  rest=$(codex_rest)
  {
    printf 'model_provider = "proxy"\n\n'
    if grep -qxF '[model_providers.proxy]' "$HOME/.codex/config.toml" 2>/dev/null; then
      awk -v table="$table" '/^\[/ { top = 0; if (drop) print ""; drop = 0 }
        $0 == "[model_providers.proxy]" { print table; drop = 1; next }
        BEGIN { top = 1 }
        !drop && !(top && /^[ \t]*model_provider[ \t]*=/) { print }' "$HOME/.codex/config.toml" | sed '/./,$!d'
    else
      [ -z "$rest" ] || printf '%s\n\n' "$rest"
      printf '%s\n' "$table"
    fi
  } | put "$HOME/.codex/config.toml"
  # A settings file that is not JSON stays as it is: the Launch goes on, and agy keeps its own provider.
  rest=$(mktemp)
  if { cat "$agy_settings" 2>/dev/null || true; } | jq -s '(.[0] // {}) + {"modelProvider": "gemini"}' > "$rest" 2>/dev/null; then
    put "$agy_settings" < "$rest"
  else
    echo "!! $agy_settings is not a JSON object, so it is left alone and agy will not use the model proxy until it is fixed"
  fi
  rm -f "$rest"
  # Antigravity in T3, where agy is on the Box: box/bin/agy is the wrapper, so the real one is looked for after it.
  if PATH=${PATH#"$home/box/bin:"} type -P agy >/dev/null && ! { t3_has_antigravity && t3_has_proxy_key; }; then
    # shellcheck disable=SC2016 # $a and $k are jq's
    t3_settings_write '.providerInstances = ((.providerInstances // {}) + {"antigravity": ($a | .config.apiKey = $k)})'
    key_hash "$PROXY_API_KEY" > "$t3_key_given"
  fi
  curl -fsS -o /dev/null -m 10 "$proxy" ||
    echo "!! this box cannot reach $proxy. Agents will fail until it can: launch on an install whose network reaches it."
  [ -n "$wrote" ] || already
}
proxy_step

step "shells: T3's tools and keys in sc connect and ssh"
wrote=''
put "$home/shell.sh" <<'SH'
# Sourced from the top of ~/.bashrc. Written by box/box.sh.
umask 022
export PATH=$HOME/.kitchen-setup/box/bin:$HOME/.local/bin:$HOME/.local/share/mise/shims:$PATH
set -a
. "$HOME/.kitchen-setup/env"
. "$HOME/.kitchen-setup/agent.env"
set +a
SH
# shellcheck disable=SC2016 # the line goes into ~/.bashrc as written
line='. "$HOME/.kitchen-setup/shell.sh"'
touch "$HOME/.bashrc"
if ! grep -qxF "$line" "$HOME/.bashrc"; then
  { printf '%s\n' "$line"; cat "$HOME/.bashrc"; } > "$home/bashrc.new"
  mv "$home/bashrc.new" "$HOME/.bashrc"
  wrote=1
fi
[ -n "$wrote" ] || already

# The platform payload's publish-port tells an agent how to publish a port (ADR-0037); a box outside Sandcastle has
# no payload. The sandcastle skill (docs/agents/skills/sandcastle, sent in box/skills) goes where
# `sc skill install` puts it, with the same marker, so an sc on the Box later sees a managed copy. A copy without the
# marker is someone's own and stays. The Box skills go whole to Claude Code, Codex and agy, whose user skills are in
# ~/.gemini/config/skills, for agy alone and agy in T3.
step "skill: publish-port and sandcastle for Claude Code, sandcastle for Codex, github-access, deliver-issue, slice-handoff and quiet-wait for Claude Code, Codex and agy"
wrote=''
skill=/.sc/platform/share/skills/publish-port/SKILL.md
if [ -r "$skill" ]; then
  mkdir -p "$HOME/.claude/skills/publish-port"
  copy "$skill" "$HOME/.claude/skills/publish-port/SKILL.md"
fi
for name in github-access deliver-issue slice-handoff quiet-wait; do
  for dir in "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/skills/$name" "${CODEX_HOME:-$HOME/.codex}/skills/$name" \
    "$HOME/.gemini/config/skills/$name"; do
    while IFS= read -r -d '' file; do
      file=${file#"$home/box/skills/$name/"}
      mkdir -p "$(dirname "$dir/$file")"
      copy "$home/box/skills/$name/$file" "$dir/$file"
    done < <(find "$home/box/skills/$name" -type f -print0)
  done
done
skill=$home/box/skills/sandcastle
marker=$(mktemp)
# shellcheck disable=SC2016 # the backticks are text
printf '# written by box/box.sh, as `sc skill install` writes it; do not edit\nversion=%s\ncli=box.sh\n' "$(skill_version "$skill")" > "$marker"
for dir in "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/skills/sandcastle" "${CODEX_HOME:-$HOME/.codex}/skills/sandcastle"; do
  if [ -e "$dir" ] && [ ! -f "$dir/.sc-skill-version" ]; then
    echo "!! $dir has no .sc-skill-version, so it is someone's own and left as it is"
  elif ! cmp -s "$marker" "$dir/.sc-skill-version" || ! diff -rq -x .sc-skill-version "$skill" "$dir" >/dev/null 2>&1; then
    mkdir -p "${dir%/*}"
    new=$(mktemp -d "${dir%/*}/.sandcastle.new-XXXXXX")
    chmod 755 "$new"
    cp -R "$skill/." "$new/"
    cp "$marker" "$new/.sc-skill-version"
    rm -rf "$dir"
    mv "$new" "$dir"
    wrote=1
  fi
done
rm -f "$marker"
[ -n "$wrote" ] || already

# box/session.md, in the user's own instructions for Claude Code and for Codex, which every session of either reads.
# The section between the two marks is the Launch's: it replaces it and keeps what is around it. A Box whose token
# cannot push (GH_PUSH=0 from the Launch, #407) gets box/read-only.md after it, for its own repository, with the part
# for its outlet (#458): the launcher's fork (GH_FORK), a fork to make first (GH_FORK_FIRST), and a patch for all.
# Where installing the Kitchen's GitHub App would let it push (GH_APP_INSTALL_URL, #407), the part that says so comes
# before the patch.
step "instructions: box/session.md for every Claude Code and Codex session"
wrote=''
outlet='patch'
if [ -n "${GH_FORK:-}" ]; then outlet='fork'; elif [ "${GH_FORK_FIRST:-}" = 1 ]; then outlet='fork-first'; fi
read_only() {
  local base fork=${GH_FORK:-} parts=("$home/box/read-only.md")
  [ "$outlet" = patch ] || parts+=("$home/box/read-only-$outlet.md")
  [ -z "${GH_APP_INSTALL_URL:-}" ] || parts+=("$home/box/read-only-install.md")
  parts+=("$home/box/read-only-patch.md")
  base=$(git -C "$work" symbolic-ref -q --short refs/remotes/origin/HEAD 2>/dev/null) || base='origin/<base>'
  cat "${parts[@]}" | sed -e "s|FORK_OWNER|${fork%%/*}|g" -e "s|FORK_REPO|$fork|g" -e "s|BASE_BRANCH|${base#origin/}|g" \
    -e "s|GITHUB_HOST|${GH_HOST:-github.com}|g" -e "s|INSTALL_URL|${GH_APP_INSTALL_URL:-}|g" \
    -e "s|REPO_OWNER|${slug%%/*}|g" -e "s|OWNER/REPO|$slug|g"
}
begin='<!-- kitchen-box: begin, written by box/box.sh -->' finish='<!-- kitchen-box: end -->'
for f in "$HOME/.claude/CLAUDE.md" "$HOME/.codex/AGENTS.md"; do
  mkdir -p "${f%/*}"
  want=$({
    [ ! -f "$f" ] || awk -v b="$begin" -v e="$finish" '$0 == b { skip = 1 } !skip { print } $0 == e { skip = 0 }' "$f"
    printf '%s\n' "$begin"
    cat "$home/box/session.md"
    [ "${GH_PUSH:-}" != 0 ] || read_only
    printf '%s\n' "$finish"
  })
  [ -f "$f" ] && [ "$want" = "$(cat "$f")" ] || { printf '%s\n' "$want" > "$f"; wrote=1; }
done
[ -n "$wrote" ] || already

compaction_step

# herdr (README.md, "herdr"), set up as install-agentic.sh sets it up on a dev machine: its config seeded from the
# platform's once, so a person's own stays, and its integrations, which show in herdr the state of each agent's
# session. They add herdr's hooks beside the Launch's and a person's own; agy's is herdr's antigravity-cli.
step "herdr: its config, and its integrations for Claude Code, Codex and agy"
if ! command -v herdr >/dev/null; then
  echo "!! herdr is not on this Box: the next Launch installs it again"
  skipped
else
  wrote=''
  herdr_config=$HOME/.config/herdr/config.toml herdr_seed=${KITCHEN_HERDR_CONFIG:-/.sc/platform/etc/herdr/config.toml}
  if [ ! -e "$herdr_config" ] && [ -r "$herdr_seed" ]; then
    mkdir -p "${herdr_config%/*}"
    cp "$herdr_seed" "$herdr_config"
    echo "herdr's config: $herdr_config, from $herdr_seed"
    wrote=1
  fi
  # What the integrations write, so a Launch that changed nothing says already.
  herdr_state() {
    { cat "$HOME/.claude/settings.json" "$HOME/.claude/hooks/herdr-agent-state.sh" "$HOME/.codex/hooks.json" \
      "$HOME/.codex/config.toml" "$HOME/.codex/herdr-agent-state.sh" "$HOME/.gemini/config/hooks.json" \
      "$HOME/.gemini/config/hooks/herdr-agent-state.sh" 2>/dev/null || true; } | sha256sum
  }
  before=$(herdr_state)
  for agent in claude codex agy; do
    command -v "$agent" >/dev/null || continue
    target=$agent
    # herdr's integration for agy writes into ~/.gemini/config, and refuses a Box where agy has not made it yet.
    [ "$agent" != agy ] || { target=antigravity-cli; mkdir -p "$HOME/.gemini/config"; }
    herdr integration install "$target" >/dev/null 2>&1 ||
      echo "!! herdr integration install $target failed: herdr does not show the state of $agent's sessions"
  done
  [ "$before" = "$(herdr_state)" ] || wrote=1
  [ -n "$wrote" ] || already
fi

# A user unit, so T3 comes back when the box starts again, stopped by the cleanup or by hand. Linger starts the
# user's systemd at boot, without a login. A T3 that answers is left running, also one an older box.sh started
# without the unit: the unit then takes over at the next boot.
# The keeper upholds the unit. Restart= never applies after systemctl stop, so without it a stop sent from anywhere
# leaves T3 down, and every agent session on the Box with it (#488). A stop meant to last stops both in one job.
step "t3: serving on port $port, and again at every boot"
wrote=''
unit=kitchen-t3.service
keep=kitchen-t3-keep.target
mkdir -p "$HOME/.config/systemd/user"
put "$HOME/.config/systemd/user/$keep" <<UNIT
# Written by box/box.sh.
[Unit]
Description=Keeps T3 running: systemd starts $unit again whenever it stops
Upholds=$unit

[Install]
WantedBy=default.target
UNIT
# t3.log keeps what T3 printed before a stop: each start appends a dated line, and a log over 10 MiB moves to
# t3.log.1 first. systemd opens the append: file for each command it runs, so T3 writes into the new file.
put "$HOME/.config/systemd/user/$unit" <<UNIT
# Written by box/box.sh.
[Unit]
Description=T3 for ${title:-${slug:-a link}} in $work

[Service]
ExecStartPre=/bin/sh -c 'if [ "\$\$(stat -c %%s $home/t3.log 2>/dev/null || echo 0)" -gt 10485760 ]; then mv -f $home/t3.log $home/t3.log.1; fi; echo "-- T3 starts \$\$(date -u +%%FT%%TZ)" >> $home/t3.log'
ExecStart=/bin/bash $home/box/box.sh serve $port $work
StandardOutput=append:$home/t3.log
StandardError=inherit
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
UNIT
if [ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null)" != yes ]; then
  sudo loginctl enable-linger "$USER"
  wrote=1
fi
# sc connect opens no session of its own on every box: the user's systemd is found by its runtime directory.
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
for _ in $(seq 10); do [ -S "$XDG_RUNTIME_DIR/systemd/private" ] && break; sleep 1; done
systemctl --user daemon-reload
systemctl --user -q is-enabled "$unit" 2>/dev/null || { systemctl --user -q enable "$unit"; wrote=1; }
systemctl --user -q is-enabled "$keep" 2>/dev/null || { systemctl --user -q enable "$keep"; wrote=1; }
# A T3 hub links to this Box, or this Box is one (#445): T3 takes a link only with linked environments on at both
# ends. T3 reads the file as it changes, so it needs no restart.
if ! jq -e '.linkedEnvironmentsEnabled == true' "$t3_settings" >/dev/null 2>&1; then
  t3_settings_write '.linkedEnvironmentsEnabled = true' "T3 takes no T3 hub link"
fi
# A T3 that answers keeps its version after the step tools installed another: config.toml names the T3 that serves, and
# t3-next the newest, installed. T3 moves to it (t3_move) when the launcher asked for the update, KITCHEN_UPDATE_T3=1,
# which ends every agent session on the Box, and when T3 does not answer. A new Box starts on the newest, which the
# step tools put in config.toml as no T3 had served there.
t3_answers() { curl -fs -o /dev/null -m 2 "http://127.0.0.1:$port"; }
t3_answers_as() { [ "$(curl -fs -m 2 "http://127.0.0.1:$port/.well-known/t3/environment" | jq -r '.serverVersion // empty' 2>/dev/null)" = "$1" ]; }
t3_broken() { systemctl --user --no-pager status "$unit" || true; tail -20 "$home/t3.log"; exit 1; }
# t3_copy <userdata> <copy>   T3's userdata as it is, with T3 stopped: the SQLite files with their -wal and -shm. The
# attachments are hard links, since T3 does not change those files. Exit 1 at the first file that does not copy.
t3_copy() {
  local e
  mkdir -p "$2" || return 1
  for e in "$1"/* "$1"/.[!.]*; do
    [ -e "$e" ] || continue
    if [ "${e##*/}" = attachments ]; then cp -al "$e" "$2/" || return 1; else cp -a "$e" "$2/" || return 1; fi
  done
}
# t3_move <old> <new>   T3 stopped with its keeper, its userdata copied to userdata.before-<old>, config.toml names the
# new T3, and T3 starts. A new T3 that does not answer, as serverVersion <new>, goes: its userdata moves aside to
# userdata.failed-<new>, the copy moves back whole, and the old T3 starts again. Only the latest of each copy stays.
# A copy that fails starts the old T3 again at once, untouched. <old> is the T3 that ran on this userdata; either
# way out of a failure it is what config.toml names, and <new> waits in t3-next for the next Update T3.
t3_move() {
  local old=$1 new=$2 ud=$HOME/.t3/userdata out why
  t3_guard "Updating T3"
  systemctl --user stop "$keep" "$unit"
  rm -rf "$HOME"/.t3/userdata.before-*
  if [ -d "$ud" ] && ! out=$(t3_copy "$ud" "$HOME/.t3/userdata.before-$old" 2>&1); then
    rm -rf "$HOME/.t3/userdata.before-$old"
    tool_ver[npm:t3]=$old
    tool_versions
    echo "$new" > "$t3_next_file"
    systemctl --user start "$unit" "$keep"
    unit_answers "$unit" t3_answers || t3_broken
    echo "!! T3 $new: its data could not be copied (${out##*$'\n'}); T3 $old stays"
    outcome=failed
    return 0
  fi
  tool_ver[npm:t3]=$new
  tool_versions
  systemctl --user restart "$unit"
  if out=$(unit_answers "$unit" t3_answers_as "$new"); then
    [ -z "$out" ] || printf '%s\n' "$out"
    rm -f "$t3_next_file"
    echo "T3 $new answers; T3 $old's userdata is kept in $HOME/.t3/userdata.before-$old until the next update"
    return 0
  fi
  [ -z "$out" ] || printf '%s\n' "$out"
  why=${out##*$'\n'}
  why=${why#!! }
  systemctl --user stop "$keep" "$unit"
  rm -rf "$HOME"/.t3/userdata.failed-*
  [ ! -d "$ud" ] || mv "$ud" "$HOME/.t3/userdata.failed-$new"
  [ ! -d "$HOME/.t3/userdata.before-$old" ] || mv "$HOME/.t3/userdata.before-$old" "$ud"
  tool_ver[npm:t3]=$old
  tool_versions
  echo "$new" > "$t3_next_file"
  systemctl --user restart "$unit"
  unit_answers "$unit" t3_answers || t3_broken
  echo "!! T3 $new did not answer (${why:-no answer}): back on T3 $old, with its threads as before the update"
  outcome=failed
}
t3_runs=$(curl -fs -m 3 "http://127.0.0.1:$port/.well-known/t3/environment" | jq -r '.serverVersion // empty' 2>/dev/null || true)
t3_serving=$(cd && mise current npm:t3 2>/dev/null || true)
t3_installed=$(t3_installed_version)
if [ -n "$t3_runs" ] && [ -n "$t3_installed" ] && [ "$t3_runs" != "$t3_installed" ]; then
  # An older box.sh's T3 runs outside the unit and holds the port, so a restart of the unit could not replace it.
  if [ "${KITCHEN_UPDATE_T3:-}" = 1 ] && systemctl --user -q is-active "$unit" 2>/dev/null; then
    echo "T3 $t3_runs runs and $t3_installed is installed: restarting T3"
    # The T3 to go back to is the one that ran on this userdata, also when config.toml names another; the one
    # config.toml names only when that one is no longer installed.
    t3_old=$t3_serving
    if (cd && mise where "npm:t3@$t3_runs" >/dev/null 2>&1); then t3_old=$t3_runs; fi
    if [ "$t3_old" != "$t3_installed" ]; then
      t3_move "$t3_old" "$t3_installed"
    else
      t3_guard "Updating T3"
      systemctl --user restart "$unit"
      unit_answers "$unit" t3_answers || t3_broken
    fi
    wrote=1
  else
    echo "T3 $t3_runs runs and $t3_installed is installed: it runs from T3's next start, or from Update on the Kitchen's Dashboard"
  fi
elif [ -n "$t3_runs" ] && [ "${KITCHEN_UPDATE_T3:-}" = 1 ] && systemctl --user -q is-active "$unit" 2>/dev/null &&
  t3_older=$(t3_older_agents) && [ -n "$t3_older" ]; then
  # A T3 started through its shim keeps the agent CLIs of its start; box.sh serve starts it so that they move.
  echo "T3 $t3_runs runs with $t3_older: restarting T3"
  t3_guard "Updating T3"
  systemctl --user restart "$unit"
  unit_answers "$unit" t3_answers || t3_broken
  wrote=1
elif ! t3_answers; then
  if [ -n "$t3_installed" ] && [ -n "$t3_serving" ] && [ "$t3_installed" != "$t3_serving" ]; then
    echo "T3 does not answer, and $t3_installed is installed: T3 starts on it"
    t3_move "$t3_serving" "$t3_installed"
  else
    # Restarted, not started: a T3 that runs and does not answer is repaired too.
    t3_guard "Restarting $unit"
    systemctl --user restart "$unit"
    unit_answers "$unit" t3_answers || t3_broken
  fi
  wrote=1
fi
# The keeper starts with a T3 the unit runs. Beside an older box.sh's T3 it would start the unit on a port that T3
# holds, so then both take over at the next boot.
if systemctl --user -q is-active "$unit" 2>/dev/null && ! systemctl --user -q is-active "$keep" 2>/dev/null; then
  systemctl --user -q start "$keep"
  wrote=1
fi
[ -n "$wrote" ] || already
echo "T3 answers on http://$(hostname -f):$port (${title:-${slug:-link}})"

# T3's browser at a Launch: the note decides, with no T3 run. A Box the image set up for this T3 is `already` at once.
# Else `box.sh browser` installs what is missing in the background, so the Launch does not wait; the next Launch
# reports what that run could not do.
step "browser: T3's built-in browser, set up for the T3 that serves and the one installed"
# shellcheck disable=SC2046 # one version a word
if browser_ready $(printf '%s\n' "$t3_runs" "$t3_installed" | awk 'NF && !seen[$0]++'); then
  already
elif systemctl --user -q is-active kitchen-browser.service 2>/dev/null; then
  echo "its setup runs in the background already: $browser_log"
else
  last=$(awk '/^-- browser /{run = ""} {run = run $0 "\n"} END {printf "%s", run}' "$browser_log" 2>/dev/null | grep '^!! ' || true)
  [ -z "$last" ] || printf '%s\n' "$last" | sed 's/^!! /!! the last setup in the background: /'
  if systemd-run --user --quiet --collect --unit=kitchen-browser -p "StandardOutput=append:$browser_log" \
    -p StandardError=inherit /bin/bash "$home/box/box.sh" browser "$port"; then
    echo "its setup runs in the background: $browser_log"
  else
    echo "!! the setup of T3's browser did not start: the next Launch tries again"
    outcome=failed
  fi
fi

# The tenant sidecar ends HTTPS for the Box's names (ADR-0037): <box>.<domain> goes to the Box's default port, T3's,
# which the Kitchen's sc create sets, and <port>-<box>.<domain> to a port on the Box's open list. The Box opens T3's
# port at every Launch, and 8000 to 8999 once: a port the user closed stays closed, and ports-opened marks the range
# as opened. A Link Box gets T3's port alone: what a stranger's text makes it serve is not published. A Box set up
# before had a router on its default port 3000 for its names. It goes once the default port, which the guest API
# reads, is T3's, and stays while that port is another or cannot be read.
if [ "$kind" = link ]; then
  step "ports: T3's port $port alone open behind the Box's HTTPS names"
else
  step "ports: T3's port $port and 8000 to 8999 open behind the Box's HTTPS names"
fi
wrote=''
router=kitchen-router.service
default_port=$(curl -fsS -m 5 --unix-socket /dev/incus/sock http://guest/1.0/config/user.sandcastle.v2.default-port 2>/dev/null ||
  cat /etc/sandcastle/default-port 2>/dev/null || true)
if [ -e "$HOME/.config/systemd/user/$router" ] && [ "$default_port" != "$port" ]; then
  echo "   the Box's names go to its default port ${default_port:-unknown}, not T3's $port: the router stays"
elif [ -e "$HOME/.config/systemd/user/$router" ]; then
  systemctl --user -q disable --now "$router" || true
  rm -f "$HOME/.config/systemd/user/$router" "$home/router.caddyfile"
  systemctl --user daemon-reload
  wrote=1
fi
ports_dir=/etc/sandcastle/ports.d
ports_opened=$home/ports-opened
sc_port=$(command -v sc-port || echo /.sc/platform/bin/sc-port)
open_ports() { if [ -x "$sc_port" ]; then "$sc_port" list; else ls -A "$ports_dir" 2>/dev/null; fi; }
range=''
[ "$kind" = link ] || [ -e "$ports_opened" ] || range=$(seq 8000 8999)
# shellcheck disable=SC2086 # the range is meant to split
mapfile -t closed < <(printf '%s\n' "$port" $range | sort -nu | grep -vxF -f <(open_ports || true))
if [ "${#closed[@]}" = 0 ]; then
  [ -n "$wrote" ] || already
elif [ -x "$sc_port" ]; then
  "$sc_port" open "${closed[@]}" >/dev/null || { echo "!! sc-port could not open the Box's ports"; outcome=failed; }
elif [ -d "$ports_dir" ] && [ -w "$ports_dir" ]; then
  for p in "${closed[@]}"; do : > "$ports_dir/$p"; done
else
  echo "!! no sc-port and no writable $ports_dir on this box: its HTTPS names reach none of its ports"
  outcome=failed
fi
[ "$outcome" = failed ] || [ -z "$range" ] || : > "$ports_opened"

step "project: $work"
cd "$work"
# `t3 serve` does not register the project; `thread list` fails until it is.
if t3 thread list >/dev/null 2>&1; then already; else t3 project add .; fi
if [ -z "$prompt" ]; then
  end
  exit 0
fi

step "thread: $thread_title, for an agent to read $about"
# A rerun keeps the thread it started. T3 names each thread's page in "link"; the launch page needs its path.
# Prints nothing without a thread $thread_title or when T3 cannot list them, and "-" for a link that is not a URL.
thread_path() {
  t3 thread list --json | node -e '
    const threads = JSON.parse(require("fs").readFileSync(0, "utf8"));
    const thread = threads.find((t) => t.title === process.argv[1]);
    if (!thread) process.exit(0);
    try { console.log(new URL(thread.link).pathname); } catch { console.log("-"); }' "$thread_title"
}
if [ -n "$(thread_path)" ]; then
  echo "thread $thread_title exists"
  # A message sent with this Launch that finds its title taken starts nothing; the launcher must hear it.
  [ "$sent_thread" != 1 ] ||
    echo "!! the launcher's message started no thread: a thread titled $thread_title exists. Give the message a new title"
  already
else
  # The project T3 adds here has no default model; these are the launch's, or the launcher's. The message goes on
  # stdin: T3 reads an argument that starts with a dash as a flag. A read-only Box's first thread opens with that.
  opening=''
  case $outlet in
    fork) way="push a change to the fork ${GH_FORK:-} and give the person the link that opens its pull request" ;;
    fork-first) way="ask the person to fork it on GitHub, and hand over a change as a patch until then" ;;
    *) way="hand over a change as a patch" ;;
  esac
  [ "${GH_PUSH:-}" != 0 ] ||
    opening="This Box can read $slug but cannot push to it: $way, as the section \"This Box is read-only\" of your \
instructions says.

"
  printf '%s' "$opening$prompt${kitchen_note:+

$kitchen_note}" | t3 thread start . - --title "$thread_title" --provider "$provider" --model "$model"
fi
[ "$sent_thread" != 1 ] || : > "$home/thread/started"
echo "Thread path: $(thread_path)"
end
