package e2e

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// TestKitchenHostnamesScriptServesStep27gOnLoopback runs
// scripts/e2e-kitchen-hostnames.sh against stubbed sc, dig, openssl and curl.
// Step 27g starts a test server on the Box; the forwarder proxies to loopback
// (ADR-0037), so the server must bind 127.0.0.1, not every address.
func TestKitchenHostnamesScriptServesStep27gOnLoopback(t *testing.T) {
	for _, tool := range []string{"bash", "jq"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("%s is not on PATH", tool)
		}
	}
	dir := t.TempDir()
	connects := filepath.Join(dir, "connects")
	stubs := map[string]string{
		"sc": `case "$1" in
  remote) echo "*  $SANDCASTLE_REMOTE  boxes  auth.e2e.example" ;;
  ls) echo '{"machines":[{"name":"box1","privateIP":"10.0.0.5","publicHostnames":["box1.boxes.example.test"]}]}' ;;
  project) echo '{"routing":"sidecar"}' ;;
  connect) printf '%s\n' "${@: -1}" >> "` + connects + `" ;;
esac`,
		"dig": `echo 203.0.113.9`,
		// The pause makes a reader that stops at the issuer line close the pipe before the SAN line is
		// written, so a check that loses that line under pipefail fails every time (#373).
		"openssl": `if [ "$1" = x509 ]; then echo "issuer=(STAGING) Fake"; sleep 0.2; echo "DNS:*.boxes.example.test"; else cat >/dev/null; fi`,
		"curl":    `case "$*" in *9766-*) echo 404 ;; *) echo 200 ;; esac`,
	}
	for name, body := range stubs {
		if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/usr/bin/env bash\n"+body+"\n"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	command := exec.Command("bash", filepath.Join("..", "..", "scripts", "e2e-kitchen-hostnames.sh"))
	command.Env = append(os.Environ(),
		"PATH="+dir+string(os.PathListSeparator)+os.Getenv("PATH"),
		"SANDCASTLE_E2E=1",
		"SANDCASTLE_E2E_REMOTE=kitchen-e2e",
		"SANDCASTLE_E2E_CLOUDFLARE_TOKEN=token",
		"SANDCASTLE_E2E_PUBLIC_DNS_ZONE=example.test",
		"SANDCASTLE_E2E_SANDCASTLE_BIN="+filepath.Join(dir, "sc"),
		"KITCHEN_E2E_LAUNCH_DOMAIN=boxes.example.test",
		"KITCHEN_E2E_BOX=box1",
		"KITCHEN_E2E_T3=1",
	)
	out, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("script failed: %v\n%s", err, out)
	}
	recorded, err := os.ReadFile(connects)
	if err != nil {
		t.Fatalf("step 27g ran nothing on the Box: %v\n%s", err, out)
	}
	var server string
	for _, line := range strings.Split(string(recorded), "\n") {
		if strings.Contains(line, "http.server 8766") && !strings.Contains(line, "pkill") {
			server = line
		}
	}
	if !strings.Contains(server, "--bind 127.0.0.1") {
		t.Fatalf("the test server must bind loopback, which the forwarder proxies to: %q", server)
	}
}
