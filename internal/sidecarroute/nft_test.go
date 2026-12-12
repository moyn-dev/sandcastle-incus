package sidecarroute

import (
	"encoding/json"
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
		ip daddr 10.124.0.3 tcp dport 1024-32767 tcp dport != { 9443 } dnat to 10.124.0.3:443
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

// In an LXC container the image's generator writes a drop-in for every
// service that sets NoNewPrivileges=no, after the unit's own setting. The
// proxy's drop-in sorts after it, so systemd's answer for the unit is yes;
// without the drop-in it is no.
func TestServiceDropInKeepsNoNewPrivilegesUnderTheLXCGenerator(t *testing.T) {
	if _, err := exec.LookPath("systemd-analyze"); err != nil {
		t.Skip("systemd-analyze is not installed")
	}
	noNewPrivileges := func(dropIn bool) bool {
		t.Helper()
		root := t.TempDir()
		files := map[string]string{
			"/etc/systemd/system/" + ServiceName:                 ServiceUnit("10.124.0.3"),
			"/run/systemd/system/service.d/zzz-lxc-service.conf": "[Service]\nProtectProc=default\nProtectControlGroups=no\nProtectKernelTunables=no\nNoNewPrivileges=no\n",
		}
		if dropIn {
			files[ServiceDropInPath] = ServiceDropIn()
		}
		for path, content := range files {
			if err := os.MkdirAll(filepath.Dir(root+path), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(root+path, []byte(content), 0o644); err != nil {
				t.Fatal(err)
			}
		}
		out, err := exec.Command("systemd-analyze", "security", "--offline=yes", "--root="+root, "--json=short", ServiceName).Output()
		if err != nil {
			t.Skipf("systemd-analyze cannot judge a unit offline here: %v", err)
		}
		var settings []struct {
			Set   bool   `json:"set"`
			Field string `json:"json_field"`
		}
		if err := json.Unmarshal(out, &settings); err != nil {
			t.Skipf("systemd-analyze security has no JSON output here: %v", err)
		}
		for _, setting := range settings {
			if setting.Field == "NoNewPrivileges" {
				return setting.Set
			}
		}
		t.Skip("systemd-analyze security does not report NoNewPrivileges here")
		return false
	}
	if noNewPrivileges(false) {
		t.Fatal("the generator's drop-in did not reset NoNewPrivileges: this test proves nothing")
	}
	if !noNewPrivileges(true) {
		t.Fatalf("NoNewPrivileges is off with %s in place", ServiceDropInPath)
	}
}
