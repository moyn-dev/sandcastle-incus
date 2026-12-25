package incusx

import (
	"context"
	"net/netip"
	"slices"
	"strings"
	"testing"
)

func TestParseKitchenFetchDeny(t *testing.T) {
	got, err := ParseKitchenFetchDeny([]string{"203.0.113.9, 2001:DB8:0::1", "::ffff:203.0.113.9", ""})
	if err != nil || !slices.Equal(got, []string{"2001:db8::1", "203.0.113.9"}) {
		t.Fatalf("got %v, %v", got, err)
	}
	for _, bad := range []string{"203.0.113.0/24", "203.0.113.9:443", "[2001:db8::1]", "host.example.com", "fe80::1%eth0", `"203.0.113.9"`} {
		if _, err := ParseKitchenFetchDeny([]string{bad}); err == nil {
			t.Errorf("%q must be refused", bad)
		}
	}
}

func TestServerAddressIPs(t *testing.T) {
	got := serverAddressIPs([]string{"203.0.113.9:8443", "[2001:db8::1]:8443", "10.0.0.1:443", "[fe80::1%eth0]:8443", "203.0.113.9", "nonsense"})
	want := []string{"10.0.0.1", "2001:db8::1", "203.0.113.9", "fe80::1"}
	if !slices.Equal(got, want) {
		t.Fatalf("got %v, want %v", got, want)
	}
}

func TestDeployKitchenWritesTheFetchDenyList(t *testing.T) {
	host := newFakeKitchenHost()
	host.addresses = []string{"203.0.113.9:8443", "10.248.7.1:8443"}
	host.remoteURL = "https://incus.example.com:8443"
	creator := TenantCreator{Server: host, LookupIP: func(_ context.Context, name string) ([]netip.Addr, error) {
		if name != "incus.example.com" {
			t.Fatalf("looked up %q", name)
		}
		return []netip.Addr{netip.MustParseAddr("198.51.100.7"), netip.MustParseAddr("203.0.113.9")}, nil
	}}
	line := func() string {
		t.Helper()
		env := host.machine.files[KitchenEnvPath]
		if n := strings.Count(env, "KITCHEN_FETCH_DENY="); n != 1 {
			t.Fatalf("%d KITCHEN_FETCH_DENY lines:\n%s", n, env)
		}
		return kitchenEnvValues(env)[kitchenFetchDenyEnv]
	}
	deploy := func(flag []string, envFile string) KitchenDeployResult {
		t.Helper()
		req := kitchenTestRequest("s3cret")
		req.Settings.FetchDeny = flag
		if envFile != "" {
			req.Settings.Extra = []KitchenEnvLine{{Key: kitchenFetchDenyEnv, Value: envFile}}
			if err := ValidateKitchenExtraEnv(req.Settings.Extra); err != nil {
				t.Fatal(err)
			}
		}
		result, err := creator.DeployKitchen(context.Background(), req)
		if err != nil {
			t.Fatal(err)
		}
		return result
	}

	deploy([]string{"192.0.2.1"}, "192.0.2.2")
	if got, want := line(), "10.248.7.1,192.0.2.1,192.0.2.2,198.51.100.7,203.0.113.9"; got != want {
		t.Fatalf("got %s, want %s", got, want)
	}
	// A run that names none keeps the list and changes nothing.
	if result := deploy(nil, ""); len(result.Changed) != 0 {
		t.Fatalf("changed = %v", result.Changed)
	}
	// Naming the flag restates the operator's addresses.
	deploy([]string{"192.0.2.3"}, "")
	if got, want := line(), "10.248.7.1,192.0.2.3,198.51.100.7,203.0.113.9"; got != want {
		t.Fatalf("got %s, want %s", got, want)
	}
}

func TestDeployKitchenWithoutHostAddressesWritesNoFetchDeny(t *testing.T) {
	host := newFakeKitchenHost()
	deployKitchenForTest(t, host)
	if env := host.machine.files[KitchenEnvPath]; strings.Contains(env, kitchenFetchDenyEnv) {
		t.Fatalf("env:\n%s", env)
	}
}

func TestUpdateKitchenAddsTheHostsAddressesToTheFetchDenyList(t *testing.T) {
	host := newFakeKitchenHost()
	host.machine.files[KitchenEnvPath] = "APP_NAME=\"Kitchen\"\nKITCHEN_FETCH_DENY=\"192.0.2.1\"\n"
	host.addresses = []string{"203.0.113.9:8443"}
	if _, err := (TenantCreator{Server: host}).UpdateKitchen("sc2-acme-services", "kitchen",
		KitchenBinaries{Kitchen: []byte("k"), SC: []byte("s")}); err != nil {
		t.Fatal(err)
	}
	want := "APP_NAME=\"Kitchen\"\nKITCHEN_FETCH_DENY=\"192.0.2.1,203.0.113.9\"\n"
	if got := host.machine.files[KitchenEnvPath]; got != want {
		t.Fatalf("env:\n%s", got)
	}
}
