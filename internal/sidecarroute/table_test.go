package sidecarroute

import (
	"strings"
	"testing"
)

func TestSealIsOrderIndependent(t *testing.T) {
	a := Table{Routes: []Route{
		{Name: "web.d.example", Machine: "web", Address: "10.0.0.10", Port: 3000, Derived: true},
		{Name: "admin-web.d.example", Machine: "web", Address: "10.0.0.10", Port: 9000},
	}}
	b := Table{Routes: []Route{a.Routes[1], a.Routes[0]}}
	ab, err := a.Marshal()
	if err != nil {
		t.Fatal(err)
	}
	bb, err := b.Marshal()
	if err != nil {
		t.Fatal(err)
	}
	if string(ab) != string(bb) {
		t.Fatalf("same routes in another order marshal differently:\n%s\n%s", ab, bb)
	}
	if a.Version == "" || a.Version != b.Version {
		t.Fatalf("versions %q and %q, want equal and non-empty", a.Version, b.Version)
	}
	c := Table{Routes: []Route{{Name: "web.d.example", Machine: "web", Address: "10.0.0.11", Port: 3000, Derived: true}}}
	if err := c.Seal(); err != nil {
		t.Fatal(err)
	}
	if c.Version == a.Version {
		t.Fatal("a different table got the same version")
	}
	parsed, err := Parse(ab)
	if err != nil {
		t.Fatal(err)
	}
	if parsed.Version != a.Version || len(parsed.Routes) != 2 {
		t.Fatalf("round trip lost data: %+v", parsed)
	}
}

func TestSealRefusesInvalidRoutes(t *testing.T) {
	for name, r := range map[string]Route{
		"uppercase":        {Name: "Web.d.example", Machine: "web", Address: "10.0.0.10", Port: 3000},
		"trailing dot":     {Name: "web.d.example.", Machine: "web", Address: "10.0.0.10", Port: 3000},
		"inner wildcard":   {Name: "a.*.d.example", Machine: "web", Address: "10.0.0.10", Port: 3000},
		"derived wildcard": {Name: "*.web.d.example", Machine: "web", Address: "10.0.0.10", Port: 3000, Derived: true},
		"no address":       {Name: "web.d.example", Machine: "web", Port: 3000},
		"port zero":        {Name: "web.d.example", Machine: "web", Address: "10.0.0.10"},
		"not an address":   {Name: "web.d.example", Machine: "web", Address: "web.internal", Port: 3000},
		"ipv6 address":     {Name: "web.d.example", Machine: "web", Address: "fd00::10", Port: 3000},
	} {
		tab := Table{Routes: []Route{r}}
		if err := tab.Seal(); err == nil {
			t.Errorf("%s: sealed an invalid route", name)
		}
	}
	dup := Table{Routes: []Route{
		{Name: "web.d.example", Machine: "web", Address: "10.0.0.10", Port: 3000},
		{Name: "web.d.example", Machine: "other", Address: "10.0.0.11", Port: 3000},
	}}
	if err := dup.Seal(); err == nil || !strings.Contains(err.Error(), "duplicate") {
		t.Fatalf("duplicate names: err = %v", err)
	}
}

func TestParseRefusesDuplicateNames(t *testing.T) {
	_, err := Parse([]byte(`{"version":"x","routes":[{"name":"web.d.example","machine":"web","address":"10.0.0.10","port":3000},{"name":"web.d.example","machine":"other","address":"10.0.0.11","port":3000}]}`))
	if err == nil || !strings.Contains(err.Error(), "duplicate") {
		t.Fatalf("duplicate names parsed: err = %v", err)
	}
}
