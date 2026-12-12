// Package sidecarroute holds the contract between the Auth App, the tenant
// sidecar's proxy and each Machine's forwarder (ADR-0037): the Route Table
// the Auth App writes, where the sidecar reads it and its certificates, and
// the headers the proxy sends to a Machine.
package sidecarroute

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net"
	"sort"
	"strings"
)

const (
	// Dir is the sidecar directory the Auth App writes and the proxy reads.
	Dir = "/etc/sandcastle/route"
	// TablePath is the Route Table, replaced atomically (write, then rename).
	TablePath = Dir + "/table.json"
	// CertDir holds one directory per certificate, each with cert.pem and
	// key.pem. The proxy picks a certificate per TLS handshake by server name.
	CertDir = Dir + "/certs"
	// ServedVersionPath is where the proxy records the Version of the table
	// it serves, so the Auth App can read it back over the Incus file API.
	ServedVersionPath = Dir + "/served-version"

	// HeaderPort carries the target port on the Machine. The proxy always
	// overwrites it.
	HeaderPort = "X-Sandcastle-Port"
	// HeaderMachine carries the intended Machine name. The forwarder refuses
	// a request whose value is not its own hostname (421).
	HeaderMachine = "X-Sandcastle-Machine"

	// ForwarderPort is the plain-HTTP port the forwarder listens on in every
	// Machine: outside the URL port range and the Linux ephemeral range.
	ForwarderPort = 61080

	// URLPortMin and URLPortMax bound the ports an nft rule on the sidecar
	// redirects to the proxy, so https://<name>:<port> works.
	URLPortMin = 1024
	URLPortMax = 32767

	// DefaultPort is a Machine's default port when it sets none.
	DefaultPort = 3000
	// BoxDefaultPort is the Kitchen Box's default port (T3).
	BoxDefaultPort = 3773

	// PortsDir is the Machine's open list: one file per open port, named
	// by the port number.
	PortsDir = "/etc/sandcastle/ports.d"
)

// SidecarOwnPorts are ports on the sidecar's bridge address, inside the URL
// port range, that the URL port redirect must never capture.
var SidecarOwnPorts = []int{9443}

// Table is the Route Table for one tenant.
type Table struct {
	// Version identifies the content; Seal sets it.
	Version string  `json:"version"`
	Routes  []Route `json:"routes"`
}

// Route maps one name to a Machine and a port.
type Route struct {
	// Name is a lowercase hostname without a trailing dot. A leading "*."
	// makes it a wildcard that matches exactly one more label.
	Name string `json:"name"`
	// Machine is the Machine's instance name, sent in HeaderMachine.
	Machine string `json:"machine"`
	// Address is the Machine's IPv4 address on the tenant bridge.
	Address string `json:"address"`
	// Port is where requests for Name go when the request names no port.
	Port int `json:"port"`
	// Derived marks the Machine's own derived name. Only derived names
	// accept port names, <port>-<machine>.<domain>.
	Derived bool `json:"derived,omitempty"`
}

// Seal sorts the routes and sets Version to a hash of the content, so equal
// tables always serialize to equal bytes.
func (t *Table) Seal() error {
	sort.Slice(t.Routes, func(i, j int) bool { return t.Routes[i].Name < t.Routes[j].Name })
	if err := validateRoutes(t.Routes); err != nil {
		return err
	}
	t.Version = ""
	body, err := json.Marshal(t.Routes)
	if err != nil {
		return err
	}
	sum := sha256.Sum256(body)
	t.Version = hex.EncodeToString(sum[:8])
	return nil
}

// Marshal seals the table and renders the bytes written to TablePath.
func (t *Table) Marshal() ([]byte, error) {
	if err := t.Seal(); err != nil {
		return nil, err
	}
	out, err := json.MarshalIndent(t, "", "  ")
	if err != nil {
		return nil, err
	}
	return append(out, '\n'), nil
}

// Parse reads a Route Table and validates every route.
func Parse(data []byte) (Table, error) {
	var t Table
	if err := json.Unmarshal(data, &t); err != nil {
		return Table{}, fmt.Errorf("route table: %w", err)
	}
	if err := validateRoutes(t.Routes); err != nil {
		return Table{}, err
	}
	return t, nil
}

// validateRoutes accepts routes that are each valid and name no name twice.
func validateRoutes(routes []Route) error {
	seen := make(map[string]bool, len(routes))
	for _, r := range routes {
		if err := r.validate(); err != nil {
			return err
		}
		if seen[r.Name] {
			return fmt.Errorf("route table: duplicate name %q", r.Name)
		}
		seen[r.Name] = true
	}
	return nil
}

func (r Route) validate() error {
	if r.Name == "" || r.Name != strings.ToLower(r.Name) || strings.HasSuffix(r.Name, ".") {
		return fmt.Errorf("route table: invalid name %q", r.Name)
	}
	if strings.Contains(strings.TrimPrefix(r.Name, "*."), "*") {
		return fmt.Errorf("route table: invalid wildcard %q", r.Name)
	}
	if r.Derived && strings.HasPrefix(r.Name, "*.") {
		return fmt.Errorf("route table: a derived name cannot be a wildcard: %q", r.Name)
	}
	if r.Machine == "" || r.Address == "" {
		return fmt.Errorf("route table: route %q needs a machine and an address", r.Name)
	}
	if ip := net.ParseIP(r.Address); ip == nil || ip.To4() == nil {
		return fmt.Errorf("route table: route %q has address %q, want an IPv4 address", r.Name, r.Address)
	}
	if r.Port < 1 || r.Port > 65535 {
		return fmt.Errorf("route table: route %q has invalid port %d", r.Name, r.Port)
	}
	return nil
}
