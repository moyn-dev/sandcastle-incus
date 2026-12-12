package sidecarroute

import (
	"fmt"
	"strconv"
	"strings"
)

const (
	// NftRulesetPath is where the URL port redirect is installed on the sidecar.
	NftRulesetPath = "/etc/sandcastle-route.nft"
	// NftTable is the nftables table the URL port redirect lives in.
	NftTable = "sandcastle-route"
	// ServiceName is the proxy's systemd unit on the sidecar.
	ServiceName = "sandcastle-route.service"
	// ServiceDropInPath is the proxy unit's drop-in on the sidecar
	// (ServiceDropIn). systemd applies the drop-ins of a unit in the order of
	// their file names, whichever directory holds them, so this name must
	// sort after the LXC generator's zzz-lxc-service.conf.
	ServiceDropInPath = "/etc/systemd/system/" + ServiceName + ".d/zzzz-sandcastle-route.conf"
	// ProxyBinaryPath is the Sandcastle binary on the sidecar.
	ProxyBinaryPath = "/usr/local/bin/sandcastle-admin"
)

// NftRuleset renders the URL port redirect: TCP to the sidecar's bridge
// address on a URL port goes to the proxy on 443, so https://<name>:<port>
// reaches it. It uses dnat to the bridge address, not redirect: redirect
// rewrites to the first address of the incoming interface, which for tailnet
// clients is the sidecar's 100.x address on tailscale0, where the proxy does
// not listen. The declare/delete/declare idiom makes `nft -f` an atomic,
// idempotent replace of this table only.
func NftRuleset(sidecarIP string) string {
	own := make([]string, len(SidecarOwnPorts))
	for i, port := range SidecarOwnPorts {
		own[i] = strconv.Itoa(port)
	}
	return fmt.Sprintf(`table ip %[1]s
delete table ip %[1]s
table ip %[1]s {
	chain prerouting {
		type nat hook prerouting priority dstnat; policy accept;
		ip daddr %[2]s tcp dport %[3]d-%[4]d tcp dport != { %[5]s } dnat to %[2]s:443
	}
}
`, NftTable, sidecarIP, URLPortMin, URLPortMax, strings.Join(own, ", "))
}

// ServiceUnit renders sandcastle-route.service for a sidecar with the given
// bridge address. The proxy listens only on that address.
//
// The proxy runs as root with one capability, the one that binds 443 and
// 80. It reads its keys as their owner, and writes only under Dir, where it
// records the served version. The two nft lines carry "+", which runs them
// outside the sandbox: nft needs CAP_NET_ADMIN and a netlink socket. The URL
// port redirect is removed when the proxy stops, so a stopped proxy does not
// leave ports pointing at a closed 443.
func ServiceUnit(sidecarIP string) string {
	return fmt.Sprintf(`[Unit]
Description=Sandcastle tenant HTTPS proxy
Wants=sandcastle-sidecar-network.service
After=sandcastle-sidecar-network.service
StartLimitIntervalSec=0

[Service]
ExecStartPre=-+/usr/sbin/nft -f %[1]s
ExecStart=%[2]s sidecar route --listen %[3]s:443 --http-listen %[3]s:80
ExecStopPost=-+/usr/sbin/nft delete table ip %[4]s
Restart=always
RestartSec=2
LimitNOFILE=65536
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=%[5]s
PrivateTmp=yes
ProtectHome=yes
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX

[Install]
WantedBy=multi-user.target
`, NftRulesetPath, ProxyBinaryPath, sidecarIP, NftTable, Dir)
}

// ServiceDropIn renders the proxy unit's drop-in. In an LXC container the
// image's generator writes /run/systemd/system/service.d/zzz-lxc-service.conf,
// which sets NoNewPrivileges=no for every service, after the unit's own
// setting. This drop-in is read after that one and sets it again.
//
// It does not set ProtectProc, ProtectControlGroups or ProtectKernelTunables,
// which the generator resets too: they need mounts that an unprivileged
// container may not make, and the unit never set them.
func ServiceDropIn() string {
	return "# Read after the LXC generator's service.d/zzz-lxc-service.conf, which sets NoNewPrivileges=no.\n[Service]\nNoNewPrivileges=yes\n"
}
