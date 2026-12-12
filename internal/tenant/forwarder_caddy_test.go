package tenant

import (
	"bufio"
	"context"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
)

// testCaddy finds a working caddy: $SANDCASTLE_TEST_CADDY, else caddy on
// PATH. A mise shim without a selected version is on PATH but fails, so the
// binary must answer `caddy version`.
func testCaddy(t *testing.T) string {
	t.Helper()
	bin := os.Getenv("SANDCASTLE_TEST_CADDY")
	if bin == "" {
		var err error
		if bin, err = exec.LookPath("caddy"); err != nil {
			t.Skip("caddy not on PATH (set SANDCASTLE_TEST_CADDY)")
		}
	}
	if err := exec.Command(bin, "version").Run(); err != nil {
		t.Skipf("%s does not run: %v (set SANDCASTLE_TEST_CADDY)", bin, err)
	}
	return bin
}

func freePort(t *testing.T) int {
	t.Helper()
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer l.Close()
	return l.Addr().(*net.TCPAddr).Port
}

// loopbackService is a dev server bound to one loopback family only. It
// reports what it received, upgrades /ws to a raw echo, and streams /stream in
// two events with a pause between them that the test controls.
type loopbackService struct {
	port     int
	family   string
	release  chan struct{}
	received chan *http.Request
}

func startLoopbackService(t *testing.T, network, addr, family string) *loopbackService {
	t.Helper()
	l, err := net.Listen(network, addr)
	if err != nil {
		t.Skipf("cannot listen on %s: %v", addr, err)
	}
	s := &loopbackService{port: l.Addr().(*net.TCPAddr).Port, family: family, release: make(chan struct{}), received: make(chan *http.Request, 16)}
	mux := http.NewServeMux()
	mux.HandleFunc("/ws", func(w http.ResponseWriter, r *http.Request) {
		conn, rw, err := w.(http.Hijacker).Hijack()
		if err != nil {
			return
		}
		defer conn.Close()
		rw.WriteString("HTTP/1.1 101 Switching Protocols\r\nUpgrade: echo\r\nConnection: Upgrade\r\n\r\n")
		rw.Flush()
		io.Copy(conn, rw)
	})
	mux.HandleFunc("/stream", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", r.URL.Query().Get("type"))
		fmt.Fprint(w, "data: one\n\n")
		w.(http.Flusher).Flush()
		<-s.release
		fmt.Fprint(w, "data: two\n\n")
	})
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		n, _ := io.Copy(io.Discard, r.Body)
		r.Header.Set("X-Test-Body-Length", strconv.FormatInt(n, 10))
		r.Header.Set("X-Test-Host", r.Host)
		s.received <- r
		fmt.Fprintf(w, "%s %d", family, s.port)
	})
	srv := &http.Server{Handler: mux}
	go srv.Serve(l)
	t.Cleanup(func() { close(s.release); srv.Close() })
	return s
}

// startForwarder runs the forwarder's Caddyfile in a real Caddy against
// portsDir, with SANDCASTLE_MACHINE=machine and SANDCASTLE_SIDECAR=sidecar,
// and returns its port and log.
func startForwarder(t *testing.T, portsDir, machine, sidecar string) (int, *strings.Builder) {
	t.Helper()
	caddy := testCaddy(t)
	dir := t.TempDir()
	listen := freePort(t)
	config := filepath.Join(dir, "Caddyfile")
	if err := os.WriteFile(config, []byte(forwarderCaddyfile(listen, portsDir)), 0o644); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(caddy, "run", "--config", config, "--adapter", "caddyfile")
	cmd.Env = append(os.Environ(), "XDG_DATA_HOME="+dir, "XDG_CONFIG_HOME="+dir, "SANDCASTLE_MACHINE="+machine, "SANDCASTLE_SIDECAR="+sidecar)
	logs := &strings.Builder{}
	cmd.Stdout, cmd.Stderr = logs, logs
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { cmd.Process.Kill(); cmd.Wait() })
	deadline := time.Now().Add(10 * time.Second)
	for {
		if c, err := net.Dial("tcp", "127.0.0.1:"+strconv.Itoa(listen)); err == nil {
			c.Close()
			return listen, logs
		}
		if time.Now().After(deadline) {
			t.Fatalf("caddy did not listen:\n%s", logs)
		}
		time.Sleep(50 * time.Millisecond)
	}
}

func openPortsDir(t *testing.T) string {
	t.Helper()
	portsDir := filepath.Join(t.TempDir(), "ports.d")
	if err := os.Mkdir(portsDir, 0o755); err != nil {
		t.Fatal(err)
	}
	return portsDir
}

// ADR-0037 decision 6: the forwarder answers the tenant sidecar only. A
// request from any other address, here 127.0.0.1 while the sidecar is
// 10.131.0.3, gets 403 before its headers are looked at, even for an open
// port and the right Machine.
func TestForwarderRefusesAnyPeerButTheSidecar(t *testing.T) {
	const machine = "testbox"
	portsDir := openPortsDir(t)
	v4 := startLoopbackService(t, "tcp4", "127.0.0.1:0", "v4")
	if err := os.WriteFile(filepath.Join(portsDir, strconv.Itoa(v4.port)), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	listen, logs := startForwarder(t, portsDir, machine, "10.131.0.3")
	req, err := http.NewRequest("GET", "http://127.0.0.1:"+strconv.Itoa(listen)+"/", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(sidecarroute.HeaderMachine, machine)
	req.Header.Set(sidecarroute.HeaderPort, strconv.Itoa(v4.port))
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("a request from 127.0.0.1 got %d, want 403\n%s", resp.StatusCode, logs)
	}
	select {
	case <-v4.received:
		t.Fatal("a request from a peer that is not the sidecar reached the service")
	default:
	}
}

// The forwarder's Caddyfile, run by a real Caddy against a temporary open
// list. This is the ADR-0037 prototype: it shows the per-request ports.d
// check needs no reload, and that loopback services bound to either family
// are reached. The test client plays the sidecar, so SANDCASTLE_SIDECAR is
// 127.0.0.1.
func TestForwarderCaddyfileServesOpenPortsOnly(t *testing.T) {
	const machine = "testbox"
	portsDir := openPortsDir(t)
	listen, logs := startForwarder(t, portsDir, machine, "127.0.0.1")
	base := "http://127.0.0.1:" + strconv.Itoa(listen)

	v4 := startLoopbackService(t, "tcp4", "127.0.0.1:0", "v4")
	v6 := startLoopbackService(t, "tcp6", "[::1]:0", "v6")

	send := func(method, path, machineHeader, port string, body io.Reader, extra map[string]string) *http.Response {
		t.Helper()
		req, err := http.NewRequest(method, base+path, body)
		if err != nil {
			t.Fatal(err)
		}
		req.Host = "testbox.example.test"
		if machineHeader != "" {
			req.Header.Set(sidecarroute.HeaderMachine, machineHeader)
		}
		if port != "" {
			req.Header.Set(sidecarroute.HeaderPort, port)
		}
		for k, v := range extra {
			req.Header.Set(k, v)
		}
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		return resp
	}
	status := func(machineHeader, port string) (int, string, string) {
		t.Helper()
		resp := send("GET", "/", machineHeader, port, nil, nil)
		defer resp.Body.Close()
		b, _ := io.ReadAll(resp.Body)
		return resp.StatusCode, resp.Header.Get("X-Sandcastle"), string(b)
	}
	open := func(port int) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(portsDir, strconv.Itoa(port)), nil, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	p4, p6 := strconv.Itoa(v4.port), strconv.Itoa(v6.port)

	// A stale Route Table entry must never reach the wrong Machine.
	for _, m := range []string{"", "otherbox", "testbox2"} {
		if code, _, _ := status(m, p4); code != http.StatusMisdirectedRequest {
			t.Errorf("machine %q: status %d, want 421", m, code)
		}
	}
	// A port header that is not a number must not become a path or an upstream.
	for _, p := range []string{"", "12a", "123456", "../x", "-1"} {
		if code, _, _ := status(machine, p); code != http.StatusBadRequest {
			t.Errorf("port %q: status %d, want 400", p, code)
		}
	}
	// Closed until opened: a 404 that names the command and is marked as ours.
	code, mark, body := status(machine, p4)
	if code != http.StatusNotFound || mark != "port-closed" || !strings.Contains(body, "sc-port open "+p4) {
		t.Fatalf("closed port: %d %q %q", code, mark, body)
	}

	// Opening a port after Caddy started takes effect on the next request.
	open(v4.port)
	open(v6.port)
	for _, s := range []*loopbackService{v4, v6, v4, v6} {
		code, mark, body := status(machine, strconv.Itoa(s.port))
		if code != http.StatusOK || mark != "" || body != fmt.Sprintf("%s %d", s.family, s.port) {
			t.Fatalf("open %s port: %d %q %q\n%s", s.family, code, mark, body, logs)
		}
		got := <-s.received
		if got.Header.Get(sidecarroute.HeaderPort) != "" || got.Header.Get(sidecarroute.HeaderMachine) != "" {
			t.Fatalf("routing headers reached the service: %v", got.Header)
		}
		if got.Header.Get("X-Test-Host") != "testbox.example.test" {
			t.Fatalf("Host not kept: %q", got.Header.Get("X-Test-Host"))
		}
	}
	// Closing is as immediate.
	if err := os.Remove(filepath.Join(portsDir, p4)); err != nil {
		t.Fatal(err)
	}
	if code, mark, _ := status(machine, p4); code != http.StatusNotFound || mark != "port-closed" {
		t.Fatalf("closed again: %d %q", code, mark)
	}
	open(v4.port)

	// The sidecar is a trusted proxy: its X-Forwarded-* reach the service.
	resp := send("GET", "/", machine, p6, nil, map[string]string{"X-Forwarded-For": "100.64.1.2", "X-Forwarded-Proto": "https", "X-Forwarded-Host": "testbox.example.test"})
	resp.Body.Close()
	got := <-v6.received
	if xff := got.Header.Get("X-Forwarded-For"); !strings.HasPrefix(xff, "100.64.1.2") {
		t.Errorf("X-Forwarded-For = %q, want the tailnet client first", xff)
	}
	if got.Header.Get("X-Forwarded-Proto") != "https" || got.Header.Get("X-Forwarded-Host") != "testbox.example.test" {
		t.Errorf("X-Forwarded-Proto/Host = %q/%q", got.Header.Get("X-Forwarded-Proto"), got.Header.Get("X-Forwarded-Host"))
	}

	// An open port with nothing on either family is a 502, not a loop.
	dead := freePort(t)
	open(dead)
	if code, _, _ := status(machine, strconv.Itoa(dead)); code != http.StatusBadGateway {
		t.Fatalf("open port with no service: %d, want 502", code)
	}

	// A large body survives the second try, from IPv4 to IPv6.
	const size = 8 << 20
	for i := 0; i < 2; i++ {
		resp := send("POST", "/", machine, p6, strings.NewReader(strings.Repeat("x", size)), nil)
		resp.Body.Close()
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("POST %d: status %d\n%s", i, resp.StatusCode, logs)
		}
		if got := (<-v6.received).Header.Get("X-Test-Body-Length"); got != strconv.Itoa(size) {
			t.Fatalf("POST %d: service got %s bytes, want %d", i, got, size)
		}
	}

	// Streamed responses, server-sent events or not, arrive as they are
	// written, not when the response ends.
	for _, contentType := range []string{"text/event-stream", "text/plain"} {
		resp := send("GET", "/stream?type="+contentType, machine, p4, nil, nil)
		reader := bufio.NewReader(resp.Body)
		first := make(chan string, 1)
		go func() { line, _ := reader.ReadString('\n'); first <- line }()
		select {
		case line := <-first:
			if line != "data: one\n" {
				t.Fatalf("%s: first event %q", contentType, line)
			}
		case <-time.After(3 * time.Second):
			t.Fatalf("%s: first event was buffered", contentType)
		}
		resp.Body.Close()
	}

	// A websocket-style upgrade is passed through both ways.
	for _, s := range []*loopbackService{v4, v6} {
		conn, err := net.Dial("tcp", "127.0.0.1:"+strconv.Itoa(listen))
		if err != nil {
			t.Fatal(err)
		}
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		deadline, _ := ctx.Deadline()
		conn.SetDeadline(deadline)
		fmt.Fprintf(conn, "GET /ws HTTP/1.1\r\nHost: testbox.example.test\r\nUpgrade: echo\r\nConnection: Upgrade\r\n%s: %s\r\n%s: %d\r\n\r\n", sidecarroute.HeaderMachine, machine, sidecarroute.HeaderPort, s.port)
		br := bufio.NewReader(conn)
		statusLine, _ := br.ReadString('\n')
		if !strings.Contains(statusLine, "101") {
			t.Fatalf("%s upgrade: %q", s.family, statusLine)
		}
		for line, _ := br.ReadString('\n'); line != "\r\n" && line != ""; line, _ = br.ReadString('\n') {
		}
		fmt.Fprint(conn, "ping\n")
		echo, _ := br.ReadString('\n')
		if echo != "ping\n" {
			t.Fatalf("%s upgrade echo %q", s.family, echo)
		}
		conn.Close()
		cancel()
	}
}

// A service bound to one loopback family is reached on every request, also
// when requests run in parallel. Round robin shares its counter between
// requests, so a request's retry could land on the family it just failed.
func TestForwarderReachesEitherFamilyUnderParallelRequests(t *testing.T) {
	const machine = "testbox"
	portsDir := openPortsDir(t)
	listen, logs := startForwarder(t, portsDir, machine, "127.0.0.1")
	v4 := startLoopbackService(t, "tcp4", "127.0.0.1:0", "v4")
	v6 := startLoopbackService(t, "tcp6", "[::1]:0", "v6")
	for _, s := range []*loopbackService{v4, v6} {
		if err := os.WriteFile(filepath.Join(portsDir, strconv.Itoa(s.port)), nil, 0o644); err != nil {
			t.Fatal(err)
		}
		go func(s *loopbackService) {
			for range s.received {
			}
		}(s)
	}
	const perService = 20
	type result struct {
		family string
		code   int
		body   string
		err    error
	}
	results := make(chan result, 2*perService)
	start := make(chan struct{})
	for i := 0; i < perService; i++ {
		for _, s := range []*loopbackService{v4, v6} {
			go func(s *loopbackService) {
				<-start
				req, _ := http.NewRequest("GET", "http://127.0.0.1:"+strconv.Itoa(listen)+"/", nil)
				req.Header.Set(sidecarroute.HeaderMachine, machine)
				req.Header.Set(sidecarroute.HeaderPort, strconv.Itoa(s.port))
				resp, err := http.DefaultClient.Do(req)
				if err != nil {
					results <- result{family: s.family, err: err}
					return
				}
				b, _ := io.ReadAll(resp.Body)
				resp.Body.Close()
				results <- result{family: s.family, code: resp.StatusCode, body: string(b)}
			}(s)
		}
	}
	close(start)
	failed := 0
	for i := 0; i < 2*perService; i++ {
		r := <-results
		if r.err != nil || r.code != http.StatusOK || !strings.HasPrefix(r.body, r.family+" ") {
			failed++
			t.Errorf("%s: %v %d %q", r.family, r.err, r.code, r.body)
		}
	}
	if failed > 0 {
		t.Logf("%d of %d parallel requests failed\n%s", failed, 2*perService, logs)
	}
}
