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
	SCPayloadPublishPortSkillPath   = "share/skills/publish-port/SKILL.md"

	ForwarderUnitName     = "sandcastle-forwarder.service"
	ForwarderCaddyfileDir = "/etc/sandcastle/forwarder"
	ForwarderCaddyfile    = ForwarderCaddyfileDir + "/Caddyfile"
	// DefaultPortPath is an optional Machine-local override of the default
	// port, read by forwarder-setup when the instance key does not reach the
	// Machine.
	DefaultPortPath = "/etc/sandcastle/default-port"
	// defaultPortInstanceKey is meta.KeyV2DefaultPort; tenant must not import
	// meta.
	defaultPortInstanceKey = "user.sandcastle.v2.default-port"
)

// forwarderCaddyfile renders the forwarder's Caddyfile. machine is matched
// against HeaderMachine: production passes "{system.hostname}", which Caddy
// resolves per request, so a renamed Machine needs no re-render.
//
// Upstreams are two literal loopback addresses with round_robin and one
// retry, not "localhost": that keeps a service bound only to ::1 or only to
// 127.0.0.1 reachable whatever /etc/hosts says. lb_policy first with
// fail_duration is wrong here: Caddy keys the failure count on the
// unreplaced upstream ("127.0.0.1:{...}"), so one dead port marks IPv4 down
// for every port (measured, implementation-notes.md 2026-12-11).
func forwarderCaddyfile(listen int, portsDir, machine string) string {
	r := strings.NewReplacer(
		"{LISTEN}", strconv.Itoa(listen),
		"{PORTS_DIR}", portsDir,
		"{MACHINE}", machine,
		"{HEADER_PORT}", sidecarroute.HeaderPort,
		"{HEADER_MACHINE}", sidecarroute.HeaderMachine,
	)
	return r.Replace(`# Sandcastle forwarder (ADR-0037). Written by forwarder-setup from the
# platform payload; local edits are replaced.
{
	admin off
	auto_https off
	persist_config off
	servers {
		trusted_proxies static private_ranges
	}
}

:{LISTEN} {
	route {
		@other_machine not header {HEADER_MACHINE} {MACHINE}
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

		reverse_proxy {
			to 127.0.0.1:{http.request.header.{HEADER_PORT}} [::1]:{http.request.header.{HEADER_PORT}}
			lb_policy round_robin
			lb_retries 1
			header_up -{HEADER_PORT}
			header_up -{HEADER_MACHINE}
		}
	}
}
`)
}

var forwarderCaddyfileContent = forwarderCaddyfile(sidecarroute.ForwarderPort, sidecarroute.PortsDir, "{system.hostname}")
