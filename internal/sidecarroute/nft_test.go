package sidecarroute

import (
	"os"
	"os/exec"
	"path/filepath"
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
ExecStartPre=-/usr/sbin/nft -f /etc/sandcastle-route.nft
ExecStart=/usr/local/bin/sandcastle-admin sidecar route --listen 10.124.0.3:443 --http-listen 10.124.0.3:80
Restart=always
RestartSec=2
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
`
	if got := ServiceUnit("10.124.0.3"); got != want {
		t.Fatalf("unit:\n%s\nwant:\n%s", got, want)
	}
}
