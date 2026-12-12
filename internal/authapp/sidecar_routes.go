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
	// Retain names certificates the proxy needs and the Auth App cannot hand
	// over now: the row is expired, was reset for another ACME directory, or
	// is gone. The push leaves what the sidecar holds for them in place
	// until a usable certificate replaces it.
	Retain []string
	// Withdraw marks the push that follows a tenant's last sidecar-routed
	// Project, with an empty table and no certificates: it clears a proxy
	// that is installed and installs nothing on a sidecar without one.
	Withdraw bool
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
	// MachineForwarder reports whether the forwarder unit is active on a
	// running Machine. With setup, a Machine whose forwarder is not active
	// first runs the platform payload's forwarder-setup, when it has one.
	MachineForwarder(ctx context.Context, incusProject, name string, setup bool) (active bool, err error)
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
// Machines (ADR-0037 decision 3). A target on a Machine with a bridge IPv4
// address enters it when its Project routes through the sidecar, or when a
// record that carries its name may still send a client to the sidecar
// (recordPlace.sidecarAsked): a Project that rolled back keeps its routes
// until its records were read elsewhere for zoneRecordSettle.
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
			if !t.routing.viaSidecar() && !t.record.sidecarAsked() {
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

// sidecarRoutePush is what is recorded about the last table handed to one
// tenant's sidecar: its certificate names (sidecarCertificateNames), sorted
// and one per line. A name's records move to the sidecar only after a push
// that listed the name, and the name leaves the list only after its records
// were read elsewhere. A name that is not listed is therefore not at the
// sidecar. A row written before names were recorded holds
// sidecarRoutePushLegacyNames, which says nothing about any name.
type sidecarRoutePush struct {
	names string
}

// sidecarRoutePushLegacyNames stands for "not recorded" in
// sidecar_route_pushes.names. It is no hostname, so it cannot be mistaken
// for a list, and an empty list stays what it is: no name.
const sidecarRoutePushLegacyNames = "*"

// migrateSidecarRoutePushNames rewrites the empty names of rows written
// while "not recorded" was stored as "". A push with no name is never
// recorded (clearSidecarRoutes), so every empty value is such a row.
func migrateSidecarRoutePushNames(ctx context.Context, db *sql.DB) error {
	_, err := db.ExecContext(ctx, `UPDATE sidecar_route_pushes SET names = ? WHERE names = ''`, sidecarRoutePushLegacyNames)
	return err
}

// mayServe reports whether the sidecar may still serve the name.
func (p sidecarRoutePush) mayServe(name string) bool {
	if p.names == sidecarRoutePushLegacyNames {
		return true
	}
	for _, listed := range strings.Split(p.names, "\n") {
		if listed == name {
			return true
		}
	}
	return false
}

// listSidecarRoutePushes lists, by tenant, the pushes to sidecars that were
// handed a Route Table and have not been cleared since.
func listSidecarRoutePushes(ctx context.Context, db *sql.DB) (map[string]sidecarRoutePush, error) {
	rows, err := db.QueryContext(ctx, `SELECT tenant, names FROM sidecar_route_pushes`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	pushes := map[string]sidecarRoutePush{}
	for rows.Next() {
		var name string
		var push sidecarRoutePush
		if err := rows.Scan(&name, &push.names); err != nil {
			return nil, err
		}
		pushes[name] = push
	}
	return pushes, rows.Err()
}

func recordSidecarRoutePush(ctx context.Context, db *sql.DB, tenantName string, push sidecarRoutePush, now time.Time) error {
	_, err := db.ExecContext(ctx, `INSERT INTO sidecar_route_pushes (tenant, names, created_at) VALUES (?, ?, ?)
ON CONFLICT(tenant) DO UPDATE SET names = excluded.names`, tenantName, push.names, now.UTC().Format(time.RFC3339))
	return err
}

func forgetSidecarRouteTenant(ctx context.Context, db *sql.DB, tenantName string) error {
	_, err := db.ExecContext(ctx, `DELETE FROM sidecar_route_pushes WHERE tenant = ?`, tenantName)
	return err
}

// tenantSidecars looks the sidecars up when at least one Project routes
// through one, or a sidecar still holds a table to clear. An install that
// never routed a Project through a sidecar never asks.
func (r *zoneReconciler) tenantSidecars(ctx context.Context, claims []ProjectDomainClaim, pushedTenants map[string]sidecarRoutePush) (map[string]TenantSidecar, error) {
	flipped := len(pushedTenants) > 0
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
// sidecar of every tenant that has a name there, once per tenant.
// pushedTenants are the tenants a table was pushed to before. A name is
// there while its Project routes through the sidecar and, after a rollback,
// until its records were read elsewhere for zoneRecordSettle
// (sidecarCertificateNames): the pass that moves the records back still
// pushes the routes and certificates behind them, and so do the passes of
// the time a resolver may keep the old answer. A pushed tenant with no name left gets an empty table and no
// certificates, and is forgotten once that push is verified.
//
// It returns the verified tenants: those whose proxy reported serving the
// version pushed in this pass. Only they may receive records or lose
// Machine certificates.
func (r *zoneReconciler) reconcileSidecarRoutes(ctx context.Context, fleet []machineTargets, claims []ProjectDomainClaim, explicit []MachineHostname, sidecars map[string]TenantSidecar, pushedTenants map[string]sidecarRoutePush, now time.Time) (map[string]bool, error) {
	verified := map[string]bool{}
	if r.sidecars == nil {
		return verified, nil
	}
	routed := map[string]bool{}
	tenants := map[string]struct{}{}
	for name := range pushedTenants {
		tenants[name] = struct{}{}
	}
	for _, c := range claims {
		if c.Routing.viaSidecar() {
			routed[c.Tenant] = true
			tenants[c.Tenant] = struct{}{}
		}
	}
	names := make([]string, 0, len(tenants))
	for name := range tenants {
		names = append(names, name)
	}
	sort.Strings(names)
	if sidecars == nil {
		// The lookup failed, so every place is unknown. The names are asked
		// about all the same: a place that no pass asks about loses its
		// clock (wakeForSettling), and its wait would start again.
		for _, tenantName := range names {
			r.sidecarCertificateNames(tenantName, "", claims, explicit, func(string) bool { return false })
		}
		return verified, nil
	}
	var errs []error
	for _, tenantName := range names {
		sidecar, ok := sidecars[tenantName]
		if !ok || sidecar.IPv4 == "" {
			if routed[tenantName] {
				errs = append(errs, fmt.Errorf("tenant %s: sidecar routing: no sidecar address", tenantName))
			} else if err := forgetSidecarRouteTenant(ctx, r.db, tenantName); err != nil {
				// A tenant that no longer has a sidecar has nothing to clear.
				errs = append(errs, fmt.Errorf("tenant %s: clear sidecar routes: %w", tenantName, err))
			}
			continue
		}
		pushed, wasPushed := pushedTenants[tenantName]
		mayServe := func(name string) bool { return wasPushed && pushed.mayServe(name) }
		hostnames, unreadZone := r.sidecarCertificateNames(tenantName, sidecar.IPv4, claims, explicit, mayServe)
		if unreadZone != "" {
			// The push would drop every name it does not list.
			errs = append(errs, fmt.Errorf("tenant %s: sidecar routes not pushed: zone %s was not read, so the names still resolving to the sidecar are not known", tenantName, unreadZone))
			continue
		}
		if len(hostnames) == 0 {
			if err := r.clearSidecarRoutes(ctx, sidecar); err != nil {
				errs = append(errs, fmt.Errorf("tenant %s: clear sidecar routes: %w", tenantName, err))
			}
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
		certificates, retain, err := r.sidecarCertificates(ctx, hostnames, now)
		if err != nil {
			// The push deletes every certificate directory it was neither
			// handed nor told to retain, so an incomplete set must not be
			// pushed.
			errs = append(errs, fmt.Errorf("tenant %s: sidecar certificates: %w", tenantName, err))
			continue
		}
		if push := (sidecarRoutePush{names: strings.Join(hostnames, "\n")}); !wasPushed || push != pushed {
			// Recorded before the push: a push that fails half-way has
			// already left files to clear, and the records follow a push that
			// is verified.
			if err := recordSidecarRoutePush(ctx, r.db, tenantName, push, now); err != nil {
				errs = append(errs, fmt.Errorf("tenant %s: record sidecar push: %w", tenantName, err))
				continue
			}
		}
		served, err := r.sidecars.PushSidecarRoutes(ctx, sidecar, SidecarRoutes{Table: table, Certificates: certificates, Retain: retain})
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

// clearSidecarRoutes empties the proxy of a tenant with no name at its
// sidecar any more and forgets the tenant once the proxy serves the empty
// table.
func (r *zoneReconciler) clearSidecarRoutes(ctx context.Context, sidecar TenantSidecar) error {
	table := sidecarroute.Table{}
	if err := table.Seal(); err != nil {
		return err
	}
	served, err := r.sidecars.PushSidecarRoutes(ctx, sidecar, SidecarRoutes{Table: table, Withdraw: true})
	if err != nil {
		return err
	}
	if served != table.Version {
		return fmt.Errorf("the proxy serves Route Table version %q, not the empty %q", served, table.Version)
	}
	r.logf("INFO", "zone reconcile: tenant %s: no name resolves to the sidecar any more; its Route Table and certificates were cleared", sidecar.Tenant)
	return forgetSidecarRouteTenant(ctx, r.db, sidecar.Tenant)
}

// sidecarCertificateNames lists the certificate rows one tenant's proxy
// serves: the Project Certificate of each Project with names at the
// sidecar and each claimed name outside its Project Domain. A Project's
// names are at the sidecar while it routes through it, and after it stopped
// until its `*.<domain>` record was read elsewhere for zoneRecordSettle. A
// claimed name outside the domain follows its own records, the name and
// `*.name`, and has left the sidecar when both were read elsewhere for that
// long. It reads
// the reservations, not the live fleet, so a stopped Machine's certificate
// stays on the sidecar.
//
// unreadZone names a zone whose read failed and that holds a record of a
// Project that does not route through the sidecar, for a name the sidecar
// mayServe: whether that name has left the sidecar is not known, and the
// tenant must not be pushed. A name the sidecar was never handed is not
// there, read or not. The names after it are still asked about: a place
// that no pass asks about loses its clock (wakeForSettling).
func (r *zoneReconciler) sidecarCertificateNames(tenantName, sidecarIPv4 string, claims []ProjectDomainClaim, explicit []MachineHostname, mayServe func(name string) bool) (hostnames []string, unreadZone string) {
	routed := map[string]bool{}
	domains := map[string]string{}
	for _, c := range claims {
		if c.Tenant != tenantName {
			continue
		}
		// A name inside the Project Domain has no certificate of its own: it
		// is at the sidecar exactly when the Project Certificate is.
		domains[c.Project] = c.Domain
		// Read while the Project routes through the sidecar too: the clock
		// of the wildcard then runs from the pass that first read it there,
		// not from the rollback.
		place := r.recordPlace([]string{"*." + c.Domain}, c.Zone, sidecarIPv4, mayServe(c.Domain))
		if c.Routing.viaSidecar() {
			routed[c.Project] = true
		} else {
			switch place {
			case recordUnknown:
				if mayServe(c.Domain) && unreadZone == "" {
					unreadZone = c.Zone
				}
				continue
			case recordElsewhere, recordAbsent:
				continue
			}
		}
		hostnames = append(hostnames, c.Domain)
	}
	for _, h := range explicit {
		if h.Tenant != tenantName {
			continue
		}
		if d, ok := domains[h.Project]; ok && domain.CoveredByProjectCertificate(h.Hostname, d) {
			continue
		}
		if !routed[h.Project] {
			switch r.recordPlace(claimedRecordNames(h.Hostname), h.Zone, sidecarIPv4, mayServe(h.Hostname)) {
			case recordUnknown:
				if mayServe(h.Hostname) && unreadZone == "" {
					unreadZone = h.Zone
				}
				continue
			case recordElsewhere, recordAbsent:
				continue
			}
		}
		hostnames = append(hostnames, h.Hostname)
	}
	if unreadZone != "" {
		return nil, unreadZone
	}
	sort.Strings(hostnames)
	return hostnames, ""
}

// sidecarCertificates reads the certificates of hostnames. A name without
// a usable certificate (not issued yet, expired, reset for another ACME
// directory) is returned in retain: the sidecar keeps what it holds for the
// name, and the pass after its order finishes pushes the replacement.
func (r *zoneReconciler) sidecarCertificates(ctx context.Context, hostnames []string, now time.Time) (certificates []SidecarCertificate, retain []string, err error) {
	var errs []error
	for _, hostname := range hostnames {
		row, err := getMachineCertificate(ctx, r.db, hostname)
		if errors.Is(err, sql.ErrNoRows) {
			retain = append(retain, hostname)
			continue
		}
		if err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", hostname, err))
			continue
		}
		if !row.usable(r.directory, now) {
			retain = append(retain, hostname)
			continue
		}
		keyPEM, err := machineCertificateKeyPEM(ctx, r.db, row)
		if err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", hostname, err))
			continue
		}
		certificates = append(certificates, SidecarCertificate{Name: hostname, CertPEM: row.CertPEM, KeyPEM: keyPEM})
	}
	return certificates, retain, errors.Join(errs...)
}

// retireMachineCertificate deletes a pushed certificate and key from a
// Machine of a sidecar-only Project (ADR-0037 step 5), the point of no
// return, for a target that retiresMachineCertificate. It does so only when
// the tenant's sidecar was verified in this pass and every record that
// carries the name was read at the sidecar for zoneRecordSettle: before
// that a resolver may still send a client to the Machine.
// With the record at the sidecar and the sidecar unverified, or the record's
// place unknown, the Machine keeps what it has: nothing is removed, and
// nothing is pushed either, so a transient sidecar or zone failure does not
// hand keys back to Machines that had lost them.
//
// It reads before it writes, so a Machine that holds nothing costs two
// cached reads.
func (r *zoneReconciler) retireMachineCertificate(ctx context.Context, t zoneTarget, certificateName string) error {
	m := t.machine
	if !m.Running || r.sidecars == nil {
		return nil
	}
	if t.sidecarIPv4 == "" || t.record != recordAtSidecar {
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
