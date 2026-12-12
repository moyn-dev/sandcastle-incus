package sidecarroute

import (
	"crypto/tls"
	"crypto/x509"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
)

// certStore serves the certificates under CertDir, picked per handshake by
// server name.
type certStore struct {
	dir  string
	logf func(format string, args ...any)

	mu     sync.Mutex
	loaded map[string]loadedCert
	// unread is set while CertDir itself could not be listed.
	unread bool

	index atomic.Pointer[certIndex]
}

type loadedCert struct {
	// stamp identifies the cert.pem and key.pem that cert was read from.
	stamp string
	cert  *tls.Certificate
	// failedStamp identifies files that did not load. The directory keeps
	// its previous certificate, and is read again once the files change.
	failedStamp string
}

type certIndex struct {
	exact map[string]*tls.Certificate
	// wildcard is keyed by the parent of a "*.parent" name.
	wildcard map[string]*tls.Certificate
}

func newCertStore(dir string, logf func(string, ...any)) *certStore {
	s := &certStore{dir: dir, logf: logf, loaded: map[string]loadedCert{}}
	s.index.Store(&certIndex{})
	return s
}

// reload reads the directories whose files changed and swaps the index.
func (s *certStore) reload() {
	s.mu.Lock()
	defer s.mu.Unlock()
	entries, err := os.ReadDir(s.dir)
	s.unread = err != nil && !os.IsNotExist(err)
	if s.unread {
		s.logf("certificates: %v", err)
		return
	}
	next := make(map[string]loadedCert, len(entries))
	changed := false
	for _, e := range entries {
		if !e.IsDir() {
			continue
		}
		certPath := filepath.Join(s.dir, e.Name(), "cert.pem")
		keyPath := filepath.Join(s.dir, e.Name(), "key.pem")
		stamp := fileStamp(certPath) + "|" + fileStamp(keyPath)
		prev := s.loaded[e.Name()]
		if stamp == prev.stamp {
			prev.failedStamp = ""
			next[e.Name()] = prev
			continue
		}
		if stamp == prev.failedStamp {
			next[e.Name()] = prev
			continue
		}
		cert, err := loadCertificate(certPath, keyPath)
		if err != nil {
			s.logf("certificates: %s: %v", e.Name(), err)
			prev.failedStamp = stamp
			next[e.Name()] = prev
			continue
		}
		next[e.Name()] = loadedCert{stamp: stamp, cert: cert}
		changed = true
		s.logf("certificates: loaded %s for %s", e.Name(), strings.Join(cert.Leaf.DNSNames, ", "))
	}
	for name, prev := range s.loaded {
		if _, ok := next[name]; !ok && prev.cert != nil {
			changed = true
			s.logf("certificates: removed %s", name)
		}
	}
	s.loaded = next
	if changed {
		s.index.Store(buildCertIndex(next))
	}
}

// allLoaded reports whether every directory under CertDir serves the
// certificate its files hold now.
func (s *certStore) allLoaded() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.unread {
		return false
	}
	for _, l := range s.loaded {
		if l.failedStamp != "" {
			return false
		}
	}
	return true
}

func buildCertIndex(loaded map[string]loadedCert) *certIndex {
	dirs := make([]string, 0, len(loaded))
	for dir, l := range loaded {
		if l.cert != nil {
			dirs = append(dirs, dir)
		}
	}
	sort.Strings(dirs)
	idx := &certIndex{exact: map[string]*tls.Certificate{}, wildcard: map[string]*tls.Certificate{}}
	put := func(m map[string]*tls.Certificate, name string, cert *tls.Certificate) {
		if cur, ok := m[name]; ok && !cert.Leaf.NotAfter.After(cur.Leaf.NotAfter) {
			return
		}
		m[name] = cert
	}
	for _, dir := range dirs {
		cert := loaded[dir].cert
		for _, san := range cert.Leaf.DNSNames {
			san = strings.TrimSuffix(strings.ToLower(san), ".")
			if parent, ok := strings.CutPrefix(san, "*."); ok {
				put(idx.wildcard, parent, cert)
			} else {
				put(idx.exact, san, cert)
			}
		}
	}
	return idx
}

func (s *certStore) getCertificate(hello *tls.ClientHelloInfo) (*tls.Certificate, error) {
	name := strings.TrimSuffix(strings.ToLower(hello.ServerName), ".")
	idx := s.index.Load()
	if cert, ok := idx.exact[name]; ok {
		return cert, nil
	}
	if label, parent, ok := strings.Cut(name, "."); ok && label != "" {
		if cert, ok := idx.wildcard[parent]; ok {
			return cert, nil
		}
	}
	return nil, fmt.Errorf("no certificate for server name %q", hello.ServerName)
}

func loadCertificate(certPath, keyPath string) (*tls.Certificate, error) {
	cert, err := tls.LoadX509KeyPair(certPath, keyPath)
	if err != nil {
		return nil, err
	}
	if cert.Leaf == nil {
		leaf, err := x509.ParseCertificate(cert.Certificate[0])
		if err != nil {
			return nil, err
		}
		cert.Leaf = leaf
	}
	return &cert, nil
}

func fileStamp(path string) string {
	info, err := os.Stat(path)
	if err != nil {
		return "missing"
	}
	return fmt.Sprintf("%d/%d", info.ModTime().UnixNano(), info.Size())
}
