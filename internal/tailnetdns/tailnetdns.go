// Package tailnetdns keeps Go's resolver from handing out NAT64 addresses
// that a DNS64 network synthesizes for a tailnet (CGNAT) IPv4 address (#384).
//
// The release binary is built without cgo, so Go asks the system's DNS server
// for A and AAAA itself. On a DNS64 network the AAAA answer for a Tailscale
// address 100.x.y.z is 64:ff9b::100.x.y.z, which no NAT64 gateway can reach.
// The incus client dials IPv6 first and fails its TLS handshake with EOF.
package tailnetdns

import (
	"context"
	"encoding/binary"
	"io"
	"net"
	"net/netip"

	"golang.org/x/net/dns/dnsmessage"
)

var (
	nat64Prefix = netip.MustParsePrefix("64:ff9b::/96")
	cgnatPrefix = netip.MustParsePrefix("100.64.0.0/10")
)

// Install makes net.DefaultResolver drop the unreachable NAT64 answers.
func Install() {
	net.DefaultResolver = &net.Resolver{PreferGo: true, Dial: dial}
}

func dial(ctx context.Context, network, address string) (net.Conn, error) {
	var d net.Dialer
	conn, err := d.DialContext(ctx, network, address)
	if err != nil {
		return nil, err
	}
	// The resolver frames a message for TCP unless its conn is a net.PacketConn.
	if pc, ok := conn.(packetConnI); ok {
		return &packetConn{packetConnI: pc}, nil
	}
	return &streamConn{Conn: conn}, nil
}

// Unreachable reports whether addr is a NAT64 address of a CGNAT IPv4 address.
func Unreachable(addr netip.Addr) bool {
	if !nat64Prefix.Contains(addr) {
		return false
	}
	b := addr.As16()
	return cgnatPrefix.Contains(netip.AddrFrom4([4]byte{b[12], b[13], b[14], b[15]}))
}

// Filter returns msg without its unreachable AAAA answers. A message it cannot
// parse, or one with nothing to drop, comes back unchanged.
func Filter(msg []byte) []byte {
	var m dnsmessage.Message
	if err := m.Unpack(msg); err != nil {
		return msg
	}
	kept := m.Answers[:0:0]
	for _, answer := range m.Answers {
		if aaaa, ok := answer.Body.(*dnsmessage.AAAAResource); ok && Unreachable(netip.AddrFrom16(aaaa.AAAA)) {
			continue
		}
		kept = append(kept, answer)
	}
	if len(kept) == len(m.Answers) {
		return msg
	}
	m.Answers = kept
	packed, err := m.Pack()
	if err != nil {
		return msg
	}
	return packed
}

type packetConnI interface {
	net.Conn
	net.PacketConn
}

// packetConn filters each UDP datagram the resolver reads.
type packetConn struct{ packetConnI }

func (c *packetConn) Read(b []byte) (int, error) {
	buf := make([]byte, 65535)
	n, err := c.packetConnI.Read(buf)
	if err != nil {
		return 0, err
	}
	return copy(b, Filter(buf[:n])), nil
}

// streamConn filters DNS over TCP, where each message has a two-byte length.
type streamConn struct {
	net.Conn
	pending []byte
}

func (c *streamConn) Read(b []byte) (int, error) {
	if len(c.pending) == 0 {
		var length [2]byte
		if _, err := io.ReadFull(c.Conn, length[:]); err != nil {
			return 0, err
		}
		msg := make([]byte, binary.BigEndian.Uint16(length[:]))
		if _, err := io.ReadFull(c.Conn, msg); err != nil {
			return 0, err
		}
		msg = Filter(msg)
		c.pending = binary.BigEndian.AppendUint16(nil, uint16(len(msg)))
		c.pending = append(c.pending, msg...)
	}
	n := copy(b, c.pending)
	c.pending = c.pending[n:]
	return n, nil
}
