package authapp

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"net/netip"
	"sort"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/domain"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// TenantSidecar locates one tenant's sidecar: the instance the proxy runs
// in and the bridge address public names of sidecar-routed Projects resolve
// to (ADR-0037 decision 2).
type TenantSidecar struct {
	Tenant       string
	InfraProject string
	// IPv4 is the sidecar's fixed address on the tenant bridge.
	IPv4 string
}

// SidecarCertificate is one certificate the proxy serves. Name is the
// certificate row's hostname: a Project Domain or an explicit name.
type SidecarCertificate struct {
	Name    string
	CertPEM string
	KeyPEM  string
}

// SidecarRoutes is everything one tenant's proxy reads: the sealed Route
// Table and the certificates for the names in it.
type SidecarRoutes struct {
	Table        sidecarroute.Table
	Certificates []SidecarCertificate
}

// SidecarRouteServer is the Incus seam of sidecar routing (ADR-0037 steps
// 3 to 5). The zone reconciler uses it when its ZoneMachineServer also
// implements it.
type SidecarRouteServer interface {
	// TenantSidecars lists the sidecar of every tenant of the install, by
	// tenant name.
	TenantSidecars(ctx context.Context) (map[string]TenantSidecar, error)
	// PushSidecarRoutes converges the proxy on one sidecar: the URL port
	// redirect, the unit, the certificates, then the Route Table. It writes
	// only what differs and returns the Route Table version the proxy reports
	// serving afterwards. Before the first install it returns a
	// *LegacyTailnetPublicationError when the legacy publication Caddy holds
	// the sidecar's :443.
	PushSidecarRoutes(ctx context.Context, sidecar TenantSidecar, routes SidecarRoutes) (served string, err error)
	// LegacyTailnetPublications lists the hostnames the deprecated sidecar
	// tailnet publication still serves on this sidecar.
	LegacyTailnetPublications(ctx context.Context, sidecar TenantSidecar) ([]string, error)
	// RemoveMachineCertificates deletes the pushed certificate directories of
	// hostnames from a Machine and refreshes its Caddy, which then drops
	// their site blocks.
	RemoveMachineCertificates(ctx context.Context, incusProject, name string, hostnames []string) error
}

// LegacyTailnetPublicationError refuses sidecar routing on a tenant whose
// sidecar still runs the deprecated tailnet publication Caddy: it binds
// :443 on every address, the port the proxy needs. Handlers map it to 409.
type LegacyTailnetPublicationError struct {
	Tenant    string
	Hostnames []string
}

func (e *LegacyTailnetPublicationError) Error() string {
	return fmt.Sprintf("tenant %q still has legacy sidecar tailnet publications (%s), which hold port 443 on the sidecar; remove them with sc tailnet unpublish before routing a project through the sidecar",
		e.Tenant, strings.Join(e.Hostnames, ", "))
}

// viaSidecar reports whether the Project's names resolve to the sidecar.
func (r ProjectRouting) viaSidecar() bool {
	return r == RoutingSidecar || r == RoutingSidecarOnly
}

// buildRouteTable renders one tenant's Route Table from its classified
// Machines (ADR-0037 decision 3). Only targets of sidecar-routed Projects
// on a Machine with a bridge IPv4 address enter it:
//   - the derived name, at the Machine's default port, marked Derived;
//   - a claimed name, at the claim's port or the default port;
//   - for a claimed name outside the Project Domain, `*.name` as well.
//
// A name that two targets produce keeps the claimed route over the implied
// wildcard, so one bad pair never fails the whole tenant in Seal.
func buildRouteTable(fleet []machineTargets) (sidecarroute.Table, error) {
	routes := map[string]sidecarroute.Route{}
	var implied []sidecarroute.Route
	for _, mt := range fleet {
		address, err := netip.ParseAddr(strings.TrimSpace(mt.machine.BridgeIPv4))
		if err != nil || !address.Is4() {
			continue
		}
		defaultPort := meta.Machine{DefaultPort: mt.machine.DefaultPort}.EffectiveDefaultPort()
		for _, t := range mt.targets {
			if !t.routing.viaSidecar() {
				continue
			}
			route := sidecarroute.Route{
				Name:    strings.ToLower(t.hostname),
				Machine: mt.machine.Name,
				Address: address.String(),
				Port:    defaultPort,
				Derived: t.derived,
			}
			if !t.derived && t.port != 0 {
				route.Port = t.port
			}
			routes[route.Name] = route
			if t.impliesWildcard() {
				wildcard := route
				wildcard.Name = "*." + route.Name
				implied = append(implied, wildcard)
			}
		}
	}
	for _, route := range implied {
		if _, claimed := routes[route.Name]; !claimed {
			routes[route.Name] = route
		}
	}
	table := sidecarroute.Table{Routes: make([]sidecarroute.Route, 0, len(routes))}
	for _, route := range routes {
		table.Routes = append(table.Routes, route)
	}
	if err := table.Seal(); err != nil {
		return sidecarroute.Table{}, err
	}
	return table, nil
}

// tenantSidecars looks the sidecars up when at least one Project routes
// through one. An install with no such Project never asks.
func (r *zoneReconciler) tenantSidecars(ctx context.Context, claims []ProjectDomainClaim) (map[string]TenantSidecar, error) {
	flipped := false
	for _, c := range claims {
		flipped = flipped || c.Routing.viaSidecar()
	}
	if !flipped {
		return nil, nil
	}
	if r.sidecars == nil {
		return nil, errors.New("sidecar routing is not available on this deployment")
	}
	sidecars, err := r.sidecars.TenantSidecars(ctx)
	if err != nil {
		return nil, fmt.Errorf("list tenant sidecars: %w", err)
	}
	return sidecars, nil
}

// reconcileSidecarRoutes pushes the Route Table and the certificates to the
// sidecar of every tenant with a sidecar-routed Project, once per tenant.
// A tenant whose last Project went back to machine routing is left alone:
// its proxy keeps the last table, and no name resolves to it any more.
//
// It returns the verified tenants: those whose proxy reported serving the
// version pushed in this pass. Only they may receive records or lose
// Machine certificates.
func (r *zoneReconciler) reconcileSidecarRoutes(ctx context.Context, fleet []machineTargets, claims []ProjectDomainClaim, explicit []MachineHostname, sidecars map[string]TenantSidecar, now time.Time) (map[string]bool, error) {
	verified := map[string]bool{}
	if r.sidecars == nil || sidecars == nil {
		return verified, nil
	}
	routed := map[string]ProjectDomainClaim{}
	tenants := map[string]struct{}{}
	for _, c := range claims {
		if c.Routing.viaSidecar() {
			routed[c.Tenant+"/"+c.Project] = c
			tenants[c.Tenant] = struct{}{}
		}
	}
	names := make([]string, 0, len(tenants))
	for name := range tenants {
		names = append(names, name)
	}
	sort.Strings(names)
	var errs []error
	for _, tenantName := range names {
		sidecar, ok := sidecars[tenantName]
		if !ok || sidecar.IPv4 == "" {
			errs = append(errs, fmt.Errorf("tenant %s: sidecar routing: no sidecar address", tenantName))
			continue
		}
		var machines []machineTargets
		for _, mt := range fleet {
			if mt.machine.Tenant == tenantName {
				machines = append(machines, mt)
			}
		}
		table, err := buildRouteTable(machines)
		if err != nil {
			errs = append(errs, fmt.Errorf("tenant %s: %w", tenantName, err))
			continue
		}
		certificates, err := r.sidecarCertificates(ctx, tenantName, routed, explicit, now)
		if err != nil {
			// The push deletes every certificate directory it was not handed,
			// so an incomplete set must not be pushed.
			errs = append(errs, fmt.Errorf("tenant %s: sidecar certificates: %w", tenantName, err))
			continue
		}
		served, err := r.sidecars.PushSidecarRoutes(ctx, sidecar, SidecarRoutes{Table: table, Certificates: certificates})
		switch {
		case err != nil:
			errs = append(errs, fmt.Errorf("tenant %s: push sidecar routes: %w", tenantName, err))
		case served != table.Version:
			errs = append(errs, fmt.Errorf("tenant %s: push sidecar routes: the proxy serves Route Table version %q, not %q", tenantName, served, table.Version))
		default:
			verified[tenantName] = true
		}
	}
	return verified, errors.Join(errs...)
}

// sidecarCertificates collects what the tenant's proxy serves: the Project
// Certificate of each sidecar-routed Project and the certificate of each
// claimed name outside its Project Domain. It reads the reservations, not
// the live fleet, so a stopped Machine's certificate stays on the sidecar.
// A certificate not issued yet is left out; the pass after its order
// finishes pushes it.
func (r *zoneReconciler) sidecarCertificates(ctx context.Context, tenantName string, routed map[string]ProjectDomainClaim, explicit []MachineHostname, now time.Time) ([]SidecarCertificate, error) {
	var hostnames []string
	for _, c := range routed {
		if c.Tenant == tenantName {
			hostnames = append(hostnames, c.Domain)
		}
	}
	for _, h := range explicit {
		c, ok := routed[h.Tenant+"/"+h.Project]
		if h.Tenant == tenantName && ok && !domain.CoveredByProjectCertificate(h.Hostname, c.Domain) {
			hostnames = append(hostnames, h.Hostname)
		}
	}
	sort.Strings(hostnames)
	var certificates []SidecarCertificate
	var errs []error
	for _, hostname := range hostnames {
		row, err := getMachineCertificate(ctx, r.db, hostname)
		if errors.Is(err, sql.ErrNoRows) {
			continue
		}
		if err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", hostname, err))
			continue
		}
		if !row.usable(r.directory, now) {
			continue
		}
		keyPEM, err := machineCertificateKeyPEM(ctx, r.db, row)
		if err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", hostname, err))
			continue
		}
		certificates = append(certificates, SidecarCertificate{Name: hostname, CertPEM: row.CertPEM, KeyPEM: keyPEM})
	}
	return certificates, errors.Join(errs...)
}

// retireMachineCertificate deletes a pushed certificate and key from a
// Machine of a sidecar-only Project (ADR-0037 step 5), the point of no
// return. It does so only when the tenant's sidecar was verified in this
// pass and recordName, the record that carries the name, was at the sidecar
// before this pass wrote anything. Until both hold the Machine keeps what
// it has: nothing is removed, and nothing is pushed either, so a transient
// sidecar failure does not hand keys back to Machines that had lost them.
//
// It reads before it writes, so a Machine that holds nothing costs two
// cached reads.
func (r *zoneReconciler) retireMachineCertificate(ctx context.Context, t zoneTarget, certificateName, recordName string) error {
	m := t.machine
	if !m.Running || r.sidecars == nil {
		return nil
	}
	if t.sidecarIPv4 == "" || r.observedA[recordName] != t.sidecarIPv4 {
		return nil
	}
	present := false
	for _, path := range []string{tenant.MachineTLSHostKeyPath(certificateName), tenant.MachineTLSHostCertPath(certificateName)} {
		_, err := r.readFile(ctx, m.IncusProject, m.Name, path)
		if err == nil {
			present = true
			break
		}
		if !errors.Is(err, ErrInstanceFileNotFound) {
			return fmt.Errorf("%s: read %s on %s: %w", t.hostname, path, m.key(), err)
		}
	}
	if !present {
		return nil
	}
	r.forgetMachineFiles(m.IncusProject, m.Name)
	if err := r.sidecars.RemoveMachineCertificates(ctx, m.IncusProject, m.Name, []string{certificateName}); err != nil {
		return fmt.Errorf("%s: remove certificate %s from %s: %w", t.hostname, certificateName, m.key(), err)
	}
	r.logf("INFO", "zone reconcile: %s: certificate %s removed from %s (sidecar-only routing)", t.hostname, certificateName, m.key())
	return nil
}

// projectRoutingCheck is the routing endpoint's pre-check: moving a Project
// to the sidecar is refused while its tenant's sidecar still serves legacy
// tailnet publications (coordinator decision 2). A deployment without the
// seam checks nothing.
func projectRoutingCheck(machines ZoneMachineServer) func(ctx context.Context, tenantName, project string, routing ProjectRouting) error {
	sidecars, ok := machines.(SidecarRouteServer)
	if !ok {
		return nil
	}
	return func(ctx context.Context, tenantName, _ string, routing ProjectRouting) error {
		if !routing.viaSidecar() {
			return nil
		}
		all, err := sidecars.TenantSidecars(ctx)
		if err != nil {
			return fmt.Errorf("list tenant sidecars: %w", err)
		}
		sidecar, found := all[tenantName]
		if !found {
			return fmt.Errorf("tenant %q has no sidecar", tenantName)
		}
		hostnames, err := sidecars.LegacyTailnetPublications(ctx, sidecar)
		if err != nil {
			return fmt.Errorf("check legacy tailnet publications of tenant %q: %w", tenantName, err)
		}
		if len(hostnames) > 0 {
			return &LegacyTailnetPublicationError{Tenant: tenantName, Hostnames: hostnames}
		}
		return nil
	}
}
