package tailnetdns

import (
	"context"
	"encoding/binary"
	"io"
	"net"
	"net/netip"
	"slices"
	"testing"

	"golang.org/x/net/dns/dnsmessage"
)

// answers plays a DNS64 network: an A record and the AAAA it synthesizes.
var answers = map[string][2]string{
	"de01.moyn.dev.":  {"100.90.72.85", "64:ff9b::645a:4855"},
	"public.example.": {"8.8.8.8", "64:ff9b::808:808"},
	"dual.example.":   {"100.90.72.85", "2001:db8::1"},
}

func reply(t *testing.T, query []byte) []byte {
	var q dnsmessage.Message
	if err := q.Unpack(query); err != nil {
		t.Errorf("unpack query: %v", err)
		return nil
	}
	m := dnsmessage.Message{Header: dnsmessage.Header{ID: q.Header.ID, Response: true, RecursionAvailable: true}, Questions: q.Questions}
	question := q.Questions[0]
	pair := answers[question.Name.String()]
	head := dnsmessage.ResourceHeader{Name: question.Name, Class: dnsmessage.ClassINET, TTL: 60}
	switch question.Type {
	case dnsmessage.TypeA:
		head.Type = dnsmessage.TypeA
		m.Answers = append(m.Answers, dnsmessage.Resource{Header: head, Body: &dnsmessage.AResource{A: netip.MustParseAddr(pair[0]).As4()}})
	case dnsmessage.TypeAAAA:
		head.Type = dnsmessage.TypeAAAA
		m.Answers = append(m.Answers, dnsmessage.Resource{Header: head, Body: &dnsmessage.AAAAResource{AAAA: netip.MustParseAddr(pair[1]).As16()}})
	}
	packed, err := m.Pack()
	if err != nil {
		t.Errorf("pack reply: %v", err)
	}
	return packed
}

func serveUDP(t *testing.T) string {
	pc, err := net.ListenPacket("udp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { pc.Close() })
	go func() {
		buf := make([]byte, 512)
		for {
			n, from, err := pc.ReadFrom(buf)
			if err != nil {
				return
			}
			_, _ = pc.WriteTo(reply(t, buf[:n]), from)
		}
	}()
	return pc.LocalAddr().String()
}

func serveTCP(t *testing.T) string {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { ln.Close() })
	go func() {
		for {
			conn, err := ln.Accept()
			if err != nil {
				return
			}
			go func() {
				defer conn.Close()
				for {
					var length [2]byte
					if _, err := io.ReadFull(conn, length[:]); err != nil {
						return
					}
					query := make([]byte, binary.BigEndian.Uint16(length[:]))
					if _, err := io.ReadFull(conn, query); err != nil {
						return
					}
					out := reply(t, query)
					_, _ = conn.Write(append(binary.BigEndian.AppendUint16(nil, uint16(len(out))), out...))
				}
			}()
		}
	}()
	return ln.Addr().String()
}

func resolverAt(network, server string) *net.Resolver {
	return &net.Resolver{PreferGo: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return dial(ctx, network, server)
	}}
}

func TestLookupDropsTheNAT64AddressOfATailnetAddress(t *testing.T) {
	for _, tc := range []struct{ network, server string }{{"udp", serveUDP(t)}, {"tcp", serveTCP(t)}} {
		r := resolverAt(tc.network, tc.server)
		for host, want := range map[string][]string{
			"de01.moyn.dev":  {"100.90.72.85"},
			"public.example": {"64:ff9b::808:808", "8.8.8.8"},
			"dual.example":   {"100.90.72.85", "2001:db8::1"},
		} {
			got, err := r.LookupHost(context.Background(), host)
			if err != nil {
				t.Fatalf("%s %s: %v", tc.network, host, err)
			}
			slices.Sort(got)
			if !slices.Equal(got, want) {
				t.Errorf("%s %s: got %v, want %v", tc.network, host, got, want)
			}
		}
	}
}

func TestUnreachable(t *testing.T) {
	for addr, want := range map[string]bool{
		"64:ff9b::645a:4855":  true,  // 100.90.72.85
		"64:ff9b::6440:1":     true,  // 100.64.0.1
		"64:ff9b::647f:ffff":  true,  // 100.127.255.255
		"64:ff9b::6480:1":     false, // 100.128.0.1
		"64:ff9b::808:808":    false, // 8.8.8.8
		"2001:db8::645a:4855": false,
	} {
		if got := Unreachable(netip.MustParseAddr(addr)); got != want {
			t.Errorf("Unreachable(%s) = %v, want %v", addr, got, want)
		}
	}
}
