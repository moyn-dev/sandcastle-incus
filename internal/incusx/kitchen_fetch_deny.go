package incusx

import (
	"context"
	"fmt"
	"net"
	"net/netip"
	"net/url"
	"os"
	"slices"
	"strings"

	lxdclient "github.com/lxc/incus/v6/client"
)

// The addresses the Kitchen's fetch of web articles refuses although they are
// global: the Incus host's own reach the host's services from inside (kitchen
// ADR-0008 decision 17). Private ones may be in the list too; the Kitchen
// refuses those anyway.
const kitchenFetchDenyEnv = "KITCHEN_FETCH_DENY"

// ParseKitchenFetchDeny reads IP addresses, each entry one address or a comma
// list, and answers them normalized, sorted and once each. A CIDR range, a
// port, a host name and a zone are refused.
func ParseKitchenFetchDeny(entries []string) ([]string, error) {
	var addresses []string
	for _, entry := range entries {
		for _, value := range strings.Split(entry, ",") {
			if value = strings.TrimSpace(value); value == "" {
				continue
			}
			address, err := netip.ParseAddr(value)
			if err != nil || address.Zone() != "" {
				return nil, fmt.Errorf("%q is not an IP address (one address each; no range, port or host name)", value)
			}
			addresses = append(addresses, address.Unmap().String())
		}
	}
	slices.Sort(addresses)
	return slices.Compact(addresses), nil
}

// mergeKitchenFetchDeny is the union of lists that are read from a server or
// from the Kitchen's environment file: an entry that is no address is dropped.
func mergeKitchenFetchDeny(lists ...[]string) []string {
	var valid []string
	for _, list := range lists {
		for _, entry := range list {
			for _, value := range strings.Split(entry, ",") {
				if parsed, err := ParseKitchenFetchDeny([]string{value}); err == nil {
					valid = append(valid, parsed...)
				}
			}
		}
	}
	slices.Sort(valid)
	return slices.Compact(valid)
}

// serverAddressIPs takes the addresses out of the server's
// environment.addresses, which are host:port.
func serverAddressIPs(addresses []string) []string {
	var ips []string
	for _, address := range addresses {
		if host, _, err := net.SplitHostPort(address); err == nil {
			address = host
		}
		address, _, _ = strings.Cut(strings.Trim(address, "[]"), "%")
		ips = append(ips, address)
	}
	return mergeKitchenFetchDeny(ips)
}

type connectionInfoReader interface {
	GetConnectionInfo() (*lxdclient.ConnectionInfo, error)
}

func (s sdkTenantCreateServer) GetConnectionInfo() (*lxdclient.ConnectionInfo, error) {
	return s.inner.GetConnectionInfo()
}

// kitchenHostAddresses are the Incus host's addresses as far as this run can
// tell: what the server reports it listens on, and what the hostname of the
// Incus remote resolves to. A unix socket has no hostname.
func (c TenantCreator) kitchenHostAddresses(ctx context.Context, server TenantCreateServer) ([]string, error) {
	var addresses []string
	if reader, ok := server.(serverConfigReader); ok {
		info, _, err := reader.GetServer()
		if err != nil {
			return nil, fmt.Errorf("read the Incus server's addresses: %w", err)
		}
		if info != nil {
			addresses = serverAddressIPs(info.Environment.Addresses)
		}
	}
	reader, ok := server.(connectionInfoReader)
	if !ok {
		return addresses, nil
	}
	connection, err := reader.GetConnectionInfo()
	if err != nil {
		return nil, fmt.Errorf("read the Incus remote's address: %w", err)
	}
	remote, err := url.Parse(connection.URL)
	if err != nil || remote.Scheme != "https" || remote.Hostname() == "" {
		return addresses, nil
	}
	if _, err := netip.ParseAddr(remote.Hostname()); err == nil {
		return mergeKitchenFetchDeny(addresses, []string{remote.Hostname()}), nil
	}
	lookup := c.LookupIP
	if lookup == nil {
		lookup = func(ctx context.Context, host string) ([]netip.Addr, error) {
			return net.DefaultResolver.LookupNetIP(ctx, "ip", host)
		}
	}
	resolved, err := lookup(ctx, remote.Hostname())
	if err != nil {
		return nil, fmt.Errorf("resolve the Incus remote's hostname %s for %s: %w", remote.Hostname(), kitchenFetchDenyEnv, err)
	}
	for _, address := range resolved {
		addresses = append(addresses, address.WithZone("").String())
	}
	return mergeKitchenFetchDeny(addresses), nil
}

// addKitchenFetchDeny adds the Incus host's addresses to the environment file
// of a Kitchen that `sc-adm update` gives a new binary, so a Kitchen deployed
// before the setting existed refuses them too. It only adds, and UpdateKitchen
// restarts the units afterwards. Host addresses it cannot find out are a
// warning, and the list stays as it is.
func (c TenantCreator) addKitchenFetchDeny(server TenantCreateServer, psrv applianceFileServer, instance string) error {
	env, err := execSidecarCapture(psrv, instance, "cat "+KitchenEnvPath+" 2>/dev/null || true")
	if err != nil {
		return fmt.Errorf("read the Kitchen's environment: %w", err)
	}
	if strings.TrimSpace(env) == "" {
		return nil
	}
	host, err := c.kitchenHostAddresses(context.Background(), server)
	if err != nil {
		c.warn(fmt.Sprintf("%v; %s keeps the addresses it has", err, kitchenFetchDenyEnv))
	}
	before := kitchenEnvValues(env)[kitchenFetchDenyEnv]
	after := strings.Join(mergeKitchenFetchDeny([]string{before}, host), ",")
	c.reportKitchenFetchDeny(after)
	if after == "" || after == before {
		return nil
	}
	file := applianceFile{KitchenEnvPath, []byte(withKitchenEnv(env, kitchenFetchDenyEnv, after)), 0o600}
	if err := writeApplianceFile(psrv, instance, file); err != nil {
		return fmt.Errorf("write the Kitchen's environment: %w", err)
	}
	return nil
}

var carrierGradeNAT = netip.MustParsePrefix("100.64.0.0/10")

// reportKitchenFetchDeny shows the operator the list the Kitchen gets, and
// warns when no address in it is one of the public internet: the host's public
// address is then not known, for example when Incus listens on the tailnet
// only.
func (c TenantCreator) reportKitchenFetchDeny(list string) {
	w := c.Warnings
	if w == nil {
		w = os.Stderr
	}
	shown := list
	if shown == "" {
		shown = "none"
	}
	fmt.Fprintf(w, "%s: %s\n", kitchenFetchDenyEnv, shown)
	public := slices.ContainsFunc(strings.Split(list, ","), func(entry string) bool {
		address, err := netip.ParseAddr(entry)
		return err == nil && address.IsGlobalUnicast() && !address.IsPrivate() && !carrierGradeNAT.Contains(address)
	})
	if !public {
		c.warn(kitchenFetchDenyEnv + " holds no globally routable address, so the Kitchen's web fetch can reach the Incus host's public one. " +
			"Name it with `sc-adm kitchen deploy --fetch-deny <ip>`.")
	}
}
