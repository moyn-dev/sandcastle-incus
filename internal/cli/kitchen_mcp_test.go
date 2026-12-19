package cli

import (
	"bytes"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

func mcpTestMachine(t *testing.T) (dialedV2Machine, string) {
	t.Helper()
	if _, err := os.Stat("/proc/self/mountinfo"); err != nil {
		t.Skip("requires a Linux machine")
	}
	if _, err := exec.LookPath("python3"); err != nil {
		t.Skip("requires Python 3")
	}
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("CODEX_HOME", filepath.Join(home, ".codex"))
	if err := os.Mkdir(os.Getenv("CODEX_HOME"), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", home+":"+os.Getenv("PATH"))
	// Run exactly the quoted line SSH would send, in a disposable home.
	scripts := map[string]string{
		"ssh": `[ "$1" = -T ] && [ "$2" = private ] || exit 1
case "$*" in *example-jot-token-never-print*) exit 2;; esac
exec sh -c "$3"`,
		"jot": `echo "$*" >> "$HOME/jot-calls"
if [ "$3" = create ]; then echo '{"id":"test-id","token":"example-jot-token-never-print"}'; fi`,
		"codex": `set -eu
case "$2" in
list) cat "$HOME/servers";;
add) [ "$3 $4 $5" = "kitchen -- python3" ]
 printf '[{"name":"kitchen","enabled":true,"transport":{"command":"python3","args":["%s"]}}]' "$6" > "$HOME/servers";;
remove) echo '[]' > "$HOME/servers";;
*) exit 1;;
esac`,
	}
	if binary := os.Getenv("SC_TEST_CODEX_BINARY"); binary != "" {
		scripts["codex"] = `exec "$SC_TEST_CODEX_BINARY" "$@"`
	}
	for name, script := range scripts {
		if err := os.WriteFile(filepath.Join(home, name), []byte("#!/bin/sh\n"+script), 0700); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(home, "servers"), []byte("[]"), 0600); err != nil {
		t.Fatal(err)
	}
	return dialedV2Machine{sshArgs: []string{"private"}, machine: "hub", project: "boxes"}, home
}

func TestKitchenMCPMachine(t *testing.T) {
	m, home := mcpTestMachine(t)
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/cli/me" && r.Header.Get("Authorization") == "Bearer cli-token" {
			fmt.Fprint(w, `{"login":"alice"}`)
			return
		}
		if r.Header.Get("Authorization") != "Bearer "+sampleJotToken || r.URL.Path != "/mcp" {
			t.Error("wrong MCP endpoint or authorization")
			w.WriteHeader(403)
			return
		}
		var rpc struct {
			Method string
			Params struct{ Name string }
		}
		if err := json.NewDecoder(r.Body).Decode(&rpc); err != nil {
			t.Error(err)
			return
		}
		if rpc.Method == "notifications/initialized" {
			w.WriteHeader(202)
			return
		}
		switch rpc.Params.Name {
		case "whoami":
			fmt.Fprint(w, `{"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"login":"alice"}}}`)
		case "list_boxes":
			fmt.Fprint(w, `{"jsonrpc":"2.0","id":2,"result":{"structuredContent":{"boxes":[]}}}`)
		default:
			t.Error("unexpected tool")
		}
	}))
	defer server.Close()
	original := http.DefaultTransport
	http.DefaultTransport = server.Client().Transport
	t.Cleanup(func() { http.DefaultTransport = original })
	cert := filepath.Join(home, "test.pem")
	if err := os.WriteFile(cert, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: server.Certificate().Raw}), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("SSL_CERT_FILE", cert)
	path := filepath.Join(home, "receipt.json")
	ctx := t.Context()
	var out bytes.Buffer
	cfg := commandConfig{stdout: &out, adminConfig: testAdminConfig(), authTenants: &fakeKitchenTenants{kitchen: &authapp.KitchenAddress{URL: server.URL}}}
	if err := writeKitchenToken(kitchenTokenPath(cfg), kitchenToken{Kitchen: server.URL, Token: "cli-token"}); err != nil {
		t.Fatal(err)
	}
	if err := manageKitchenMCP(ctx, cfg, m, path, "connect", "168h", false, &rootOptions{output: outputText}); err == nil || !strings.Contains(err.Error(), "--yes") {
		t.Fatalf("expected consent prompt, got %v", err)
	}
	if err := manageKitchenMCP(ctx, cfg, m, path, "connect", "168h", true, &rootOptions{output: outputJSON}); err != nil {
		t.Fatal(err)
	}
	if !json.Valid(out.Bytes()) || strings.Contains(out.String(), sampleJotToken) {
		t.Fatal("expected safe JSON")
	}
	for _, action := range []string{"status", "connect"} {
		if err := manageKitchenMCP(ctx, cfg, m, path, action, "168h", false, &rootOptions{output: outputText}); err != nil {
			t.Fatal(err)
		}
	}
	dir := filepath.Join(home, ".kitchen-setup", "kitchen-mcp")
	secret := filepath.Join(dir, "connection.json")
	if info, err := os.Stat(secret); err != nil || info.Mode().Perm() != 0600 {
		t.Fatal("expected a private credential file")
	}
	receipt, err := os.ReadFile(path)
	if err != nil || strings.Contains(string(receipt)+out.String(), sampleJotToken) {
		t.Fatal("token in local record or output", err)
	}
	bridge := exec.Command("python3", filepath.Join(dir, "bridge.py"))
	bridge.Stdin = strings.NewReader(`{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"whoami"}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_boxes"}}
`)
	result, err := bridge.CombinedOutput()
	if err != nil || bytes.Count(result, []byte("\n")) != 2 || !bytes.Contains(result, []byte("alice")) || !bytes.Contains(result, []byte("boxes")) {
		t.Fatalf("bridge: %s %v", result, err)
	}
	if err := manageKitchenMCP(ctx, cfg, m, path, "disconnect", "", false, &rootOptions{output: outputText}); err != nil {
		t.Fatal(err)
	}
	for _, file := range []string{secret, path, filepath.Join(dir, "bridge.py")} {
		if _, err := os.Stat(file); !os.IsNotExist(err) {
			t.Errorf("left %s", file)
		}
	}
	calls, err := os.ReadFile(filepath.Join(home, "jot-calls"))
	if err != nil || strings.Count(string(calls), "identity automation-token revoke test-id ") != 1 || bytes.Count(calls, []byte("\n")) != 3 || !bytes.Contains(calls, []byte("create --label kitchen-mcp-hub --expires-in 168h")) {
		t.Fatal("unexpected jot calls", string(calls), err)
	}
}

func TestKitchenMCPRejectsWrongAccountAndRedirect(t *testing.T) {
	m, home := mcpTestMachine(t)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/alice":
			fmt.Fprint(w, `{"result":{"structuredContent":{"login":"alice"}}}`)
		case "/redirect":
			http.Redirect(w, r, "/other", 307)
		default:
			t.Error("followed redirect")
		}
	}))
	defer server.Close()
	for _, endpoint := range []string{"/alice", "/redirect"} {
		err := installMCP(t.Context(), m, filepath.Join(home, "receipt"), mcpGrant{ID: "id", Login: "bob", URL: server.URL + endpoint}, sampleJotToken)
		if err == nil || !strings.Contains(err.Error(), "confirm your login") {
			t.Fatal(err)
		}
	}
	if _, err := os.Stat(filepath.Join(home, ".kitchen-setup")); !os.IsNotExist(err) {
		t.Error("credentials reached the machine")
	}
}

func TestKitchenMCPLeavesExistingServerAlone(t *testing.T) {
	m, home := mcpTestMachine(t)
	path := filepath.Join(home, "servers")
	config := `[{"name":"kitchen","transport":{"type":"streamable_http","url":"https://other.invalid/mcp"}}]`
	if os.Getenv("SC_TEST_CODEX_BINARY") != "" {
		if err := exec.Command("codex", "mcp", "add", "kitchen", "--url", "https://other.invalid/mcp").Run(); err != nil {
			t.Fatal(err)
		}
		path = filepath.Join(home, ".codex", "config.toml")
	} else if err := os.WriteFile(path, []byte(config), 0600); err != nil {
		t.Fatal(err)
	}
	before, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, action := range []string{"preflight", "disconnect"} {
		err := machineMCP(t.Context(), m, action, mcpGrant{}, "")
		if err == nil || !strings.Contains(err.Error(), "left it unchanged") {
			t.Fatalf("%s: %v", action, err)
		}
	}
	after, err := os.ReadFile(path)
	if err != nil || !bytes.Equal(before, after) {
		t.Error("modified existing Codex config")
	}
}

func TestKitchenMCPFailsBeforeSavingIfListBoxesFails(t *testing.T) {
	m, home := mcpTestMachine(t)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var rpc struct{ Params struct{ Name string } }
		if err := json.NewDecoder(r.Body).Decode(&rpc); err != nil {
			t.Error(err)
			return
		}
		if rpc.Params.Name == "whoami" {
			fmt.Fprint(w, `{"result":{"structuredContent":{"login":"alice"}}}`)
			return
		}
		fmt.Fprint(w, `{"result":{"isError":true}}`)
	}))
	defer server.Close()
	path := filepath.Join(home, "receipt")
	err := installMCP(t.Context(), m, path, mcpGrant{ID: "test", Login: "alice", URL: server.URL}, sampleJotToken)
	if err == nil || !strings.Contains(err.Error(), "machine could not verify") {
		t.Fatal(err)
	}
	for _, p := range []string{path, filepath.Join(home, ".kitchen-setup", "kitchen-mcp", "connection.json")} {
		if _, err := os.Stat(p); !os.IsNotExist(err) {
			t.Errorf("left %s", p)
		}
	}
}
