package tenant

import (
	"strconv"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
)

// The forwarder (ADR-0037 decision 4, amended by the build brief's decision
// 3): a systemd unit of its own that runs the platform Caddy with its own
// config, independent of caddy-setup, the Machine's Caddy and the Caddy Owned
// Marker. Every file of it ships in the platform payload; forwarder-setup
// copies the config and unit into place.
const (
	SCPayloadForwarderSetupPath     = "sbin/forwarder-setup"
	SCPayloadForwarderCaddyfilePath = "etc/forwarder/Caddyfile"
	SCPayloadForwarderUnitPath      = "etc/forwarder/" + ForwarderUnitName
	SCPayloadSCPortPath             = "bin/sc-port"
	SCPayloadPublishPortSkillDir    = "share/skills/publish-port"
	SCPayloadPublishPortSkillPath   = SCPayloadPublishPortSkillDir + "/SKILL.md"

	ForwarderUnitName     = "sandcastle-forwarder.service"
	ForwarderSetupCommand = "/usr/local/sbin/sandcastle-forwarder-setup"
	ForwarderConfigDir    = "/etc/sandcastle/forwarder"
	// ForwarderMachineEnv holds SANDCASTLE_MACHINE, the name the forwarder
	// expects in HeaderMachine, and SANDCASTLE_SIDECAR, the tenant sidecar's
	// bridge IPv4, the only peer it answers.
	ForwarderMachineEnv = ForwarderConfigDir + "/machine.env"
	// DefaultPortPath is an optional Machine-local default port, read by
	// forwarder-setup when the instance key does not reach the Machine.
	DefaultPortPath = "/etc/sandcastle/default-port"
	// defaultPortInstanceKey is meta.KeyV2DefaultPort; tenant must not import
	// meta.
	defaultPortInstanceKey = "user.sandcastle.v2.default-port"
)

// SCForwarderSetupShim is baked at ForwarderSetupCommand, the cloud-init
// runcmd target.
var SCForwarderSetupShim = scBootShim(SCPayloadForwarderSetupPath)

// forwarderCaddyfile renders the forwarder's Caddyfile. The expected Machine
// name is the environment variable SANDCASTLE_MACHINE, substituted when
// Caddy loads the file. {system.hostname} would be wrong: cloud-init sets
// prefer_fqdn_over_hostname, so the hostname is the Machine's FQDN.
//
// It answers only SANDCASTLE_SIDECAR, the tenant sidecar's bridge address
// (ADR-0037 decision 6), and trusts X-Forwarded-* from it alone. NIC
// filtering (decision 7) keeps another Machine from sending from that
// address. An empty SANDCASTLE_SIDECAR fails the config, so a forwarder that
// does not know the sidecar serves nobody.
//
// A request goes to 127.0.0.1 first and, when that connection is refused, to
// [::1] from handle_errors, not to "localhost": that reaches a service bound
// only to ::1 or only to 127.0.0.1 whatever /etc/hosts says. Caddy's own load
// balancing cannot do this per request. round_robin shares its counter
// between requests, so under parallel requests a retry can land on the
// family that just refused. lb_policy first never moves on without passive
// health checks, and with fail_duration Caddy keys the failure count on the
// unreplaced upstream, so one dead port marks IPv4 down for every port
// (implementation-notes.md, 2026-12-11 and 2026-12-12). Only a refused
// connection falls back, so a request IPv4 received is never sent twice.
func forwarderCaddyfile(listen int, portsDir string) string {
	r := strings.NewReplacer(
		"{LISTEN}", strconv.Itoa(listen),
		"{PORTS_DIR}", portsDir,
		"{HEADER_PORT}", sidecarroute.HeaderPort,
		"{HEADER_MACHINE}", sidecarroute.HeaderMachine,
	)
	return r.Replace(`# Sandcastle forwarder (ADR-0037). Installed by forwarder-setup from the
# platform payload; local edits are replaced.
{
	admin off
	auto_https off
	persist_config off
	servers {
		trusted_proxies static {$SANDCASTLE_SIDECAR}
	}
}

:{LISTEN} {
	route {
		@not_sidecar not remote_ip {$SANDCASTLE_SIDECAR}
		respond @not_sidecar "Only the tenant sidecar may use this port." 403

		@other_machine not header {HEADER_MACHINE} {$SANDCASTLE_MACHINE}
		respond @other_machine "This request is for another Machine." 421

		@bad_port not header_regexp {HEADER_PORT} ^[0-9]{1,5}$
		respond @bad_port "{HEADER_PORT} must be a port number." 400

		@closed not file {
			root {PORTS_DIR}
			try_files /{http.request.header.{HEADER_PORT}}
		}
		header @closed X-Sandcastle port-closed
		respond @closed <<BODY
			Port {http.request.header.{HEADER_PORT}} is closed on this Machine.
			Open it on the Machine with: sc-port open {http.request.header.{HEADER_PORT}}

			BODY 404

		reverse_proxy 127.0.0.1:{http.request.header.{HEADER_PORT}} {
			header_up -{HEADER_PORT}
			header_up -{HEADER_MACHINE}
		}
	}

	handle_errors 502 {
		@refused expression {http.error.message}.contains("connection refused")
		reverse_proxy @refused [::1]:{http.request.header.{HEADER_PORT}} {
			header_up -{HEADER_PORT}
			header_up -{HEADER_MACHINE}
		}
	}
}
`)
}

var forwarderCaddyfileContent = forwarderCaddyfile(sidecarroute.ForwarderPort, sidecarroute.PortsDir)

// forwarderUnit runs the forwarder as the caddy user, which the Caddy
// package creates. Port 61080 needs no capability. Its own state directory
// keeps Caddy's storage apart from the Machine's Caddy. Restart=always with no
// start limit covers a /.sc/platform mount that comes up late. The sandbox
// leaves Caddy what it needs: /etc readable (its config and ports.d), the
// state directory writable, /.sc/platform executable.
const forwarderUnit = `[Unit]
Description=Sandcastle forwarder: the tenant sidecar's requests to this Machine's open ports (ADR-0037)
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
User=caddy
Group=caddy
StateDirectory=sandcastle-forwarder
Environment=XDG_DATA_HOME=/var/lib/sandcastle-forwarder XDG_CONFIG_HOME=/var/lib/sandcastle-forwarder
EnvironmentFile=` + ForwarderMachineEnv + `
ExecStart=/.sc/platform/sbin/caddy run --config ` + ForwarderConfigDir + `/Caddyfile --adapter caddyfile
Restart=always
RestartSec=5
NoNewPrivileges=yes
ProtectSystem=full
ProtectHome=read-only
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
`

// LoginOwnerShellFunc defines login_owner, which prints the uid:gid that owns
// ports.d: the owner of HOME from machine.env, or the UID-2000 user when that
// owner is root (a bare Machine's /srv). POSIX sh, shared by forwarder-setup
// and `sc port open`.
const LoginOwnerShellFunc = `login_owner() {
  home="$(sed -n 's/^HOME=//p' /etc/sandcastle/machine.env 2>/dev/null | tail -n 1)"
  if [ -n "$home" ] && [ -d "$home" ]; then
    owner="$(stat -c %u:%g "$home")"
    case "$owner" in 0:*) ;; *) printf '%s\n' "$owner"; return 0 ;; esac
  fi
  getent passwd 2000 | cut -d: -f3,4 || true
}
`

// forwarderSetupScript installs the forwarder from the platform payload and
// creates the open list. Idempotent: it rewrites only what differs, opens
// the default port only when it creates ports.d (so a port the user closed
// stays closed), enables the unit only when it installs it for the first
// time, and restarts a running forwarder only when its files changed. It
// never starts a forwarder an operator stopped. Without the caddy user it
// installs nothing and exits 0.
//
// The default port is the instance key user.sandcastle.v2.default-port read
// over the guest API (/dev/incus/sock), else DefaultPortPath, else
// sidecarroute.DefaultPort. The guest API serves every user.* key to the
// Machine at any time, so a Machine that gets the forwarder long after its
// first boot still finds the port it was created with.
//
// ports.d belongs to the login user (the owner of HOME in machine.env, else
// the UID-2000 user) so sc-port needs no sudo, and is 0755 so the forwarder
// can read it.
//
// The sidecar's address is the host of SIGNER in /etc/sandcastle/machine.env,
// http://<sidecar bridge IPv4>:<port>, which the tenant profile writes at
// first boot. Without an IPv4 there it installs nothing and exits 0, as
// without the caddy user. sc-port is linked into /usr/local/bin, so a non-login shell
// finds it; the link is made also without the caddy user.
//
// It runs at first boot through the ForwarderSetupCommand shim and from
// caddy-setup --refresh, which is how a Machine created before the forwarder
// gets it. POSIX sh: the shim sources it with dash.
var forwarderSetupScript = `#!/bin/sh
# Sandcastle forwarder-setup (ADR-0037): install the forwarder and the open list.
set -eu
PLATFORM=` + SCPlatformPath + `
PORTS=` + sidecarroute.PortsDir + `
CONF=` + ForwarderConfigDir + `
UNIT=/etc/systemd/system/` + ForwarderUnitName + `

valid_port() {
  case "$1" in ''|0*|*[!0-9]*|??????*) return 1 ;; esac
  [ "$1" -le 65535 ]
}

default_port() {
  for sock in /dev/incus/sock /dev/lxd/sock; do
    if [ -S "$sock" ]; then
      port="$(curl -fsS -m 5 --unix-socket "$sock" "http://guest/1.0/config/` + defaultPortInstanceKey + `" 2>/dev/null || true)"
      if valid_port "$port"; then printf '%s\n' "$port"; return 0; fi
    fi
  done
  port="$(tr -d ' \t\r\n' 2>/dev/null < ` + DefaultPortPath + ` || true)"
  if valid_port "$port"; then printf '%s\n' "$port"; return 0; fi
  printf '%s\n' ` + strconv.Itoa(sidecarroute.DefaultPort) + `
}

# sc-port on the PATH of non-login shells too: ssh <machine> sc-port ... does
# not read the payload's shell rc. It needs no Caddy, so it comes first.
mkdir -p /usr/local/bin
ln -sfn "$PLATFORM/` + SCPayloadSCPortPath + `" /usr/local/bin/sc-port

# The unit runs as the caddy user, which the Caddy package creates. Without it
# the forwarder cannot start: install nothing, so the next caddy-setup
# --refresh, after Caddy is installed, finishes the job.
if ! getent passwd caddy >/dev/null 2>&1; then
  echo "forwarder-setup: no caddy user, so the forwarder cannot run; install Caddy (sandcastle-caddy-setup) and run forwarder-setup again. The forwarder is not installed." >&2
  exit 0
fi

# The forwarder answers only the tenant sidecar (ADR-0037 decision 6). The
# profile's SIGNER, http://<sidecar bridge IPv4>:<port>, names its address.
SIDECAR="$(sed -n 's/^SIGNER=//p' /etc/sandcastle/machine.env 2>/dev/null | tail -n 1)"
SIDECAR="${SIDECAR#*://}"
SIDECAR="${SIDECAR%%/*}"
SIDECAR="${SIDECAR%:*}"
if ! printf '%s\n' "$SIDECAR" | grep -Eqx '([0-9]{1,3}[.]){3}[0-9]{1,3}'; then
  echo "forwarder-setup: SIGNER in /etc/sandcastle/machine.env names no tenant sidecar IPv4, so the forwarder would not know whom to answer. The forwarder is not installed." >&2
  exit 0
fi

` + LoginOwnerShellFunc + `

CHANGED=0
# put SRC DST: replace DST with SRC (stdin when SRC is -) unless equal. Never
# call it in a pipeline: CHANGED must survive.
put() {
  if [ "$1" = - ]; then cat > "$2.new"; else cp "$1" "$2.new"; fi
  if cmp -s "$2.new" "$2"; then
    rm -f "$2.new"
  else
    chmod 0644 "$2.new"
    mv -f "$2.new" "$2"
    CHANGED=1
  fi
}

OWNER="$(login_owner)"
if [ ! -d "$PORTS" ]; then
  rm -rf "$PORTS.new"
  mkdir -m 0755 "$PORTS.new"
  : > "$PORTS.new/$(default_port)"
  if [ -n "$OWNER" ]; then chown -R "$OWNER" "$PORTS.new"; fi
  mv "$PORTS.new" "$PORTS"
fi
chmod 0755 "$PORTS"
if [ -n "$OWNER" ]; then chown "$OWNER" "$PORTS"; fi

mkdir -p "$CONF"
put "$PLATFORM/` + SCPayloadForwarderCaddyfilePath + `" "$CONF/Caddyfile"
MACHINE="$(uname -n | cut -d. -f1)"
put - "$CONF/machine.env" <<EOF
SANDCASTLE_MACHINE=$MACHINE
SANDCASTLE_SIDECAR=$SIDECAR
EOF
FIRST=0
if [ ! -e "$UNIT" ]; then FIRST=1; fi
put "$PLATFORM/` + SCPayloadForwarderUnitPath + `" "$UNIT"

if [ "$CHANGED" = 1 ]; then systemctl daemon-reload; fi
if [ "$FIRST" = 1 ]; then
  systemctl enable --now ` + ForwarderUnitName + `
elif [ "$CHANGED" = 1 ]; then
  systemctl try-restart ` + ForwarderUnitName + `
fi
`

// scPortScript is sc-port, the in-Machine command for the open list
// (ADR-0037 decisions 5 and 10). It runs as the login user, who owns
// ports.d; opening is creating an empty file, so it is atomic. Run with sudo,
// it refuses a symbolic link at ports.d/<port> rather than truncate its
// target.
var scPortScript = `#!/bin/sh
# sc-port (ADR-0037): open, close and list this Machine's open ports, and print their URLs.
set -eu
PORTS=` + sidecarroute.PortsDir + `
DOMAIN_FILE=/etc/sandcastle/project-domain

usage() {
  cat >&2 <<'EOF'
usage: sc-port open <port>...    let requests through the tenant sidecar reach a loopback port
       sc-port close <port>...   stop them again
       sc-port list              the open ports, one per line
       sc-port url <port>        the HTTPS URL of a port, https://<port>-<machine>.<project domain>
EOF
  exit 2
}

valid_port() {
  case "$1" in ''|0*|*[!0-9]*|??????*) return 1 ;; esac
  [ "$1" -le 65535 ]
}

check_ports() {
  [ $# -gt 0 ] || usage
  for p in "$@"; do
    valid_port "$p" || { echo "sc-port: $p is not a port number from 1 to 65535" >&2; exit 2; }
  done
}

writable() {
  if [ ! -d "$PORTS" ]; then
    echo "sc-port: $PORTS is missing. Set up the forwarder with: sudo /.sc/platform/sbin/forwarder-setup" >&2
    exit 1
  fi
  if [ ! -w "$PORTS" ]; then
    echo "sc-port: $(id -un) cannot write $PORTS. Run it as the Machine's login user or with sudo" >&2
    exit 1
  fi
}

# names reads the Project Domain and the Machine name, once per call: open
# runs set_url for every port, and a Box opens about a thousand.
names() {
  DOMAIN="$(tr -d ' \t\r\n' 2>/dev/null < "$DOMAIN_FILE" || true)"
  DOMAIN="${DOMAIN%.}"
  MACHINE="$(uname -n)"
  MACHINE="${MACHINE%%.*}"
}

# set_url PORT sets URL to the port's URL, or to nothing and WHY to the
# reason. It starts no process.
set_url() {
  URL=""
  label="$1-$MACHINE"
  if [ -z "$DOMAIN" ]; then
    WHY="this Machine's Project has no domain, so port $1 has no URL ($DOMAIN_FILE is missing or empty)"
  elif [ "${#label}" -gt 63 ]; then
    WHY="$label is longer than 63 characters, so port $1 has no port name"
  else
    URL="https://$label.$DOMAIN"
  fi
}

cmd="${1:-}"
[ $# -gt 0 ] && shift
case "$cmd" in
  open)
    check_ports "$@"
    writable
    names
    for p in "$@"; do
      if [ -L "$PORTS/$p" ]; then
        echo "sc-port: $PORTS/$p is a symbolic link, not an open port; remove it and open the port again" >&2
        exit 1
      fi
      : > "$PORTS/$p"
      set_url "$p"
      if [ -n "$URL" ]; then echo "open $p  $URL"; else echo "open $p"; fi
    done
    ;;
  close)
    check_ports "$@"
    writable
    for p in "$@"; do
      rm -f "$PORTS/$p"
      echo "closed $p"
    done
    ;;
  list)
    [ $# -eq 0 ] || usage
    [ -d "$PORTS" ] || exit 0
    for f in "$PORTS"/*; do
      p="${f##*/}"
      if valid_port "$p"; then printf '%s\n' "$p"; fi
    done | sort -n
    ;;
  url)
    [ $# -eq 1 ] || usage
    check_ports "$1"
    names
    set_url "$1"
    if [ -z "$URL" ]; then echo "sc-port: $WHY" >&2; exit 1; fi
    printf '%s\n' "$URL"
    if [ ! -e "$PORTS/$1" ]; then
      echo "sc-port: port $1 is closed; open it with: sc-port open $1" >&2
    fi
    ;;
  *)
    usage
    ;;
esac
`

// publishPortSkill is the agent skill shipped at
// SCPayloadPublishPortSkillPath (ADR-0037 decision 10).
const publishPortSkill = `---
name: publish-port
description: Publish a dev server or other HTTP service running on this Sandcastle Machine at an HTTPS URL on the tenant tailnet. Use when the user wants to open, preview, share or test in a browser something listening on a local port, or asks for its URL.
---

# Publish a port on this Machine

The tenant sidecar ends HTTPS for this Machine and passes requests to a port on its loopback, but only to an open port. Every port is closed until it is opened.

1. Start the service on a fixed port. It may listen on 127.0.0.1, ::1 or every address.
2. Open the port: ` + "`sc-port open <port>`" + `. ` + "`sc-port list`" + ` shows the open ports and ` + "`sc-port close <port>`" + ` closes one.
3. Let the service answer to its public name. Get the name with ` + "`sc-port url <port>`" + `; it prints ` + "`https://<port>-<machine>.<project domain>`" + `. Dev servers refuse unknown hosts by default:
   - Vite: ` + "`server.allowedHosts`" + ` (and ` + "`preview.allowedHosts`" + `) gets the host name.
   - Rails: ` + "`config.hosts << \"<host>\"`" + ` in the development environment.
   - Django: the host goes in ` + "`ALLOWED_HOSTS`" + `, the URL in ` + "`CSRF_TRUSTED_ORIGINS`" + `.
   - Others: allow the host name, or every host while developing.
4. Trust ` + "`X-Forwarded-Proto`" + ` from the proxy, so the app builds ` + "`https://`" + ` links and secure cookies: Rails and Django behind a proxy, Express ` + "`app.set('trust proxy', true)`" + `.
5. Set cookies host-only: no ` + "`Domain`" + ` attribute. Every service under the project domain receives a ` + "`Domain=`" + ` cookie, including other people's.
6. Give the user the URL from ` + "`sc-port url <port>`" + `. Tell them it works only on the tenant's tailnet and has no login in front of it: anyone on that tailnet can reach the service.

A request to a closed port gets a 404 with the header ` + "`X-Sandcastle: port-closed`" + `. That is not the service's own 404: open the port.
`
