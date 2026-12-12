package sidecarroute

import (
	"bytes"
	"context"
	"crypto/tls"
	"net"
	"net/http"
	"net/http/httputil"
	"os"
	"path/filepath"
	"strconv"
	"sync/atomic"
	"time"
)

// ProxyConfig configures the tenant sidecar's HTTPS proxy (ADR-0037).
type ProxyConfig struct {
	// Listen is the TLS listen address, the sidecar's bridge address on 443.
	Listen string
	// HTTPListen is the plain-HTTP listen address that redirects to HTTPS.
	// Empty means no plain-HTTP listener.
	HTTPListen string

	TablePath         string
	CertDir           string
	ServedVersionPath string

	// ForwarderPort is the forwarder's port on every Machine.
	ForwarderPort int
	// PollInterval is how often the Route Table and the certificates are
	// checked for changes. Zero means two seconds.
	PollInterval time.Duration
	// Logf receives one line per event. Nil discards them.
	Logf func(format string, args ...any)
}

// Proxy ends TLS on the tenant sidecar and sends each request to the
// forwarder of the Machine its name routes to.
type Proxy struct {
	cfg   ProxyConfig
	certs *certStore

	routes atomic.Pointer[Routes]
	// tableBytes is the last content read from TablePath, served or refused,
	// so an unchanged file is neither parsed nor logged again.
	tableBytes []byte

	tlsListener  net.Listener
	httpListener net.Listener
	forward      *httputil.ReverseProxy
}

type decisionKey struct{}

// Listen binds the listeners and loads the Route Table and the certificates.
// The served version a previous run left is removed first, so the file never
// speaks for a proxy that failed to bind.
func Listen(cfg ProxyConfig) (*Proxy, error) {
	if cfg.PollInterval <= 0 {
		cfg.PollInterval = 2 * time.Second
	}
	if cfg.ForwarderPort == 0 {
		cfg.ForwarderPort = ForwarderPort
	}
	if cfg.Logf == nil {
		cfg.Logf = func(string, ...any) {}
	}
	p := &Proxy{cfg: cfg, certs: newCertStore(cfg.CertDir, cfg.Logf)}
	p.routes.Store(&Routes{})
	p.forward = &httputil.ReverseProxy{
		Rewrite:       p.rewrite,
		FlushInterval: -1,
		Transport: &http.Transport{
			DialContext:         (&net.Dialer{Timeout: 5 * time.Second, KeepAlive: 30 * time.Second}).DialContext,
			MaxIdleConnsPerHost: 32,
			IdleConnTimeout:     90 * time.Second,
			// The service's response reaches the client as the service sent it.
			DisableCompression: true,
		},
		ErrorHandler: func(w http.ResponseWriter, r *http.Request, err error) {
			cfg.Logf("%s: %v", r.Host, err)
			http.Error(w, "sandcastle: the Machine did not answer", http.StatusBadGateway)
		},
	}
	p.removeServedVersion()
	p.reload()

	ln, err := net.Listen("tcp", cfg.Listen)
	if err != nil {
		return nil, err
	}
	p.tlsListener = ln
	if cfg.HTTPListen != "" {
		p.httpListener, err = net.Listen("tcp", cfg.HTTPListen)
		if err != nil {
			ln.Close()
			return nil, err
		}
	}
	p.reportServedVersion()
	return p, nil
}

// Addr is the TLS listener's address.
func (p *Proxy) Addr() net.Addr { return p.tlsListener.Addr() }

// HTTPAddr is the plain-HTTP listener's address, or nil without one.
func (p *Proxy) HTTPAddr() net.Addr {
	if p.httpListener == nil {
		return nil
	}
	return p.httpListener.Addr()
}

// Serve runs the proxy until ctx is done or a listener fails.
func (p *Proxy) Serve(ctx context.Context) error {
	// No read or write timeout: websockets and event streams stay open for
	// as long as both ends want.
	servers := []*http.Server{{
		Handler: http.HandlerFunc(p.serveHTTPS),
		TLSConfig: &tls.Config{
			MinVersion:     tls.VersionTLS12,
			GetCertificate: p.certs.getCertificate,
		},
		ReadHeaderTimeout: 10 * time.Second,
		IdleTimeout:       2 * time.Minute,
	}}
	listeners := []net.Listener{p.tlsListener}
	if p.httpListener != nil {
		servers = append(servers, &http.Server{
			Handler:           http.HandlerFunc(redirectToHTTPS),
			ReadHeaderTimeout: 10 * time.Second,
			ReadTimeout:       30 * time.Second,
			WriteTimeout:      30 * time.Second,
		})
		listeners = append(listeners, p.httpListener)
	}
	failed := make(chan error, len(servers))
	for i, srv := range servers {
		go func() {
			if srv.TLSConfig != nil {
				failed <- srv.ServeTLS(listeners[i], "", "")
				return
			}
			failed <- srv.Serve(listeners[i])
		}()
	}
	defer func() {
		for _, srv := range servers {
			srv.Close()
		}
		p.removeServedVersion()
	}()
	tick := time.NewTicker(p.cfg.PollInterval)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			return nil
		case err := <-failed:
			return err
		case <-tick.C:
			p.reload()
			p.reportServedVersion()
		}
	}
}

func (p *Proxy) reload() {
	p.certs.reload()
	p.reloadTable()
}

// reloadTable swaps in the Route Table when the file changed. Requests in
// flight keep the Decision they already have.
func (p *Proxy) reloadTable() {
	data, err := os.ReadFile(p.cfg.TablePath)
	if err != nil {
		if !os.IsNotExist(err) {
			p.cfg.Logf("route table: %v", err)
		}
		return
	}
	if bytes.Equal(data, p.tableBytes) {
		return
	}
	p.tableBytes = data
	table, err := Parse(data)
	if err != nil {
		p.cfg.Logf("%v; still serving version %q", err, p.routes.Load().version)
		return
	}
	routes := NewRoutes(table)
	p.routes.Store(&routes)
	p.cfg.Logf("route table: serving version %q with %d routes", table.Version, len(table.Routes))
}

// reportServedVersion makes ServedVersionPath say what the bound proxy
// serves: the Route Table's Version while every certificate directory
// present has loaded, and no file otherwise. The Auth App reads the file as
// proof that a push is live, and removes it to ask again.
func (p *Proxy) reportServedVersion() {
	if p.cfg.ServedVersionPath == "" {
		return
	}
	version := p.routes.Load().version
	if version == "" || !p.certs.allLoaded() {
		p.removeServedVersion()
		return
	}
	want := []byte(version + "\n")
	if have, err := os.ReadFile(p.cfg.ServedVersionPath); err == nil && bytes.Equal(have, want) {
		return
	}
	if err := writeFileAtomic(p.cfg.ServedVersionPath, want); err != nil {
		p.cfg.Logf("served version: %v", err)
	}
}

func (p *Proxy) removeServedVersion() {
	if p.cfg.ServedVersionPath == "" {
		return
	}
	if err := os.Remove(p.cfg.ServedVersionPath); err != nil && !os.IsNotExist(err) {
		p.cfg.Logf("served version: %v", err)
	}
}

func writeFileAtomic(path string, data []byte) error {
	tmp, err := os.CreateTemp(filepath.Dir(path), ".served-version-*")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	if _, err := tmp.Write(data); err != nil {
		tmp.Close()
		return err
	}
	if err := tmp.Chmod(0o644); err != nil {
		tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	return os.Rename(tmp.Name(), path)
}

func (p *Proxy) serveHTTPS(w http.ResponseWriter, r *http.Request) {
	decision, reason := p.routes.Load().Decide(r.Host)
	if reason != "" {
		http.Error(w, "sandcastle: "+string(reason), http.StatusNotFound)
		return
	}
	p.forward.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), decisionKey{}, decision)))
}

func (p *Proxy) rewrite(pr *httputil.ProxyRequest) {
	decision := pr.In.Context().Value(decisionKey{}).(Decision)
	pr.Out.URL.Scheme = "http"
	pr.Out.URL.Host = net.JoinHostPort(decision.Address, strconv.Itoa(p.cfg.ForwarderPort))
	// Rewrite has already dropped the client's X-Forwarded-* headers, so
	// these carry only what the proxy saw. Out.Host is still the client's.
	pr.SetXForwarded()
	pr.Out.Header.Set(HeaderPort, strconv.Itoa(decision.Port))
	pr.Out.Header.Set(HeaderMachine, decision.Machine)
}

func redirectToHTTPS(w http.ResponseWriter, r *http.Request) {
	name, _, ok := splitHost(r.Host)
	if !ok {
		http.Error(w, "sandcastle: "+string(ReasonBadHost), http.StatusBadRequest)
		return
	}
	if ip := net.ParseIP(name); ip != nil && ip.To4() == nil {
		name = "[" + name + "]"
	}
	http.Redirect(w, r, "https://"+name+r.URL.RequestURI(), http.StatusPermanentRedirect)
}
