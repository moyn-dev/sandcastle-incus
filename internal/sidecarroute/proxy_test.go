package sidecarroute

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"
)

// seen is what the stand-in forwarder received.
type seen struct {
	Host    string
	Path    string
	Headers http.Header
}

type proxyFixture struct {
	t        *testing.T
	dir      string
	proxy    *Proxy
	client   *http.Client
	release  chan struct{}
	logMu    sync.Mutex
	logLines []string
}

func (f *proxyFixture) tablePath() string   { return filepath.Join(f.dir, "table.json") }
func (f *proxyFixture) certDir() string     { return filepath.Join(f.dir, "certs") }
func (f *proxyFixture) versionPath() string { return filepath.Join(f.dir, "served-version") }

func (f *proxyFixture) logf(format string, args ...any) {
	f.logMu.Lock()
	defer f.logMu.Unlock()
	f.logLines = append(f.logLines, fmt.Sprintf(format, args...))
}

func (f *proxyFixture) logged(substr string) bool {
	f.logMu.Lock()
	defer f.logMu.Unlock()
	for _, line := range f.logLines {
		if strings.Contains(line, substr) {
			return true
		}
	}
	return false
}

// startProxy runs the proxy on loopback in front of a stand-in forwarder,
// with a wildcard certificate for *.d.example and the given routes.
func startProxy(t *testing.T, routes ...Route) *proxyFixture {
	t.Helper()
	f := &proxyFixture{t: t, dir: t.TempDir(), release: make(chan struct{})}

	forwarder := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.Header.Get("Upgrade") != "":
			conn, rw, err := w.(http.Hijacker).Hijack()
			if err != nil {
				t.Errorf("hijack: %v", err)
				return
			}
			defer conn.Close()
			fmt.Fprintf(rw, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nX-Seen-Port: %s\r\n\r\n", r.Header.Get(HeaderPort))
			rw.Flush()
			for {
				line, err := rw.ReadString('\n')
				if err != nil {
					return
				}
				rw.WriteString("echo " + line)
				rw.Flush()
			}
		case r.URL.Path == "/stream":
			// A known length keeps the proxy from flushing on its own.
			w.Header().Set("Content-Length", "13")
			fmt.Fprintln(w, "first")
			w.(http.Flusher).Flush()
			<-f.release
			fmt.Fprintln(w, "second")
		default:
			json.NewEncoder(w).Encode(seen{Host: r.Host, Path: r.URL.RequestURI(), Headers: r.Header})
		}
	}))
	t.Cleanup(forwarder.Close)
	_, forwarderPort, _ := net.SplitHostPort(forwarder.Listener.Addr().String())
	port, _ := strconv.Atoi(forwarderPort)

	writeCert(t, f.certDir(), "d.example", "*.d.example")
	if len(routes) > 0 {
		f.writeTable(routes...)
	}
	proxy, err := Listen(ProxyConfig{
		Listen:            "127.0.0.1:0",
		HTTPListen:        "127.0.0.1:0",
		TablePath:         f.tablePath(),
		CertDir:           f.certDir(),
		ServedVersionPath: f.versionPath(),
		ForwarderPort:     port,
		PollInterval:      10 * time.Millisecond,
		Logf:              f.logf,
	})
	if err != nil {
		t.Fatal(err)
	}
	f.proxy = proxy
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- proxy.Serve(ctx) }()
	t.Cleanup(func() {
		cancel()
		if err := <-done; err != nil {
			t.Errorf("Serve: %v", err)
		}
	})

	f.client = &http.Client{
		Transport: &http.Transport{
			DialContext: func(ctx context.Context, network, _ string) (net.Conn, error) {
				return (&net.Dialer{}).DialContext(ctx, network, proxy.Addr().String())
			},
			TLSClientConfig:   &tls.Config{InsecureSkipVerify: true},
			DisableKeepAlives: true,
		},
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
	t.Cleanup(f.client.CloseIdleConnections)
	return f
}

// writeTable replaces the Route Table the way the Auth App does, and returns
// its Version.
func (f *proxyFixture) writeTable(routes ...Route) string {
	f.t.Helper()
	table := Table{Routes: routes}
	data, err := table.Marshal()
	if err != nil {
		f.t.Fatal(err)
	}
	f.replaceTable(data)
	return table.Version
}

func (f *proxyFixture) replaceTable(data []byte) {
	f.t.Helper()
	tmp := f.tablePath() + ".tmp"
	if err := os.WriteFile(tmp, data, 0o644); err != nil {
		f.t.Fatal(err)
	}
	if err := os.Rename(tmp, f.tablePath()); err != nil {
		f.t.Fatal(err)
	}
}

func (f *proxyFixture) servedVersion() string {
	data, _ := os.ReadFile(f.versionPath())
	return strings.TrimSpace(string(data))
}

func (f *proxyFixture) get(url string, header http.Header) (*http.Response, string) {
	f.t.Helper()
	req, err := http.NewRequest(http.MethodGet, url, nil)
	if err != nil {
		f.t.Fatal(err)
	}
	for k, v := range header {
		req.Header[k] = v
	}
	resp, err := f.client.Do(req)
	if err != nil {
		f.t.Fatal(err)
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(resp.Body)
	if err != nil {
		f.t.Fatal(err)
	}
	return resp, string(body)
}

// forwarded requests url and returns what the stand-in forwarder received.
func (f *proxyFixture) forwarded(url string, header http.Header) seen {
	f.t.Helper()
	resp, body := f.get(url, header)
	if resp.StatusCode != http.StatusOK {
		f.t.Fatalf("GET %s: status %d, body %q", url, resp.StatusCode, body)
	}
	var s seen
	if err := json.Unmarshal([]byte(body), &s); err != nil {
		f.t.Fatalf("GET %s: body %q: %v", url, body, err)
	}
	return s
}

// handshake returns the names of the certificate served for a server name.
func (f *proxyFixture) handshake(serverName string) ([]string, error) {
	conn, err := tls.Dial("tcp", f.proxy.Addr().String(), &tls.Config{ServerName: serverName, InsecureSkipVerify: true})
	if err != nil {
		return nil, err
	}
	defer conn.Close()
	return conn.ConnectionState().PeerCertificates[0].DNSNames, nil
}

func eventually(t *testing.T, what string, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for !cond() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func writeCert(t *testing.T, certDir, name string, sans ...string) {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	serial, _ := rand.Int(rand.Reader, big.NewInt(1<<62))
	template := &x509.Certificate{
		SerialNumber: serial,
		Subject:      pkix.Name{CommonName: sans[0]},
		DNSNames:     sans,
		NotBefore:    time.Now().Add(-time.Hour),
		NotAfter:     time.Now().Add(time.Hour),
		KeyUsage:     x509.KeyUsageDigitalSignature,
		ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	keyDER, err := x509.MarshalECPrivateKey(key)
	if err != nil {
		t.Fatal(err)
	}
	dir := filepath.Join(certDir, name)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	for file, block := range map[string]*pem.Block{
		"cert.pem": {Type: "CERTIFICATE", Bytes: der},
		"key.pem":  {Type: "EC PRIVATE KEY", Bytes: keyDER},
	} {
		tmp := filepath.Join(dir, file+".tmp")
		if err := os.WriteFile(tmp, pem.EncodeToMemory(block), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := os.Rename(tmp, filepath.Join(dir, file)); err != nil {
			t.Fatal(err)
		}
	}
}

var (
	webRoute   = Route{Name: "web.d.example", Machine: "web", Address: "127.0.0.1", Port: 3000, Derived: true}
	aliasRoute = Route{Name: "admin-web.d.example", Machine: "web", Address: "127.0.0.1", Port: 9000}
)

func TestProxyOverwritesWhatTheClientClaims(t *testing.T) {
	f := startProxy(t, webRoute, aliasRoute)
	spoof := http.Header{
		"X-Sandcastle-Port":    {"22"},
		"X-Sandcastle-Machine": {"other"},
		"X-Forwarded-For":      {"203.0.113.9"},
		"X-Forwarded-Proto":    {"http"},
		"X-Forwarded-Host":     {"evil.example"},
		"X-App":                {"kept"},
	}
	got := f.forwarded("https://admin-web.d.example/path?q=1", spoof)

	for header, want := range map[string]string{
		HeaderPort:          "9000",
		HeaderMachine:       "web",
		"X-Forwarded-For":   "127.0.0.1",
		"X-Forwarded-Proto": "https",
		"X-Forwarded-Host":  "admin-web.d.example",
		"X-App":             "kept",
	} {
		if values := got.Headers.Values(header); len(values) != 1 || values[0] != want {
			t.Errorf("%s = %q, want exactly %q", header, values, want)
		}
	}
	if got.Host != "admin-web.d.example" {
		t.Errorf("Host = %q, want it kept as the client sent it", got.Host)
	}
	if got.Path != "/path?q=1" {
		t.Errorf("request URI = %q", got.Path)
	}
}

func TestProxyRoutesNamesAndPorts(t *testing.T) {
	f := startProxy(t, webRoute, aliasRoute)
	for _, tc := range []struct {
		url      string
		port     string
		wantHost string
	}{
		{url: "https://web.d.example/", port: "3000", wantHost: "web.d.example"},
		{url: "https://8123-web.d.example/", port: "8123", wantHost: "8123-web.d.example"},
		{url: "https://web.d.example:8123/", port: "8123", wantHost: "web.d.example:8123"},
		{url: "https://WEB.d.example/", port: "3000", wantHost: "WEB.d.example"},
	} {
		got := f.forwarded(tc.url, nil)
		if got.Headers.Get(HeaderPort) != tc.port || got.Headers.Get(HeaderMachine) != "web" {
			t.Errorf("%s: port %q machine %q, want port %s machine web", tc.url, got.Headers.Get(HeaderPort), got.Headers.Get(HeaderMachine), tc.port)
		}
		if !strings.EqualFold(got.Host, tc.wantHost) || got.Headers.Get("X-Forwarded-Host") != got.Host {
			t.Errorf("%s: Host %q, X-Forwarded-Host %q, want %q", tc.url, got.Host, got.Headers.Get("X-Forwarded-Host"), tc.wantHost)
		}
	}
	for _, url := range []string{
		"https://ghost.d.example/",
		"https://8123-admin-web.d.example/",
		"https://8123-web.d.example:9000/",
		"https://web.d.example:9443/",
		"https://web.d.example:40000/",
	} {
		resp, body := f.get(url, nil)
		if resp.StatusCode != http.StatusNotFound || !strings.HasPrefix(body, "sandcastle: ") || len(body) > 120 {
			t.Errorf("%s: status %d body %q, want a short 404 from the proxy", url, resp.StatusCode, body)
		}
	}
}

func TestProxyAnswers502WhenTheMachineDoesNotAnswer(t *testing.T) {
	// Nothing listens on this loopback address.
	down := Route{Name: "down.d.example", Machine: "down", Address: "127.0.0.2", Port: 3000, Derived: true}
	f := startProxy(t, down)

	resp, body := f.get("https://down.d.example/", nil)
	if resp.StatusCode != http.StatusBadGateway {
		t.Fatalf("status %d body %q, want 502", resp.StatusCode, body)
	}
}

func TestProxyStreamsWithoutBuffering(t *testing.T) {
	f := startProxy(t, webRoute)
	defer close(f.release)
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, "https://web.d.example/stream", nil)
	if err != nil {
		t.Fatal(err)
	}
	resp, err := f.client.Do(req)
	if err != nil {
		t.Fatalf("the response did not start while the service was still writing it: %v", err)
	}
	defer resp.Body.Close()
	line, err := bufio.NewReader(resp.Body).ReadString('\n')
	if err != nil || line != "first\n" {
		t.Fatalf("first line %q, err %v, want it before the service finishes", line, err)
	}
}

func TestProxyPicksTheCertificatePerServerName(t *testing.T) {
	f := startProxy(t, webRoute)
	names, err := f.handshake("web.d.example")
	if err != nil || len(names) != 1 || names[0] != "*.d.example" {
		t.Fatalf("web.d.example: certificate %v, err %v", names, err)
	}
	for _, name := range []string{"box.other.example", "a.b.d.example", "d.example", ""} {
		if names, err := f.handshake(name); err == nil {
			t.Errorf("server name %q: handshake succeeded with %v, want it refused", name, names)
		}
	}

	writeCert(t, f.certDir(), "other", "box.other.example", "*.box.other.example")
	eventually(t, "the added certificate", func() bool {
		names, err := f.handshake("app.box.other.example")
		return err == nil && names[0] == "box.other.example"
	})
	if names, err := f.handshake("BOX.other.example"); err != nil || names[0] != "box.other.example" {
		t.Errorf("exact name: certificate %v, err %v", names, err)
	}
	if names, err := f.handshake("web.d.example"); err != nil || names[0] != "*.d.example" {
		t.Errorf("the first certificate is gone after the second arrived: %v, %v", names, err)
	}

	// A renewal replaces the files in place.
	writeCert(t, f.certDir(), "other", "box.other.example", "*.box.other.example", "renewed.other.example")
	eventually(t, "the renewed certificate", func() bool {
		names, err := f.handshake("box.other.example")
		return err == nil && len(names) == 3
	})

	// A broken renewal keeps the certificate that works.
	if err := os.WriteFile(filepath.Join(f.certDir(), "d.example", "cert.pem"), []byte("not a certificate"), 0o600); err != nil {
		t.Fatal(err)
	}
	eventually(t, "the refused certificate to be logged", func() bool { return f.logged("certificates: d.example:") })
	if names, err := f.handshake("web.d.example"); err != nil || names[0] != "*.d.example" {
		t.Errorf("after a broken renewal: certificate %v, err %v", names, err)
	}

	if err := os.RemoveAll(filepath.Join(f.certDir(), "other")); err != nil {
		t.Fatal(err)
	}
	eventually(t, "the removed certificate to stop being served", func() bool {
		_, err := f.handshake("box.other.example")
		return err != nil
	})
}

func TestProxyReloadsTheRouteTable(t *testing.T) {
	f := startProxy(t)
	if resp, _ := f.get("https://web.d.example/", nil); resp.StatusCode != http.StatusNotFound {
		t.Fatalf("without a Route Table: status %d, want 404", resp.StatusCode)
	}
	if v := f.servedVersion(); v != "" {
		t.Fatalf("served version %q before any Route Table", v)
	}

	first := f.writeTable(webRoute)
	eventually(t, "the first table", func() bool { return f.servedVersion() == first })
	if got := f.forwarded("https://web.d.example/", nil); got.Headers.Get(HeaderPort) != "3000" {
		t.Fatalf("port %q, want 3000", got.Headers.Get(HeaderPort))
	}

	moved := webRoute
	moved.Port = 4000
	second := f.writeTable(moved, aliasRoute)
	if second == first {
		t.Fatal("the changed table has the same version")
	}
	eventually(t, "the second table", func() bool { return f.servedVersion() == second })
	if got := f.forwarded("https://web.d.example/", nil); got.Headers.Get(HeaderPort) != "4000" {
		t.Errorf("port %q after the reload, want 4000", got.Headers.Get(HeaderPort))
	}
	if got := f.forwarded("https://admin-web.d.example/", nil); got.Headers.Get(HeaderPort) != "9000" {
		t.Errorf("the added alias: port %q, want 9000", got.Headers.Get(HeaderPort))
	}

	for _, broken := range []string{`{"routes": [`, `{"version":"x","routes":[{"name":"Web.d.example","machine":"web","address":"127.0.0.1","port":1}]}`} {
		f.logMu.Lock()
		f.logLines = nil
		f.logMu.Unlock()
		f.replaceTable([]byte(broken))
		eventually(t, "the refused table to be logged", func() bool { return f.logged("still serving version") })
		if got := f.forwarded("https://web.d.example/", nil); got.Headers.Get(HeaderPort) != "4000" {
			t.Errorf("after a table that does not parse: port %q, want the previous table's 4000", got.Headers.Get(HeaderPort))
		}
		if v := f.servedVersion(); v != second {
			t.Errorf("served version %q after a table that does not parse, want %q", v, second)
		}
	}

	third := f.writeTable(aliasRoute)
	eventually(t, "the third table", func() bool { return f.servedVersion() == third })
	if resp, _ := f.get("https://web.d.example/", nil); resp.StatusCode != http.StatusNotFound {
		t.Errorf("a removed route still answers %d", resp.StatusCode)
	}
}

func TestProxyKeepsAWebsocketOpenAcrossAReload(t *testing.T) {
	f := startProxy(t, webRoute)
	conn, err := tls.Dial("tcp", f.proxy.Addr().String(), &tls.Config{ServerName: "8123-web.d.example", InsecureSkipVerify: true})
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	conn.SetDeadline(time.Now().Add(10 * time.Second))
	fmt.Fprint(conn, "GET /ws HTTP/1.1\r\nHost: 8123-web.d.example\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nX-Sandcastle-Port: 22\r\n\r\n")
	reader := bufio.NewReader(conn)
	resp, err := http.ReadResponse(reader, nil)
	if err != nil {
		t.Fatal(err)
	}
	if resp.StatusCode != http.StatusSwitchingProtocols || resp.Header.Get("X-Seen-Port") != "8123" {
		t.Fatalf("upgrade: status %d, forwarder saw port %q, want 101 and 8123", resp.StatusCode, resp.Header.Get("X-Seen-Port"))
	}
	say := func(line string) {
		t.Helper()
		fmt.Fprintln(conn, line)
		got, err := reader.ReadString('\n')
		if err != nil || got != "echo "+line+"\n" {
			t.Fatalf("sent %q, got %q, err %v", line, got, err)
		}
	}
	say("before the reload")

	next := f.writeTable(aliasRoute)
	eventually(t, "the table without the websocket's route", func() bool { return f.servedVersion() == next })
	if resp, _ := f.get("https://8123-web.d.example/", nil); resp.StatusCode != http.StatusNotFound {
		t.Fatalf("the route is still served: %d", resp.StatusCode)
	}
	writeCert(t, f.certDir(), "other", "box.other.example")
	eventually(t, "a certificate reload", func() bool {
		_, err := f.handshake("box.other.example")
		return err == nil
	})
	say("after the reload")
}

func TestPlainHTTPRedirectsToHTTPS(t *testing.T) {
	f := startProxy(t, webRoute)
	for host, want := range map[string]string{
		"web.d.example":    "https://web.d.example/path?q=1",
		"Web.D.example:80": "https://web.d.example/path?q=1",
		"ghost.d.example.": "https://ghost.d.example/path?q=1",
		"[fd00::3]:80":     "https://[fd00::3]/path?q=1",
	} {
		req, err := http.NewRequest(http.MethodPost, "http://"+f.proxy.HTTPAddr().String()+"/path?q=1", strings.NewReader("body"))
		if err != nil {
			t.Fatal(err)
		}
		req.Host = host
		resp, err := (&http.Client{CheckRedirect: f.client.CheckRedirect}).Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		if resp.StatusCode != http.StatusPermanentRedirect || resp.Header.Get("Location") != want {
			t.Errorf("Host %q: status %d, Location %q, want 308 to %q", host, resp.StatusCode, resp.Header.Get("Location"), want)
		}
	}
}

// A proxy that cannot bind leaves no served version behind, so a unit that
// restarts into the same failure is never read as serving.
func TestProxyThatCannotBindLeavesNoServedVersion(t *testing.T) {
	for _, listener := range []string{"tls", "http"} {
		t.Run(listener, func(t *testing.T) {
			dir := t.TempDir()
			f := &proxyFixture{t: t, dir: dir}
			writeCert(t, f.certDir(), "d.example", "*.d.example")
			version := f.writeTable(webRoute)
			if err := os.WriteFile(f.versionPath(), []byte(version+"\n"), 0o644); err != nil {
				t.Fatal(err)
			}
			taken, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			defer taken.Close()
			cfg := ProxyConfig{
				Listen:            "127.0.0.1:0",
				HTTPListen:        "127.0.0.1:0",
				TablePath:         f.tablePath(),
				CertDir:           f.certDir(),
				ServedVersionPath: f.versionPath(),
			}
			if listener == "tls" {
				cfg.Listen = taken.Addr().String()
			} else {
				cfg.HTTPListen = taken.Addr().String()
			}
			if proxy, err := Listen(cfg); err == nil {
				proxy.tlsListener.Close()
				t.Fatal("Listen bound an address in use")
			}
			if v := f.servedVersion(); v != "" {
				t.Fatalf("served version %q after a failed bind", v)
			}
		})
	}
}

// The served version stands only while every certificate directory present
// has loaded.
func TestProxyWithdrawsTheServedVersionWhileACertificateFails(t *testing.T) {
	f := startProxy(t, webRoute)
	version := f.writeTable(webRoute)
	eventually(t, "the table", func() bool { return f.servedVersion() == version })

	broken := filepath.Join(f.certDir(), "other.example")
	if err := os.MkdirAll(broken, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"cert.pem", "key.pem"} {
		if err := os.WriteFile(filepath.Join(broken, name), []byte("not a certificate\n"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	eventually(t, "the served version to be withdrawn", func() bool { return f.servedVersion() == "" })
	if got := f.forwarded("https://web.d.example/", nil); got.Headers.Get(HeaderMachine) != "web" {
		t.Fatalf("the loaded certificate stopped serving: %+v", got)
	}

	writeCert(t, f.certDir(), "other.example", "*.other.example")
	eventually(t, "the served version to return", func() bool { return f.servedVersion() == version })

	// A renewal that does not load keeps the previous certificate serving
	// and withdraws the served version.
	if err := os.WriteFile(filepath.Join(broken, "key.pem"), []byte("not a key\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	eventually(t, "the served version to be withdrawn again", func() bool { return f.servedVersion() == "" })
	if _, err := f.handshake("box.other.example"); err != nil {
		t.Fatalf("the previous certificate stopped serving: %v", err)
	}
}

// The push removes the served version to learn what the proxy serves now.
func TestProxyWritesTheServedVersionAgainAfterItWasRemoved(t *testing.T) {
	f := startProxy(t, webRoute)
	version := f.writeTable(webRoute)
	eventually(t, "the table", func() bool { return f.servedVersion() == version })
	if err := os.Remove(f.versionPath()); err != nil {
		t.Fatal(err)
	}
	eventually(t, "the served version to be written again", func() bool { return f.servedVersion() == version })
}

func TestProxyRemovesTheServedVersionWhenItStops(t *testing.T) {
	dir := t.TempDir()
	f := &proxyFixture{t: t, dir: dir}
	writeCert(t, f.certDir(), "d.example", "*.d.example")
	version := f.writeTable(webRoute)
	proxy, err := Listen(ProxyConfig{
		Listen:            "127.0.0.1:0",
		TablePath:         f.tablePath(),
		CertDir:           f.certDir(),
		ServedVersionPath: f.versionPath(),
		PollInterval:      10 * time.Millisecond,
	})
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- proxy.Serve(ctx) }()
	eventually(t, "the table", func() bool { return f.servedVersion() == version })
	cancel()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if v := f.servedVersion(); v != "" {
		t.Fatalf("served version %q after the proxy stopped", v)
	}
}
