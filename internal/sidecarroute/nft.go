package sidecarroute

import (
	"fmt"
	"strconv"
	"strings"
)

const (
	// NftRulesetPath is where the URL port redirect is installed on the sidecar.
	NftRulesetPath = "/etc/sandcastle-route.nft"
	// ServiceName is the proxy's systemd unit on the sidecar.
	ServiceName = "sandcastle-route.service"
	// ProxyBinaryPath is the Sandcastle binary on the sidecar.
	ProxyBinaryPath = "/usr/local/bin/sandcastle-admin"
)

// NftRuleset renders the URL port redirect: TCP to the sidecar's bridge
// address on a URL port goes to the proxy on 443, so https://<name>:<port>
// reaches it. The declare/delete/declare idiom makes `nft -f` an atomic,
// idempotent replace of this table only.
func NftRuleset(sidecarIP string) string {
	own := make([]string, len(SidecarOwnPorts))
	for i, port := range SidecarOwnPorts {
		own[i] = strconv.Itoa(port)
	}
	return fmt.Sprintf(`table ip sandcastle-route
delete table ip sandcastle-route
table ip sandcastle-route {
	chain prerouting {
		type nat hook prerouting priority dstnat; policy accept;
		ip daddr %s tcp dport %d-%d tcp dport != { %s } redirect to :443
	}
}
`, sidecarIP, URLPortMin, URLPortMax, strings.Join(own, ", "))
}

// ServiceUnit renders sandcastle-route.service for a sidecar with the given
// bridge address. The proxy listens only on that address.
func ServiceUnit(sidecarIP string) string {
	return fmt.Sprintf(`[Unit]
Description=Sandcastle tenant HTTPS proxy
After=sandcastle-sidecar-network.service

[Service]
ExecStart=%s sidecar route --listen %s:443 --http-listen %s:80
Restart=always
RestartSec=2
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
`, ProxyBinaryPath, sidecarIP, sidecarIP)
}
