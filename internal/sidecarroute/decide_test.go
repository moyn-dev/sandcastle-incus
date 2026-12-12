package sidecarroute

import (
	"strings"
	"testing"
)

func TestDecide(t *testing.T) {
	web := Route{Name: "web.d.example", Machine: "web", Address: "10.0.0.10", Port: 3000, Derived: true}
	routes := NewRoutes(Table{Routes: []Route{
		web,
		{Name: "admin-web.d.example", Machine: "web", Address: "10.0.0.10", Port: 9000},
		{Name: "*.box.other.example", Machine: "box", Address: "10.0.0.11", Port: 3773},
		{Name: "box.other.example", Machine: "box", Address: "10.0.0.11", Port: 3773},
		{Name: "80-odd.d.example", Machine: "odd", Address: "10.0.0.12", Port: 3000, Derived: true},
	}})
	toWeb := func(port int) Decision { return Decision{Machine: "web", Address: "10.0.0.10", Port: port} }
	toBox := Decision{Machine: "box", Address: "10.0.0.11", Port: 3773}

	for _, tc := range []struct {
		name   string
		host   string
		want   Decision
		reason Reason
	}{
		{name: "exact derived name goes to the default port", host: "web.d.example", want: toWeb(3000)},
		{name: "alias goes to its claimed port", host: "admin-web.d.example", want: toWeb(9000)},
		{name: "explicit port 443 is no URL port", host: "web.d.example:443", want: toWeb(3000)},
		{name: "port name", host: "8123-web.d.example", want: toWeb(8123)},
		{name: "port name below the URL port range", host: "80-web.d.example", want: toWeb(80)},
		{name: "port name at the top of the port range", host: "65535-web.d.example", want: toWeb(65535)},
		{name: "port name above the port range", host: "65536-web.d.example", reason: ReasonBadPortName},
		{name: "port name zero", host: "0-web.d.example", reason: ReasonBadPortName},
		{name: "port name with a leading zero", host: "08123-web.d.example", reason: ReasonBadPortName},
		{name: "port name with six digits is an unknown name", host: "123456-web.d.example", reason: ReasonUnknownName},
		{name: "port name on an alias is refused", host: "8123-admin-web.d.example", reason: ReasonUnknownName},
		{name: "port name on an explicit name is refused", host: "8123-box.other.example", reason: ReasonUnknownName},
		{name: "a Machine whose name looks like a port name is matched exactly", host: "80-odd.d.example", want: Decision{Machine: "odd", Address: "10.0.0.12", Port: 3000}},
		{name: "wildcard matches one label", host: "app.box.other.example", want: toBox},
		{name: "wildcard does not match two labels", host: "a.b.box.other.example", reason: ReasonUnknownName},
		{name: "wildcard does not match its own parent", host: "other.example", reason: ReasonUnknownName},
		{name: "a port-name-shaped label under a wildcard follows the wildcard", host: "8123-app.box.other.example", want: toBox},
		{name: "a derived name has no wildcard", host: "admin.web.d.example", reason: ReasonUnknownName},
		{name: "unknown name", host: "ghost.d.example", reason: ReasonUnknownName},
		{name: "single label", host: "web", reason: ReasonUnknownName},
		{name: "a literal wildcard is not a name", host: "*.box.other.example", reason: ReasonUnknownName},
		{name: "URL port", host: "web.d.example:8123", want: toWeb(8123)},
		{name: "URL port on an alias goes to the alias's Machine", host: "admin-web.d.example:8123", want: toWeb(8123)},
		{name: "URL port under a wildcard", host: "app.box.other.example:8123", want: Decision{Machine: "box", Address: "10.0.0.11", Port: 8123}},
		{name: "URL port at the bottom of the range", host: "web.d.example:1024", want: toWeb(1024)},
		{name: "URL port at the top of the range", host: "web.d.example:32767", want: toWeb(32767)},
		{name: "URL port below the range", host: "web.d.example:1023", reason: ReasonURLPortRefused},
		{name: "URL port above the range", host: "web.d.example:32768", reason: ReasonURLPortRefused},
		{name: "URL port 80", host: "web.d.example:80", reason: ReasonURLPortRefused},
		{name: "URL port of the signer", host: "web.d.example:9443", reason: ReasonURLPortRefused},
		{name: "URL port with a port name", host: "8123-web.d.example:9000", reason: ReasonPortNameURLPort},
		{name: "URL port on an unknown name", host: "ghost.d.example:8123", reason: ReasonUnknownName},
		{name: "uppercase", host: "WEB.D.Example", want: toWeb(3000)},
		{name: "uppercase port name", host: "8123-WEB.d.example", want: toWeb(8123)},
		{name: "trailing dot", host: "web.d.example.", want: toWeb(3000)},
		{name: "trailing dot with a URL port", host: "web.d.example.:8123", want: toWeb(8123)},
		{name: "IPv4 literal", host: "10.0.0.3", reason: ReasonUnknownName},
		{name: "IPv6 literal", host: "[fd00::3]", reason: ReasonUnknownName},
		{name: "IPv6 literal with a port", host: "[fd00::3]:8123", reason: ReasonUnknownName},
		{name: "IPv6 literal without brackets", host: "fd00::3", reason: ReasonBadHost},
		{name: "empty host", host: "", reason: ReasonBadHost},
		{name: "port only", host: ":8123", reason: ReasonBadHost},
		{name: "empty port", host: "web.d.example:", reason: ReasonBadHost},
		{name: "port that is not a number", host: "web.d.example:http", reason: ReasonBadHost},
		{name: "port zero", host: "web.d.example:0", reason: ReasonBadHost},
		{name: "port above 65535", host: "web.d.example:70000", reason: ReasonBadHost},
		{name: "unclosed bracket", host: "[fd00::3", reason: ReasonBadHost},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got, reason := routes.Decide(tc.host)
			if got != tc.want || reason != tc.reason {
				t.Fatalf("Decide(%q) = %+v, %q; want %+v, %q", tc.host, got, reason, tc.want, tc.reason)
			}
		})
	}
}

func TestDecideOnAnEmptyTable(t *testing.T) {
	if _, reason := (Routes{}).Decide("web.d.example"); reason != ReasonUnknownName {
		t.Fatalf("reason = %q, want %q", reason, ReasonUnknownName)
	}
}

func TestDecideRefusesAPortNameLongerThanALabel(t *testing.T) {
	machine := strings.Repeat("m", 58)
	routes := NewRoutes(Table{Routes: []Route{{Name: machine + ".d.example", Machine: machine, Address: "10.0.0.10", Port: 3000, Derived: true}}})
	if d, reason := routes.Decide("8123-" + machine + ".d.example"); reason != "" || d.Port != 8123 {
		t.Fatalf("63-character port name: %+v %q", d, reason)
	}
	if _, reason := routes.Decide("12345-" + machine + ".d.example"); reason != ReasonBadPortName {
		t.Fatalf("64-character port name: reason %q, want %q", reason, ReasonBadPortName)
	}
}

func TestParsePortName(t *testing.T) {
	long := strings.Repeat("a", 57)
	cases := []struct {
		label   string
		port    int
		machine string
		ok      bool
	}{
		{label: "8123-web", port: 8123, machine: "web", ok: true},
		{label: "80-web", port: 80, machine: "web", ok: true},
		{label: "65535-web", port: 65535, machine: "web", ok: true},
		{label: "8123-my-box", port: 8123, machine: "my-box", ok: true},
		{label: "12345-" + long, port: 12345, machine: long, ok: true},
		{label: "12345-" + long + "a"},
		{label: "65536-web"},
		{label: "0-web"},
		{label: "08123-web"},
		{label: "123456-web"},
		{label: "8123-"},
		{label: "-web"},
		{label: "web"},
		{label: "web-8123"},
		{label: ""},
	}
	for _, tc := range cases {
		port, machine, ok := ParsePortName(tc.label)
		if port != tc.port || machine != tc.machine || ok != tc.ok {
			t.Errorf("ParsePortName(%q) = %d, %q, %v; want %d, %q, %v", tc.label, port, machine, ok, tc.port, tc.machine, tc.ok)
		}
	}
}

// Every port the redirect leaves alone lies inside the range it captures.
func TestSidecarOwnPortsAreURLPorts(t *testing.T) {
	for _, port := range SidecarOwnPorts {
		if port < URLPortMin || port > URLPortMax {
			t.Errorf("own port %d is outside the URL port range %d-%d", port, URLPortMin, URLPortMax)
		}
	}
}
