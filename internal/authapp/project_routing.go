package authapp

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strings"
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

// SetProjectRouting stores routing on the Project Domain claim of
// tenant/project and returns the value it replaced.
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
	if err := h.checkProjectRouting(r.Context(), tenantName, project, routing); err != nil {
		var noDomain *ProjectRoutingNoDomainError
		var legacy *LegacyTailnetPublicationError
		if errors.As(err, &noDomain) || errors.As(err, &legacy) {
			writeAPIError(w, http.StatusConflict, err)
			return
		}
		writeAPIError(w, http.StatusBadGateway, err)
		return
	}
	previous, err := SetProjectRouting(r.Context(), h.db, tenantName, project, routing)
	if err != nil {
		var noDomain *ProjectRoutingNoDomainError
		if errors.As(err, &noDomain) {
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
	result := ProjectRoutingResult{Tenant: tenantName, Project: project, Domain: claim.Domain, Routing: routing, Previous: previous, Changed: previous != routing}
	if result.Changed && h.routingChanged != nil {
		h.routingChanged(r.Context(), tenantName, project)
	}
	writeJSON(w, http.StatusOK, result)
}

// checkProjectRouting runs the deployment's pre-check when a Project leaves
// machine routing. A Project already routed through the sidecar has passed
// it, so moving between sidecar and sidecar-only asks nothing.
func (h handler) checkProjectRouting(ctx context.Context, tenantName, project string, routing ProjectRouting) error {
	if h.routingCheck == nil || !routing.viaSidecar() {
		return nil
	}
	claim, found, err := GetProjectDomainClaim(ctx, h.db, tenantName, project)
	if err != nil {
		return err
	}
	if !found {
		return &ProjectRoutingNoDomainError{Project: project}
	}
	if claim.Routing.viaSidecar() {
		return nil
	}
	return h.routingCheck(ctx, tenantName, project, routing)
}
