package authapp

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net/http"
	"slices"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// ProjectRouting is how a Project's public names reach its Machines
// (ADR-0037, coordinator decision 6). It lives on the Project Domain claim:
// a Project without a claim has no public names to route.
type ProjectRouting string

const (
	// RoutingMachine points DNS at each Machine, which holds its certificates.
	RoutingMachine ProjectRouting = "machine"
	// RoutingSidecar points DNS at the tenant sidecar; Machines still hold
	// certificates, so flipping back needs no new ones.
	RoutingSidecar ProjectRouting = "sidecar"
	// RoutingSidecarOnly is RoutingSidecar with no certificates on Machines.
	RoutingSidecarOnly ProjectRouting = "sidecar-only"
)

// ProjectRoutings lists the modes in the order the CLI prints them.
var ProjectRoutings = []ProjectRouting{RoutingMachine, RoutingSidecar, RoutingSidecarOnly}

// ParseProjectRouting accepts one of ProjectRoutings, case-insensitively.
func ParseProjectRouting(value string) (ProjectRouting, error) {
	value = strings.ToLower(strings.TrimSpace(value))
	for _, routing := range ProjectRoutings {
		if value == string(routing) {
			return routing, nil
		}
	}
	return "", fmt.Errorf("unknown routing %q: use machine, sidecar or sidecar-only", value)
}

// projectRoutingFromColumn reads the stored value. Only validated values are
// written, so anything else is a hand-edited row; it reads as the default.
func projectRoutingFromColumn(value string) ProjectRouting {
	routing, err := ParseProjectRouting(value)
	if err != nil {
		return RoutingMachine
	}
	return routing
}

// ProjectRoutingNoDomainError refuses a routing change on a Project without
// a Project Domain claim. Handlers map it to 409.
type ProjectRoutingNoDomainError struct{ Project string }

func (e *ProjectRoutingNoDomainError) Error() string {
	return fmt.Sprintf("project %q has no project domain; claim one with sc project set-domain before changing its routing", e.Project)
}

// ProjectRoutingStepError refuses a move between machine and sidecar-only
// that skips sidecar, in either direction. Handlers map it to 409.
type ProjectRoutingStepError struct {
	Project  string
	From, To ProjectRouting
}

func (e *ProjectRoutingStepError) Error() string {
	if e.To == RoutingMachine {
		return fmt.Sprintf("project %q routes sidecar-only and cannot move straight to machine: its machines hold no certificates; run `sc project routing %s sidecar` first and move to machine once the machines have their certificates again", e.Project, e.Project)
	}
	return fmt.Sprintf("project %q routes machine and cannot move straight to sidecar-only, which removes the certificates from its machines; run `sc project routing %s sidecar` first and move to sidecar-only once its names are served through the sidecar", e.Project, e.Project)
}

// checkProjectRoutingStep refuses a move between machine and sidecar-only:
// ADR-0037 steps 4 and 5 are separate moves, forwards and back. Forwards,
// the keys leave the Machines only behind a sidecar that serves the names.
// Back, the records return to the Machines only after sidecar routing gave
// them their certificates again.
func checkProjectRoutingStep(project string, from, to ProjectRouting) error {
	if (from == RoutingMachine && to == RoutingSidecarOnly) || (from == RoutingSidecarOnly && to == RoutingMachine) {
		return &ProjectRoutingStepError{Project: project, From: from, To: to}
	}
	return nil
}

// SetProjectRouting stores routing on the Project Domain claim of
// tenant/project and returns the value it replaced. It refuses a move
// between machine and sidecar-only with a *ProjectRoutingStepError.
func SetProjectRouting(ctx context.Context, db *sql.DB, tenantName, project string, routing ProjectRouting) (ProjectRouting, error) {
	if _, err := ParseProjectRouting(string(routing)); err != nil {
		return "", err
	}
	var previous ProjectRouting
	err := withReservationLock(ctx, db, "set project routing", false, func(ctx context.Context, conn *sql.Conn) error {
		var stored string
		err := conn.QueryRowContext(ctx, `SELECT routing FROM project_domain_claims WHERE tenant = ? AND project = ?`, strings.TrimSpace(tenantName), strings.TrimSpace(project)).Scan(&stored)
		if errors.Is(err, sql.ErrNoRows) {
			return &ProjectRoutingNoDomainError{Project: strings.TrimSpace(project)}
		}
		if err != nil {
			return fmt.Errorf("look up project routing: %w", err)
		}
		previous = projectRoutingFromColumn(stored)
		if err := checkProjectRoutingStep(strings.TrimSpace(project), previous, routing); err != nil {
			return err
		}
		if _, err := conn.ExecContext(ctx, `UPDATE project_domain_claims SET routing = ? WHERE tenant = ? AND project = ?`, string(routing), strings.TrimSpace(tenantName), strings.TrimSpace(project)); err != nil {
			return fmt.Errorf("set project routing: %w", err)
		}
		return nil
	})
	if err != nil {
		return "", err
	}
	return previous, nil
}

// ProjectRoutingRequest is the body of PUT /api/projects/{name}/routing.
type ProjectRoutingRequest struct {
	Routing string `json:"routing"`
}

// ProjectRoutingResult is the body of the routing endpoints' successes.
type ProjectRoutingResult struct {
	Tenant  string `json:"tenant"`
	Project string `json:"project"`
	// Domain is the Project Domain; "" means the Project has none and routes
	// nothing, and Routing then reads as the default.
	Domain  string         `json:"domain,omitempty"`
	Routing ProjectRouting `json:"routing"`
	// Previous is the routing a PUT replaced.
	Previous ProjectRouting `json:"previous,omitempty"`
	Changed  bool           `json:"changed,omitempty"`
	// RenderedProjects lists the Projects of the tenant whose profiles a
	// PUT re-rendered to filter their Machine NICs.
	RenderedProjects []string `json:"rendered_projects,omitempty"`
	// Held lists the names whose records the last reconcile pass left where
	// they were: at the sidecar under machine routing, at their Machine
	// under sidecar routing. Only GET reports it: a PUT answers before a
	// pass has run under the new routing.
	Held []ProjectRoutingHold `json:"held,omitempty"`
}

// Where the record of a held name is (ProjectRoutingHold.Place).
const (
	// RoutingHoldAtSidecar: the record still points at the tenant sidecar,
	// which serves the name.
	RoutingHoldAtSidecar = "sidecar"
	// RoutingHoldUnknown: the pass could not tell where the record points
	// and the sidecar was handed the name, so the record was not moved.
	RoutingHoldUnknown = "unknown"
	// RoutingHoldNoRecord: the name has no record yet.
	RoutingHoldNoRecord = "none"
	// RoutingHoldAtMachine: the record still points at the Machine, which
	// serves the name, under a Project that routes through the sidecar.
	RoutingHoldAtMachine = "machine"
)

// Why a name is held (ProjectRoutingHold.Reason).
const (
	RoutingHoldNotIssued    = "certificate-not-issued"
	RoutingHoldNotInstalled = "certificate-not-installed"
	RoutingHoldUnreadable   = "machine-unreadable"
	// RoutingHoldNoMarker does not end by itself: a Machine without a
	// per-name Caddy Setup Marker is never pushed a certificate.
	RoutingHoldNoMarker = "no-setup-marker"
	// RoutingHoldForwarderMissing: the Machine's forwarder was not seen
	// active, so the sidecar's proxy could not reach the Machine.
	RoutingHoldForwarderMissing = "forwarder-missing"
	// RoutingHoldSidecarNotServing: the Project routes through the sidecar,
	// the name has no record, and the pass did not see the tenant sidecar
	// serve, so no record points there yet.
	RoutingHoldSidecarNotServing = "sidecar-not-serving"
)

// ProjectRoutingHold is one public name whose record waits where it is
// (ADR-0037): under machine routing until its Machine holds the certificate
// for it, the way back, and under sidecar routing until its Machine's
// forwarder was seen active.
type ProjectRoutingHold struct {
	Name    string `json:"name"`
	Machine string `json:"machine"`
	Place   string `json:"place"`
	Reason  string `json:"reason"`
	// Detail is Reason as a sentence for a person.
	Detail string `json:"detail"`
}

// placeText says where the held record is.
func (h ProjectRoutingHold) placeText() string {
	switch h.Place {
	case RoutingHoldAtSidecar:
		return "the record stays at the sidecar"
	case RoutingHoldUnknown:
		return "the record is not moved, where it points is not known"
	case RoutingHoldAtMachine:
		return "the record stays at the Machine"
	}
	return "no record is written yet"
}

// String is the hold as one line of `sc project routing`.
func (h ProjectRoutingHold) String() string {
	return fmt.Sprintf("%s: %s: %s", h.Name, h.placeText(), h.Detail)
}

func (h handler) projectRoutingGet(w http.ResponseWriter, r *http.Request, user User, project string) {
	tenantName, err := h.requestTenant(r, user)
	if err != nil {
		writeAPIError(w, http.StatusForbidden, err)
		return
	}
	claim, found, err := GetProjectDomainClaim(r.Context(), h.db, tenantName, project)
	if err != nil {
		writeAPIError(w, http.StatusInternalServerError, err)
		return
	}
	result := ProjectRoutingResult{Tenant: tenantName, Project: project, Routing: RoutingMachine}
	if found {
		result.Domain, result.Routing = claim.Domain, claim.Routing
	}
	if h.routingHolds != nil {
		result.Held = h.routingHolds(tenantName, project)
	}
	writeJSON(w, http.StatusOK, result)
}

func (h handler) projectRoutingSet(w http.ResponseWriter, r *http.Request, user User, project string) {
	tenantName, err := h.requestTenant(r, user)
	if err != nil {
		writeAPIError(w, http.StatusForbidden, err)
		return
	}
	var request ProjectRoutingRequest
	if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
		writeAPIError(w, http.StatusBadRequest, errors.New("invalid request body"))
		return
	}
	routing, err := ParseProjectRouting(request.Routing)
	if err != nil {
		writeAPIError(w, http.StatusBadRequest, err)
		return
	}
	rendered, err := h.checkProjectRouting(r.Context(), tenantName, project, routing)
	if len(rendered) > 0 {
		outcome := ""
		if err != nil {
			outcome = " and then refused the request: " + err.Error()
		}
		log.Printf("auth-app: %s routing of project %s/%s re-rendered the profiles of %s to filter their Machine NICs%s", routing, tenantName, project, strings.Join(rendered, ", "), outcome)
	}
	if err != nil {
		var noDomain *ProjectRoutingNoDomainError
		var legacy *LegacyTailnetPublicationError
		var step *ProjectRoutingStepError
		var unfiltered *tenant.UnfilteredMachineNICsError
		status, note := http.StatusBadGateway, "the request started to re-render the profiles of %s before it failed, so some of them are rewritten"
		if errors.As(err, &noDomain) || errors.As(err, &legacy) || errors.As(err, &step) || errors.As(err, &unfiltered) {
			status, note = http.StatusConflict, "the request re-rendered the profiles of %s before it was refused"
		}
		refusal := projectRoutingRefusal{Error: err.Error(), RenderedProjects: rendered}
		if len(rendered) > 0 {
			refusal.Error += ". Note: " + fmt.Sprintf(note, strings.Join(rendered, ", "))
		}
		writeJSON(w, status, refusal)
		return
	}
	previous, err := SetProjectRouting(r.Context(), h.db, tenantName, project, routing)
	if err != nil {
		var noDomain *ProjectRoutingNoDomainError
		var step *ProjectRoutingStepError
		if errors.As(err, &noDomain) || errors.As(err, &step) {
			writeAPIError(w, http.StatusConflict, err)
			return
		}
		writeAPIError(w, http.StatusInternalServerError, err)
		return
	}
	claim, _, err := GetProjectDomainClaim(r.Context(), h.db, tenantName, project)
	if err != nil {
		writeAPIError(w, http.StatusInternalServerError, err)
		return
	}
	result := ProjectRoutingResult{Tenant: tenantName, Project: project, Domain: claim.Domain, Routing: routing, Previous: previous, Changed: previous != routing, RenderedProjects: rendered}
	if result.Changed && h.routingChanged != nil {
		h.routingChanged(r.Context(), tenantName, project)
	}
	writeJSON(w, http.StatusOK, result)
}

// checkProjectRouting runs what sidecar routing needs before it is stored
// on an existing claim. A move from machine routing must not skip sidecar
// (checkProjectRoutingStep); the rest is sidecarRoutingGate.admit. It
// returns the Projects whose profiles it re-rendered, also beside an error.
func (h handler) checkProjectRouting(ctx context.Context, tenantName, project string, routing ProjectRouting) ([]string, error) {
	gate := h.sidecarGate()
	if !gate.enabled() || !routing.viaSidecar() {
		return nil, nil
	}
	claim, found, err := GetProjectDomainClaim(ctx, h.db, tenantName, project)
	if err != nil {
		return nil, err
	}
	if !found {
		return nil, &ProjectRoutingNoDomainError{Project: project}
	}
	leavingMachine := !claim.Routing.viaSidecar()
	if leavingMachine {
		if err := checkProjectRoutingStep(project, claim.Routing, routing); err != nil {
			return nil, err
		}
	}
	return gate.admit(ctx, tenantName, project, routing, leavingMachine)
}

func (h handler) sidecarGate() sidecarRoutingGate {
	return sidecarRoutingGate{db: h.db, check: h.routingCheck, members: h.tenantMembers, prefix: h.admin.IncusProjectPrefix}
}

// sidecarRoutingGate is what sidecar routing needs before a Project Domain
// claim may route through the sidecar: a move of an existing claim
// (checkProjectRouting) and a fresh claim (newClaimRouting) pass the same
// gate.
type sidecarRoutingGate struct {
	db *sql.DB
	// check is the deployment's pre-check (projectRoutingCheck); nil skips it.
	check   func(ctx context.Context, tenant, project string, routing ProjectRouting) error
	members TenantMembershipManager
	prefix  string
}

// enabled reports whether the deployment can check anything. One that
// cannot has no sidecar routing to protect either.
func (g sidecarRoutingGate) enabled() bool {
	return g.check != nil || g.members != nil
}

// admit runs the gate for routing, which goes through the sidecar. A
// Project that leaves machine routing, or starts outside it, first passes
// the deployment's pre-check. Then every Machine NIC on the tenant's bridge
// must carry the filters (ADR-0037 decision 7). The bridge is shared by
// every Project of the tenant, so the plain-HTTP leg from the sidecar to a
// Machine is only as safe as the least filtered of them. It returns the
// Projects whose profiles it re-rendered, also beside an error.
func (g sidecarRoutingGate) admit(ctx context.Context, tenantName, project string, routing ProjectRouting, leavingMachine bool) ([]string, error) {
	if leavingMachine && g.check != nil {
		if err := g.check(ctx, tenantName, project, routing); err != nil {
			return nil, err
		}
	}
	if g.members == nil {
		return nil, nil
	}
	filters, err := g.members.EnsureMachineNICFiltersV2(ctx, g.prefix, tenantName)
	if err != nil {
		return filters.Rendered, fmt.Errorf("filter the Machine NICs of tenant %s before project %q routes through the sidecar: %w", tenantName, project, err)
	}
	var unfiltered *tenant.UnfilteredMachineNICsError
	if !errors.As(filters.Err(), &unfiltered) {
		return filters.Rendered, nil
	}
	claims, err := ListProjectDomainClaims(ctx, g.db)
	if err != nil {
		return filters.Rendered, errors.Join(unfiltered, fmt.Errorf("read which projects of tenant %s route through the sidecar: %w", tenantName, err))
	}
	for _, claim := range claims {
		if claim.Tenant == tenantName && claim.Routing.viaSidecar() {
			unfiltered.Exposed = append(unfiltered.Exposed, claim.Project)
		}
	}
	slices.Sort(unfiltered.Exposed)
	return filters.Rendered, unfiltered
}

// defaultNewClaimRouting is the routing a fresh Project Domain claim starts
// on when the install names none (#376).
const defaultNewClaimRouting = RoutingSidecarOnly

// ParseDefaultProjectRouting reads --default-project-routing: one of
// ProjectRoutings, or empty for sidecar-only. It is the one place the empty
// value is resolved.
func ParseDefaultProjectRouting(value string) (ProjectRouting, error) {
	if strings.TrimSpace(value) == "" {
		return defaultNewClaimRouting, nil
	}
	return ParseProjectRouting(value)
}

// TenantHasNoSidecarError refuses sidecar routing for a tenant without a
// sidecar.
type TenantHasNoSidecarError struct{ Tenant string }

func (e *TenantHasNoSidecarError) Error() string {
	return fmt.Sprintf("tenant %q has no sidecar", e.Tenant)
}

// sidecarRoutingRefused reports whether err is the gate's answer that the
// tenant cannot route through its sidecar now, as opposed to a failure to
// find out.
func sidecarRoutingRefused(err error) bool {
	var legacy *LegacyTailnetPublicationError
	var unfiltered *tenant.UnfilteredMachineNICsError
	var noSidecar *TenantHasNoSidecarError
	return errors.As(err, &legacy) || errors.As(err, &unfiltered) || errors.As(err, &noSidecar)
}

// NewClaimRoutingError is a sidecar check that failed before a fresh claim
// was stored, so nothing was stored. Handlers map it to 502.
type NewClaimRoutingError struct {
	Project string
	Err     error
}

func (e *NewClaimRoutingError) Error() string {
	return fmt.Sprintf("project %q: could not check whether its sidecar can take the new project domain, so nothing was claimed: %v", e.Project, e.Err)
}

func (e *NewClaimRoutingError) Unwrap() error { return e.Err }

// newClaimRouting decides the routing of a fresh Project Domain claim
// (#376): the install's default, unless that goes through the sidecar and
// the gate refuses it. Serve builds one and hands it to the handler and to
// the Default Project Domain backfill.
type newClaimRouting struct {
	// routing is the install's default (ServePlan.DefaultProjectRouting).
	// The zero value routes nothing through the sidecar: every claim starts
	// on machine routing.
	routing ProjectRouting
	gate    sidecarRoutingGate
	// logf writes to the Auth App's service log; nil drops the lines.
	logf func(level, format string, args ...any)
}

func (n newClaimRouting) log(level, format string, args ...any) {
	if n.logf != nil {
		n.logf(level, format, args...)
	}
}

// claim is ClaimProjectDomain with the routing decided only for a claim
// that will be inserted. The validation and the conflict scan run first as
// a dry run, so a refused request never reaches the sidecar or re-renders a
// profile. A replace keeps the stored routing and runs no gate. note says
// why a fresh claim starts elsewhere than the install default.
func (n newClaimRouting) claim(ctx context.Context, db *sql.DB, req ClaimProjectDomainRequest) (claim ProjectDomainClaim, previous *ProjectDomainClaim, note string, err error) {
	if req.DryRun {
		claim, previous, err = ClaimProjectDomain(ctx, db, req)
		return claim, previous, "", err
	}
	probe := req
	probe.DryRun = true
	claim, previous, err = ClaimProjectDomain(ctx, db, probe)
	if err != nil {
		return claim, previous, "", err
	}
	// A replace ignores the value. Should the held claim be released before
	// the insert, machine is the start that needs no gate.
	req.Routing = RoutingMachine
	if previous == nil {
		if req.Routing, note, err = n.pick(ctx, req.Tenant, req.Project); err != nil {
			return ProjectDomainClaim{}, nil, "", err
		}
	}
	claim, previous, err = ClaimProjectDomain(ctx, db, req)
	if err == nil && previous == nil && claim.Routing != req.Routing {
		note = n.hostnamesNote(ctx, db, claim)
	}
	return claim, previous, note, err
}

// hostnamesNote explains a fresh claim ClaimProjectDomain stored on machine
// because the Project's explicit hostnames already resolve to its Machines.
func (n newClaimRouting) hostnamesNote(ctx context.Context, db *sql.DB, claim ProjectDomainClaim) string {
	var names []string
	if hostnames, err := listMachineHostnames(ctx, db); err == nil {
		names = machineServedHostnames(hostnames, claim.Tenant, claim.Project)
	}
	note := fmt.Sprintf("project %s starts on %s routing instead of %s: its hostnames (%s) resolve to its machines, and a new claim does not move them; to route the project through the sidecar, run `sc project routing %s sidecar`, then `sc project routing %s sidecar-only`", claim.Project, claim.Routing, n.routing, strings.Join(names, ", "), claim.Project, claim.Project)
	n.log("WARN", "auth-app: %s/%s: %s", claim.Tenant, claim.Project, note)
	return note
}

// pick returns the routing for a fresh claim of tenant/project and a note
// when it falls back to machine routing. A refusal (a legacy tailnet
// publication, an unfiltered Machine NIC, no sidecar) falls back: claiming a
// domain must not fail on an unrelated deprecated feature. A failure to
// check is returned as a *NewClaimRoutingError.
func (n newClaimRouting) pick(ctx context.Context, tenantName, project string) (ProjectRouting, string, error) {
	if !n.routing.viaSidecar() {
		return RoutingMachine, "", nil
	}
	var err error
	if n.gate.check == nil {
		err = errors.New("this Auth App cannot check the tenant sidecar")
	} else {
		var rendered []string
		rendered, err = n.gate.admit(ctx, tenantName, project, n.routing, true)
		if len(rendered) > 0 {
			n.log("INFO", "auth-app: the project domain claim of %s/%s re-rendered the profiles of %s to filter their Machine NICs", tenantName, project, strings.Join(rendered, ", "))
		}
		if err == nil {
			return n.routing, "", nil
		}
		if !sidecarRoutingRefused(err) {
			return "", "", &NewClaimRoutingError{Project: project, Err: err}
		}
	}
	note := fmt.Sprintf("project %s starts on machine routing instead of %s: %v; once that is fixed, run `sc project routing %s sidecar`", project, n.routing, err, project)
	if n.routing == RoutingSidecarOnly {
		note += fmt.Sprintf(" and then `sc project routing %s sidecar-only`", project)
	}
	n.log("WARN", "auth-app: %s/%s: %s", tenantName, project, note)
	return RoutingMachine, note, nil
}

// projectRoutingRefusal is the body of a refused PUT. RenderedProjects
// lists the Projects whose profiles the request re-rendered before it was
// refused.
type projectRoutingRefusal struct {
	Error            string   `json:"error"`
	RenderedProjects []string `json:"rendered_projects,omitempty"`
}
