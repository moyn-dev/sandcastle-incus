package sidecarroute

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestNftRuleset(t *testing.T) {
	want := `table ip sandcastle-route
delete table ip sandcastle-route
table ip sandcastle-route {
	chain prerouting {
		type nat hook prerouting priority dstnat; policy accept;
		ip daddr 10.124.0.3 tcp dport 1024-32767 tcp dport != { 53, 9443 } dnat to 10.124.0.3:443
	}
}
`
	if got := NftRuleset("10.124.0.3"); got != want {
		t.Fatalf("ruleset:\n%s\nwant:\n%s", got, want)
	}
}

// nft parses the ruleset and loads it twice in a private network namespace,
// so a rule nft refuses, or a second load that fails, is caught here.
func TestNftRulesetLoads(t *testing.T) {
	for _, tool := range []string{"nft", "unshare"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("%s is not installed", tool)
		}
	}
	if err := exec.Command("unshare", "-rn", "nft", "list", "ruleset").Run(); err != nil {
		t.Skipf("cannot run nft in a private network namespace: %v", err)
	}
	path := filepath.Join(t.TempDir(), "route.nft")
	if err := os.WriteFile(path, []byte(NftRuleset("10.124.0.3")), 0o644); err != nil {
		t.Fatal(err)
	}
	script := `nft -c -f "$1" && nft -f "$1" && nft -f "$1" && nft list table ip sandcastle-route`
	out, err := exec.Command("unshare", "-rn", "sh", "-c", script, "sh", path).CombinedOutput()
	if err != nil {
		t.Fatalf("nft refused the ruleset: %v\n%s", err, out)
	}
}

func TestServiceUnit(t *testing.T) {
	want := `[Unit]
Description=Sandcastle tenant HTTPS proxy
Wants=sandcastle-sidecar-network.service
After=sandcastle-sidecar-network.service
StartLimitIntervalSec=0

[Service]
ExecStartPre=-+/usr/sbin/nft -f /etc/sandcastle-route.nft
ExecStart=/usr/local/bin/sandcastle-admin sidecar route --listen 10.124.0.3:443 --http-listen 10.124.0.3:80
ExecStopPost=-+/usr/sbin/nft delete table ip sandcastle-route
Restart=always
RestartSec=2
LimitNOFILE=65536
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=/etc/sandcastle/route
PrivateTmp=yes
ProtectHome=yes
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX

[Install]
WantedBy=multi-user.target
`
	if got := ServiceUnit("10.124.0.3"); got != want {
		t.Fatalf("unit:\n%s\nwant:\n%s", got, want)
	}
}

// systemd parses the unit, so a directive it does not know, or a value it
// refuses, is caught here.
func TestServiceUnitVerifies(t *testing.T) {
	if _, err := exec.LookPath("systemd-analyze"); err != nil {
		t.Skip("systemd-analyze is not installed")
	}
	// The paths of the sidecar do not exist here; true stands in for both
	// executables so that only the unit's own content is judged.
	stand, err := exec.LookPath("true")
	if err != nil {
		t.Skip("true is not installed")
	}
	unit := ServiceUnit("10.124.0.3")
	for _, path := range []string{"/usr/sbin/nft", ProxyBinaryPath} {
		unit = strings.ReplaceAll(unit, path+" ", stand+" ")
	}
	unit = strings.ReplaceAll(unit, "ReadWritePaths="+Dir, "ReadWritePaths="+t.TempDir())
	path := filepath.Join(t.TempDir(), ServiceName)
	if err := os.WriteFile(path, []byte(unit), 0o644); err != nil {
		t.Fatal(err)
	}
	out, err := exec.Command("systemd-analyze", "verify", "--recursive-errors=no", path).CombinedOutput()
	if strings.Contains(string(out), ServiceName) {
		t.Fatalf("systemd-analyze verify: %v\n%s", err, out)
	}
	if err != nil {
		t.Skipf("systemd-analyze cannot verify a unit here: %v\n%s", err, out)
	}
}
