#!/usr/bin/env bash
# Set up a Sandcastle machine as a workstation that drives agents: sc signed in to your
# installs, jot signed in, 1Password through a service account, gh, Claude Code and Codex,
# and optionally admin Incus remotes so sc-adm can deploy from the machine. The machine is
# not a tailnet node of its own unless --tailnet-node: the host routes the tailnet addresses
# of the Incus remotes, except the sidecar of the machine's own tenant, which a machine cannot
# reach that way.
#
# Run it from a computer where sc already works. Every step can run again: it skips what is
# done. Nothing secret goes on a command line: the 1Password token is read from a file and
# copied over ssh.
#
#   scripts/workstation.sh [flags] /install/tenant/project/machine   (or remote:project:machine)
#
#   --op-token-file F          1Password service account token; stored as ~/.config/op/sa-token
#   --sc-host URL              an Auth App to sign in to (repeatable; default: every install in
#                              ~/.config/sandcastle/config.yml)
#   --admin-remote NAME        trust a new client certificate of the machine on this admin Incus
#                              remote and add the remote there, for sc-adm (repeatable; default none)
#   --tailnet-node             join the machine to the tailnet as its own node (never with
#                              --accept-routes: the route to its own subnet cuts ssh off), so the
#                              remote of its own tenant answers too; prints a link to approve
#   --proxy-from-kitchen R:P/I take the model proxy (KITCHEN_PROXY_URL and its key) from the
#                              Kitchen's /etc/kitchen/env on Incus remote R, project P, instance I
#                              (e.g. de01:gutemine-moyn-services/kitchen), and point Claude Code,
#                              Codex and agy at it as a Kitchen Box does
#   --gh-token                 give the machine this computer's gh token instead of a gh sign-in
#   --jot-token                give the machine a new jot automation token (90 days) instead of a
#                              jot sign-in
#   --t3                       install T3 (npm:t3, the Kitchen Boxes' pin) and agy, and run T3 as a
#                              systemd user service on the machine's default port, so its HTTPS name
#                              (tailnet only) reaches it; with --proxy-from-kitchen agy and T3's
#                              Antigravity use the model proxy
#   --pair                     print a T3 pairing link (15 minutes) for a phone or browser
#   --auto-pair [PORT]         serve an auto-pair page on PORT (default 8001): every visit mints a
#                              pairing token and redirects to T3's /pair, so a device pairs by opening
#                              one bookmark. Anyone on the tailnet who opens it gets T3 on the machine
#   --jot-server URL           default: https://jot.moyn.dev
#   --skip-login               set up the tools only; no interactive sign-ins
#   --git-email E              commit identity on the machine: E, with this computer's git user.name
#   --home-repo OWNER/REPO[@BRANCH]
#                              clone a Home Repo to ~/home (needs gh) and use it as the machine's global
#                              context for Claude Code and Codex: global/workstation.md, else
#                              global/AGENTS.md, else AGENTS.md; skills/* and .claude/skills/*, and claude/managed-settings.json
#   --ssh-host HOST            let the machine reach HOST, a name this computer's ssh knows: authorizes the
#                              machine's own key there and pins HOST's host key (repeatable)
#   --mcp NAME                 copy the MCP server NAME, with its token, from this computer's Claude Code
#                              (repeatable)
#   --kitchen-mcp URL          add a Kitchen's MCP server; it uses the machine's jot token (--jot-token)
#   --kitchen-workstation URL  sign the machine up as a Workstation of the Kitchen at URL (sc workstation
#                              sign-up: prints a code to type at the Kitchen) and install its service
#                              sc-workstation, which links the Boxes the Kitchen gives it into the
#                              machine's T3; needs T3 on the machine (--t3). A machine that has a key
#                              already is not signed up again
#   --gitea-token-file F       sign tea and git in to --gitea-url with the access token in F
#   --gitea-url URL            default: https://git.moyn.dev
#
# Two contexts (say private and business) are two machines, each with its own --home-repo, --git-email,
# --mcp and --ssh-host: sessions, memory and tokens then never mix. Do not sign sc in on one of them
# to an install where you own the other (--skip-login): sc opens every machine of your tenants.
#
# The proxy and jot values go to ~/.config/workstation/agent.env (mode 600), which ~/.profile and
# ~/.bashrc load.
set -euo pipefail

die() { echo "workstation: $*" >&2; exit 1; }
step() { echo "== $*"; }

op_token_file="" tailnet_node=0 jot_server="https://jot.moyn.dev" skip_login=0
kitchen="" gh_token=0 jot_token=0 t3=0 pair=0 auto_pair=""
t3_version="0.1.17" agy_version="1.5.31" # the pins of images/box/mise.toml
git_email="" home_repo="" kitchen_mcp="" kitchen_workstation="" gitea_token_file="" gitea_url="https://git.moyn.dev"
sc_hosts=() admin_remotes=() ssh_hosts=() mcps=() target=""
while (($#)); do
  case "$1" in
    --op-token-file) op_token_file="${2:?}"; shift 2 ;;
    --sc-host) sc_hosts+=("${2:?}"); shift 2 ;;
    --admin-remote) admin_remotes+=("${2:?}"); shift 2 ;;
    --jot-server) jot_server="${2:?}"; shift 2 ;;
    --skip-login) skip_login=1; shift ;;
    --tailnet-node) tailnet_node=1; shift ;;
    --proxy-from-kitchen) kitchen="${2:?}"; shift 2 ;;
    --gh-token) gh_token=1; shift ;;
    --jot-token) jot_token=1; shift ;;
    --t3) t3=1; shift ;;
    --pair) pair=1; shift ;;
    --git-email) git_email="${2:?}"; shift 2 ;;
    --home-repo) home_repo="${2:?}"; shift 2 ;;
    --ssh-host) ssh_hosts+=("${2:?}"); shift 2 ;;
    --mcp) mcps+=("${2:?}"); shift 2 ;;
    --kitchen-mcp) kitchen_mcp="${2:?}"; shift 2 ;;
    --kitchen-workstation) kitchen_workstation="${2:?}"; shift 2 ;;
    --gitea-token-file) gitea_token_file="${2:?}"; shift 2 ;;
    --gitea-url) gitea_url="${2:?}"; shift 2 ;;
    --auto-pair) if [[ ${2:-} =~ ^[0-9]+$ ]]; then auto_pair="$2"; shift 2; else auto_pair=8001; shift; fi ;;
    -h | --help) sed -n '2,/^set -euo/{/^set -euo/!p}' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) die "unknown flag $1" ;;
    *) [[ -z $target ]] || die "one machine only"; target="$1"; shift ;;
  esac
done
[[ $target == /*/*/*/* || $target == *:*:* ]] || die "name the machine as /install/tenant/project/machine or remote:project:machine"
[[ -z $op_token_file || -r $op_token_file ]] || die "cannot read $op_token_file"
[[ -z $gitea_token_file || -r $gitea_token_file ]] || die "cannot read $gitea_token_file"
[[ -z $home_repo || $home_repo =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+(@[A-Za-z0-9._/-]+)?$ ]] || die "--home-repo takes OWNER/REPO[@BRANCH]"
for m in "${mcps[@]}"; do
  jq -e --arg m "$m" '.mcpServers[$m]' ~/.claude.json >/dev/null || die "no MCP server $m in ~/.claude.json"
done
[[ -z $kitchen || $kitchen == *:*/* ]] || die "--proxy-from-kitchen takes remote:project/instance"
[[ -z $kitchen_workstation || $kitchen_workstation == https://* || $kitchen_workstation == http://* ]] ||
  die "--kitchen-workstation takes the Kitchen's URL"
command -v sc >/dev/null || die "sc is not installed here"

sep=":"; [[ $target == /* ]] && sep="/"
machine="${target##*"$sep"}"
rest="${target%"$sep"*}"
project="${rest##*"$sep"}"
# sc reads /install/tenant/project/machine as project:machine, and a project named like a remote as that remote.
if awk '/^installs:/{on=1;next} on&&/^[^ ]/{on=0} on{sub(":","",$1);print $1}' ~/.config/sandcastle/config.yml | grep -xF "$project" >/dev/null; then
  die "the project $project has the name of an sc remote on this computer, and sc would take it for that; use another project"
fi
host="$machine.$project" # the Host entry sc connect writes to ~/.config/sandcastle/ssh_config

if ((${#sc_hosts[@]} == 0)); then
  # The Auth Apps this computer is signed in to, once each.
  mapfile -t sc_hosts < <(awk '/^installs:/{on=1;next} on&&/^[^ ]/{on=0} on{print $2}' \
    ~/.config/sandcastle/config.yml | sort -u)
fi

step "machine $target"
if ! sc connect -q "$target" -- true 2>/dev/null; then
  sc create "$target" --nesting
  sc connect -q "$target" -- true
fi
on() { ssh -o BatchMode=yes "$host" "$@"; }

step "packages"
on 'bash -s' <<'EOF'
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
need=()
for p in git jq tmux curl ca-certificates unzip incus-client; do dpkg -s "$p" >/dev/null 2>&1 || need+=("$p"); done
if ((${#need[@]})); then sudo -E apt-get update -qq && sudo -E apt-get install -y -qq "${need[@]}" >/dev/null 2>&1; fi
command -v ~/.local/bin/mise >/dev/null || curl -fsSL https://mise.run | sh >/dev/null 2>&1
grep -q 'mise activate' ~/.bashrc 2>/dev/null || echo 'eval "$(~/.local/bin/mise activate bash)"' >> ~/.bashrc
EOF

step "agent tools (mise: node, claude, codex, gh, op, herdr, jj)"
on '~/.local/bin/mise use -g -q node@24 claude codex gh op herdr jj >/dev/null && ~/.local/bin/mise reshim'

step "sc and jot (this computer's binaries)"
on 'mkdir -p ~/.local/bin'
scp -q "$(readlink -f "$(command -v sc)")" "$host:.local/bin/sandcastle"
on 'cd ~/.local/bin && ln -sf sandcastle sc && ln -sf sandcastle sc-adm'
if command -v jot >/dev/null; then scp -q "$(readlink -f "$(command -v jot)")" "$host:.local/bin/jot"; fi
on 'grep -q "mise/shims" ~/.profile 2>/dev/null || echo "export PATH=\$HOME/.local/bin:\$HOME/.local/share/mise/shims:\$PATH" >> ~/.profile'

if [[ -n $op_token_file ]]; then
  step "1Password service account"
  on 'umask 077; mkdir -p ~/.config/op; cat > ~/.config/op/sa-token' < "$op_token_file"
  on 'grep -q OP_SERVICE_ACCOUNT_TOKEN ~/.profile || echo "export OP_SERVICE_ACCOUNT_TOKEN=\"\$(cat ~/.config/op/sa-token)\"" >> ~/.profile'
fi

# agent_env   merges the KEY=value lines on stdin into the machine's agent.env, replacing those keys
agent_env() {
  on 'umask 077; mkdir -p ~/.config/workstation; f=~/.config/workstation/agent.env; touch "$f"
    new=$(cat); keys=$(printf "%s\n" "$new" | cut -d= -f1 | paste -sd"|")
    { grep -vE "^($keys)=" "$f" || true; printf "%s\n" "$new"; } > "$f.new" && mv "$f.new" "$f"
    for rc in ~/.profile ~/.bashrc; do
      grep -qF workstation/agent.env "$rc" || echo "set -a; . ~/.config/workstation/agent.env; set +a" >> "$rc"
    done'
}

if [[ -n $kitchen ]]; then
  step "model proxy from the Kitchen $kitchen"
  k_remote="${kitchen%%:*}" k_rest="${kitchen#*:}"
  k_env="$(incus exec "$k_remote:${k_rest#*/}" --project "${k_rest%%/*}" -- \
    grep -E '^KITCHEN_PROXY_(URL|API_KEY)=' /etc/kitchen/env | tr -d '"')"
  purl="$(sed -n 's/^KITCHEN_PROXY_URL=//p' <<<"$k_env")"
  pkey="$(sed -n 's/^KITCHEN_PROXY_API_KEY=//p' <<<"$k_env")"
  unset k_env
  [[ -n $purl && -n $pkey ]] || die "the Kitchen at $kitchen has no model proxy"
  echo "proxy: $purl"
  agent_env <<EOF
PROXY_API_KEY=$pkey
ANTHROPIC_BASE_URL=$purl
ANTHROPIC_AUTH_TOKEN=$pkey
GEMINI_API_KEY=$pkey
GOOGLE_GEMINI_BASE_URL=$purl
EOF
  unset pkey
  # Codex's provider, as box.sh writes it. A config that has one already stays as it is.
  on "bash -s" <<EOF
mkdir -p ~/.codex; touch ~/.codex/config.toml
if ! grep -q '^\[model_providers.proxy\]' ~/.codex/config.toml; then
  { printf 'model_provider = "proxy"\n\n'; grep -v '^model_provider *=' ~/.codex/config.toml; cat <<'TOML'

[model_providers.proxy]
name = "model proxy"
base_url = "$purl/v1"
wire_api = "responses"
requires_openai_auth = false
env_key = "PROXY_API_KEY"
TOML
  } > ~/.codex/config.toml.new && mv ~/.codex/config.toml.new ~/.codex/config.toml
fi
EOF
fi

if ((gh_token)); then
  step "gh: this computer's token"
  if ! on 'bash -lc "gh auth status >/dev/null 2>&1"'; then
    gh auth token | on 'bash -lc "gh auth login --with-token --git-protocol https"'
  fi
  on 'bash -lc "gh auth setup-git"'
fi

if ((jot_token)); then
  step "jot: an automation token"
  if ! on 'bash -lc "jot ls --mine >/dev/null 2>&1"'; then
    jot identity automation-token create --label "workstation-$machine-$project" --server "$jot_server" --json |
      jq -r '"JOT_TOKEN=" + (.token // .secret // .value)' | { cat; printf 'JOT_SERVER=%s\nJOT_DISABLE_KEYRING=1\n' "$jot_server"; } | agent_env
  fi
fi

if [[ -n $git_email ]]; then
  step "git identity $git_email"
  printf '%s\n%s\n' "$(git config --global user.name)" "$git_email" |
    on 'read -r n; read -r e; git config --global user.name "$n"; git config --global user.email "$e"
      git config --global init.defaultBranch main; git config --global push.autoSetupRemote true'
fi

if ((${#ssh_hosts[@]})); then
  step "the machine's own SSH key"
  on '[ -f ~/.ssh/id_ed25519 ] || ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519 -C "workstation-$(hostname -f)"'
  pub="$(on 'cat ~/.ssh/id_ed25519.pub')"
  for h in "${ssh_hosts[@]}"; do
    step "ssh to $h"
    conf="$(ssh -G "$h")"
    h_name="$(awk '$1=="hostname"{print $2; exit}' <<<"$conf")"
    h_user="$(awk '$1=="user"{print $2; exit}' <<<"$conf")"
    h_port="$(awk '$1=="port"{print $2; exit}' <<<"$conf")"
    # Over this computer's verified connection: authorize the key, and read the host key to pin.
    h_key="$(printf '%s\n' "$pub" | ssh -o BatchMode=yes "$h" 'umask 077; read -r k; mkdir -p ~/.ssh
      f=~/.ssh/authorized_keys; touch "$f"
      grep -qxF "$k" "$f" || { [ -z "$(tail -c1 "$f")" ] || echo >> "$f"; printf "%s\n" "$k" >> "$f"; }
      cut -d" " -f1,2 /etc/ssh/ssh_host_ed25519_key.pub')"
    [[ $h_key == ssh-ed25519\ * ]] || die "$h shows no ed25519 host key"
    printf '%s\n' "$h" "$h_name" "$h_user" "$h_port" "$h_key" | on 'umask 077
      read -r h; read -r name; read -r user; read -r port; read -r key
      mkdir -p ~/.ssh/workstation.d; touch ~/.ssh/config
      printf "Host %s\n  HostName %s\n  User %s\n  Port %s\n  HostKeyAlias %s\n  IdentityFile ~/.ssh/id_ed25519\n" \
        "$h" "$name" "$user" "$port" "$h" > ~/.ssh/workstation.d/"$h"
      grep -qxF "Include workstation.d/*" ~/.ssh/config ||
        { { echo "Include workstation.d/*"; cat ~/.ssh/config; } > ~/.ssh/config.new && mv ~/.ssh/config.new ~/.ssh/config; }
      ssh-keygen -R "$h" >/dev/null 2>&1 || true
      printf "%s %s\n" "$h" "$key" >> ~/.ssh/known_hosts'
  done
fi

if [[ -n $home_repo ]]; then
  step "Home Repo $home_repo in ~/home"
  home_ref=""; [[ $home_repo != *@* ]] || home_ref="${home_repo#*@}"
  on "bash -ls -- '${home_repo%%@*}' '$home_ref'" <<'EOF'
set -euo pipefail
if [ -d ~/home/.git ]; then git -C ~/home pull -q --ff-only || echo "~/home: local work, not updated"
else gh repo clone "$1" ~/home -- -q ${2:+--branch "$2"}; fi
# link SOURCE TARGET: a file or folder the person made themselves is never replaced
link() {
  mkdir -p "${2%/*}"
  if [ -e "$2" ] && [ ! -L "$2" ]; then echo "kept your own $2"; else ln -sfn "$1" "$2"; fi
}
for g in ~/home/global/workstation.md ~/home/global/AGENTS.md ~/home/AGENTS.md; do
  [ -f "$g" ] || continue
  link "$g" ~/.claude/CLAUDE.md
  link "$g" ~/.codex/AGENTS.md
  break
done
for s in ~/home/skills/*/ ~/home/.claude/skills/*/; do
  [ -f "$s/SKILL.md" ] || continue
  s="${s%/}"
  link "$s" ~/.claude/skills/"${s##*/}"
  link "$s" ~/.codex/skills/"${s##*/}"
done
if [ -f ~/home/claude/managed-settings.json ]; then
  sudo mkdir -p /etc/claude-code/managed-settings.d
  sudo ln -sfn ~/home/claude/managed-settings.json /etc/claude-code/managed-settings.d/home.json
  # Claude Code installs these by itself, at a start, only from some marketplace sources. Let it, then add
  # what is missing: installing first would leave each plugin there twice.
  s=~/home/claude/managed-settings.json
  timeout 90 claude -p 'reply with only: ok' >/dev/null 2>&1 </dev/null || true
  have="$(claude plugin list 2>/dev/null </dev/null)"
  claude plugin marketplace add anthropics/claude-plugins-official >/dev/null 2>&1 || true
  jq -r '.extraKnownMarketplaces // {} | .[].source | .repo // .url' "$s" | while read -r m; do
    claude plugin marketplace add "$m" >/dev/null 2>&1 </dev/null || echo "marketplace $m: not added"
  done
  jq -r '.enabledPlugins // {} | to_entries[] | select(.value) | .key' "$s" | while read -r p; do
    grep -qF "$p" <<<"$have" && continue
    claude plugin install "$p" >/dev/null 2>&1 </dev/null || echo "plugin $p: NOT installed"
  done
fi
EOF
fi

# add_mcps   merges the {name: server} object on stdin into the machine's ~/.claude.json
add_mcps() {
  on 'umask 077; f=~/.claude.json; [ -s "$f" ] || echo "{}" > "$f"
    jq --slurpfile new /dev/stdin ".mcpServers = ((.mcpServers // {}) + \$new[0])" "$f" > "$f.new" && mv "$f.new" "$f"'
}
if ((${#mcps[@]})); then
  step "MCP servers: ${mcps[*]}"
  jq '.mcpServers | with_entries(select(.key as $k | $ARGS.positional | index($k)))' ~/.claude.json --args "${mcps[@]}" | add_mcps
fi
if [[ -n $kitchen_mcp ]]; then
  step "Kitchen MCP $kitchen_mcp"
  jq -n --arg u "$kitchen_mcp" '{kitchen: {type: "http", url: $u, headers: {Authorization: "Bearer ${JOT_TOKEN}"}}}' | add_mcps
fi

if [[ -n $gitea_token_file ]]; then
  step "tea and git for $gitea_url"
  command -v tea >/dev/null || die "tea is not installed here"
  scp -q "$(readlink -f "$(command -v tea)")" "$host:.local/bin/tea"
  # tea reads the token from its environment, so it is on no command line.
  on "bash -lc 'read -r GITEA_SERVER_TOKEN; export GITEA_SERVER_TOKEN
    tea login list -o simple 2>/dev/null | grep -cF \"$gitea_url\" >/dev/null ||
      tea login add --name workstation --url \"$gitea_url\" --git-credentials'" < "$gitea_token_file"
fi

if ((t3)); then
  step "T3 $t3_version and agy $agy_version"
  on "~/.local/bin/mise use -g -q 'npm:t3@$t3_version' 'github:google-antigravity/antigravity-cli[rename_exe=agy]@$agy_version' >/dev/null && ~/.local/bin/mise reshim"
  on 'bash -ls' <<'EOF'
set -euo pipefail
# The machine's default port is where its HTTPS name goes (sc host shows both).
port=$(curl -fsS -m 5 --unix-socket /dev/incus/sock http://guest/1.0/config/user.sandcastle.v2.default-port 2>/dev/null || true)
[[ $port =~ ^[0-9]+$ ]] || port=3000
mkdir -p ~/work ~/.config/systemd/user
# With the model proxy, agy and T3's Antigravity use it, as on a Kitchen Box (images/box/box.sh, step proxy).
if [ -n "${PROXY_API_KEY:-}" ]; then
  a=~/.gemini/antigravity-cli/settings.json t=~/.t3/userdata/settings.json
  mkdir -p "${a%/*}" "${t%/*}"
  { cat "$a" 2>/dev/null || true; } | jq -s '(.[0] // {}) + {"modelProvider": "gemini"}' > "$a.new" && mv "$a.new" "$a"
  { cat "$t" 2>/dev/null || true; } | jq -s --arg k "$PROXY_API_KEY" '(.[0] // {}) | .providerInstances = ((.providerInstances // {}) +
    {"antigravity": {"driver": "antigravity", "enabled": true, "config": {"authMethod": "gemini-api-key", "apiKey": $k}}})' \
    > "$t.new" && chmod 600 "$t.new" && mv "$t.new" "$t"
fi
cat > ~/.config/systemd/user/workstation-t3.service.new <<UNIT
# Written by scripts/workstation.sh.
[Unit]
Description=T3 for the workstation, in ~/work

[Service]
ExecStart=/bin/bash -lc 'cd ~/work && exec t3 serve --host 0.0.0.0 --port $port ~/work'
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
UNIT
changed=0
cmp -s ~/.config/systemd/user/workstation-t3.service.new ~/.config/systemd/user/workstation-t3.service || changed=1
mv ~/.config/systemd/user/workstation-t3.service.new ~/.config/systemd/user/workstation-t3.service
[ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null)" = yes ] || sudo loginctl enable-linger "$USER"
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
for _ in $(seq 10); do [ -S "$XDG_RUNTIME_DIR/systemd/private" ] && break; sleep 1; done
systemctl --user daemon-reload
systemctl --user -q enable workstation-t3.service
if ((changed)) || ! curl -fs -o /dev/null -m 3 "http://127.0.0.1:$port"; then systemctl --user restart workstation-t3.service; fi
for _ in $(seq 90); do curl -fs -o /dev/null -m 2 "http://127.0.0.1:$port" && break; sleep 1; done
curl -fs -o /dev/null -m 2 "http://127.0.0.1:$port" || { journalctl --user -u workstation-t3 -n 20 --no-pager; exit 1; }
command -v sc-port >/dev/null && { sc-port list | grep -cx "$port" >/dev/null || sc-port open "$port" >/dev/null; }
echo "T3 answers on port $port"
EOF
  https="$(sc host "$target" 2>/dev/null | awk '$1=="https" && !n++{print $2}')"
  [[ -z $https ]] || echo "T3: $https (tailnet only)"
fi

if [[ -n $auto_pair ]]; then
  step "T3 auto-pair on port $auto_pair"
  https="$(sc host "$target" 2>/dev/null | awk '$1=="https" && !n++{print $2}')"
  [[ -n $https ]] || die "sc host shows no HTTPS name for $target"
  on 'mkdir -p ~/.local/bin && cat > ~/.local/bin/t3-auto-pair && chmod 755 ~/.local/bin/t3-auto-pair' <<'PY'
#!/usr/bin/env python3
# Written by scripts/workstation.sh. GET / mints a T3 pairing token and redirects to T3's /pair.
import http.server, os, re, subprocess, time
T3 = os.environ["T3_HTTPS"]
class Pair(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.split("?")[0] != "/":
            self.send_error(404); return
        label = "auto-pair %s %s" % (self.headers.get("X-Forwarded-For", self.client_address[0]), time.strftime("%F %T"))
        out = subprocess.run(["t3", "pair", "--ttl", "2m", "--label", label], capture_output=True, text=True).stdout
        m = re.search(r"^Token: (\S+)", out, re.M)
        if not m:
            self.send_error(503, "T3 gave no pairing token; is workstation-t3 running?"); return
        self.send_response(302)
        self.send_header("Location", "%s/pair#token=%s" % (T3, m.group(1)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
    def log_message(self, *a): pass
http.server.ThreadingHTTPServer(("0.0.0.0", int(os.environ["PORT"])), Pair).serve_forever()
PY
  on "bash -ls" <<EOF
set -euo pipefail
mkdir -p ~/.config/systemd/user
cat > ~/.config/systemd/user/workstation-t3-auto-pair.service <<UNIT
# Written by scripts/workstation.sh.
[Unit]
Description=T3 auto-pair: every visit mints a pairing token
After=workstation-t3.service

[Service]
Environment=PORT=$auto_pair T3_HTTPS=$https
ExecStart=/bin/bash -lc 'exec ~/.local/bin/t3-auto-pair'
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
UNIT
export XDG_RUNTIME_DIR=\${XDG_RUNTIME_DIR:-/run/user/\$(id -u)}
systemctl --user daemon-reload
systemctl --user -q enable workstation-t3-auto-pair.service
systemctl --user restart workstation-t3-auto-pair.service
command -v sc-port >/dev/null && { sc-port list | grep -cx $auto_pair >/dev/null || sc-port open $auto_pair >/dev/null; }
for _ in \$(seq 20); do curl -s -o /dev/null -m 2 http://127.0.0.1:$auto_pair/x && break; sleep 1; done
EOF
  echo "Auto-pair: https://$auto_pair-${https#https://} (tailnet only; bookmark it)"
fi

if ((pair)); then
  step "T3 pairing link (15 minutes)"
  # t3 pair names the machine by its tailnet address over http; the link goes to its HTTPS name instead.
  https="$(sc host "$target" 2>/dev/null | awk '$1=="https" && !n++{print $2}')"
  token="$(on "bash -lc 't3 pair --ttl 15m --label \"workstation \$(date +%F-%H%M)\"'" | sed -n 's/^Token: //p')"
  [[ -n $token ]] || die "t3 pair gave no token: is T3 running (--t3)?"
  url="${https:-http://$host:3000}/pair#token=$token"
  echo "Pairing link: $url"
  echo "App link:     t3code://pair?pairingUrl=$(jq -rn --arg u "$url" '$u|@uri')"
fi

if ((tailnet_node)); then
  step "tailnet node"
  on 'command -v tailscale >/dev/null || curl -fsSL https://tailscale.com/install.sh | sh >/dev/null 2>&1'
  ssh -t "$host" 'tailscale status >/dev/null 2>&1 || sudo tailscale up --hostname "$(hostname)"'
fi

for remote in "${admin_remotes[@]}"; do
  step "admin Incus remote $remote"
  url="$(incus remote list -f json | jq -r --arg r "$remote" '.[$r].Addrs[0] // empty')"
  [[ -n $url ]] || die "no Incus remote $remote on this computer"
  on '[ -f ~/.config/incus/client.crt ] || incus remote generate-certificate' # the machine's own client certificate
  cert="$(on 'cat ~/.config/incus/client.crt')"
  fingerprint="$(openssl x509 -noout -fingerprint -sha256 <<<"$cert" | cut -d= -f2 | tr -d : | tr A-F a-f)"
  if ! grep -q "^${fingerprint:0:12}" <<<"$(incus config trust list "$remote:" -f csv -c f)"; then
    certfile="$(mktemp --suffix .crt)"
    printf '%s\n' "$cert" > "$certfile"
    incus config trust add-certificate "$remote:" "$certfile" --name "workstation-$machine-$project"
    rm -f "$certfile"
  fi
  on "incus remote list -f csv | grep -c '^$remote,' >/dev/null || incus remote add '$remote' '$url' --accept-certificate --auth-type tls"
done

if ((!skip_login)); then
  step "sign-ins (each prints a link to approve in your browser)"
  for auth in "${sc_hosts[@]}"; do
    ssh -t "$host" "bash -lc 'sc login $auth --skip-setup'"
  done
  ((jot_token)) || ssh -t "$host" "bash -lc 'jot ls --mine --server $jot_server >/dev/null 2>&1 || jot login --server $jot_server --device'"
  ((gh_token)) || ssh -t "$host" "bash -lc 'gh auth status >/dev/null 2>&1 || gh auth login --git-protocol https --web'"
fi

if [[ -n $kitchen_workstation ]]; then
  step "Workstation of $kitchen_workstation"
  # The sign-up waits for the person to type its code at the Kitchen, so it gets a terminal.
  if on 'test -s ~/.config/sandcastle/workstation/key'; then
    echo "the machine is a Workstation already: $(on 'bash -lc "sc workstation status" | sed -n 1p')"
  else
    ssh -t "$host" "bash -lc $(printf '%q' "sc workstation sign-up --kitchen $(printf '%q' "$kitchen_workstation")")"
  fi
  on 'bash -ls' <<'EOF'
set -euo pipefail
[ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null)" = yes ] || sudo loginctl enable-linger "$USER"
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
for _ in $(seq 10); do [ -S "$XDG_RUNTIME_DIR/systemd/private" ] && break; sleep 1; done
sc workstation service install
EOF
fi

step "check"
on 'bash -ls' <<EOF
ok() { printf '  %-28s %s\n' "\$1" "\$2"; }
sc version >/dev/null 2>&1 && ok sc "\$(sc version)" || ok sc MISSING
grep -q '^remote_tenants:' ~/.config/sandcastle/config.yml 2>/dev/null || ok "sc remotes" "none: not signed in"
for r in \$(awk '/^remote_tenants:/{on=1;next} on&&/^[^ ]/{on=0} on{sub(":","",\$1);print \$1}' ~/.config/sandcastle/config.yml 2>/dev/null); do
  sc incus info "\$r:" >/dev/null 2>&1 && ok "sc remote \$r" reachable || ok "sc remote \$r" UNREACHABLE
done
for r in ${admin_remotes[*]}; do incus info "\$r:" >/dev/null 2>&1 && ok "admin remote \$r" reachable || ok "admin remote \$r" UNREACHABLE; done
jot ls --mine --server $jot_server >/dev/null 2>&1 && ok jot "signed in" || ok jot "not signed in"
gh auth status >/dev/null 2>&1 && ok gh "signed in" || ok gh "not signed in"
if [ -n "\${OP_SERVICE_ACCOUNT_TOKEN:-}" ]; then op vault list >/dev/null 2>&1 && ok 1password "\$(op vault list --format json | jq -r 'map(.name)|join(", ")')" || ok 1password "token REFUSED"; else ok 1password "no token"; fi
if [ -n "\${ANTHROPIC_BASE_URL:-}" ]; then ok "model proxy" "\$ANTHROPIC_BASE_URL \$(curl -s -o /dev/null -w %{http_code} -H "Authorization: Bearer \$PROXY_API_KEY" "\$ANTHROPIC_BASE_URL/v1/models")"; else ok "model proxy" none; fi
command -v t3 >/dev/null && ok t3 "\$(t3 --version 2>/dev/null | sed -n 1p), service \$(systemctl --user is-active workstation-t3 2>/dev/null || echo none)" || ok t3 "not installed"
systemctl --user -q is-active workstation-t3-auto-pair 2>/dev/null && ok "t3 auto-pair" active
command -v agy >/dev/null && ok agy "\$(agy --version 2>/dev/null | sed -n 1p)" || ok agy "not installed"
command -v claude >/dev/null && ok claude "\$(claude --version 2>/dev/null | sed -n 1p)" || ok claude MISSING
command -v codex >/dev/null && ok codex "\$(codex --version 2>/dev/null | sed -n 1p)" || ok codex MISSING
command -v herdr >/dev/null && ok herdr "\$(herdr --version 2>/dev/null | sed -n 1p)" || ok herdr MISSING
ok "git identity" "\$(git config --global user.email || echo none)"
for h in ${ssh_hosts[*]}; do env -u SSH_AUTH_SOCK ssh -o BatchMode=yes -o ConnectTimeout=8 "\$h" true 2>/dev/null </dev/null && ok "ssh \$h" "own key works" || ok "ssh \$h" FAILED; done
[ -d ~/home/.git ] && ok "home repo" "\$(git -C ~/home remote get-url origin)" || ok "home repo" none
ok "MCP servers" "\$(jq -r '.mcpServers // {} | keys | join(", ")' ~/.claude.json 2>/dev/null)"
[ -z "$gitea_token_file" ] || { tea whoami >/dev/null 2>&1 && ok "$gitea_url" "signed in" || ok "$gitea_url" "token REFUSED"; }
EOF
echo "Connect with: sc c $target   (or ssh -A $host for your local SSH agent)"
