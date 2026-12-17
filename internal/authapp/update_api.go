package authapp

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"

	"github.com/blang/semver/v4"
)

type UpdateRequest struct {
	Version    string `json:"version"`
	AllTenants bool   `json:"allTenants"`
}

type UpdateComponent struct {
	Kind     string `json:"kind"`
	Project  string `json:"project"`
	Instance string `json:"instance"`
	Version  string `json:"version"`
	State    string `json:"state"`
}

type UpdateJob struct {
	ID         string `json:"id"`
	Version    string `json:"version"`
	AllTenants bool   `json:"allTenants"`
	State      string `json:"state"`
	Progress   string `json:"progress,omitempty"`
	Error      string `json:"error,omitempty"`
	Warning    string `json:"warning,omitempty"`
}

type UpdateStatus struct {
	Latest     string            `json:"latest"`
	Components []UpdateComponent `json:"components"`
	Job        *UpdateJob        `json:"job,omitempty"`
}

type DeploymentUpdates interface {
	Check(context.Context) (UpdateStatus, error)
	Status() (*UpdateJob, error)
	Start(UpdateRequest) (UpdateJob, error)
}

var ErrUpdateActive = errors.New("a deployment update is already active")

func ValidUpdateVersion(tag string) bool {
	v, err := semver.Parse(strings.TrimPrefix(tag, "v"))
	return err == nil && len(v.Pre) == 0 && len(v.Build) == 0 && "v"+v.String() == tag
}

func (h handler) deploymentUpdateAPI(w http.ResponseWriter, r *http.Request) {
	if _, code, err := h.requireAdminBearer(r); err != nil {
		writeAPIError(w, code, err)
		return
	}
	w.Header().Set("Cache-Control", "no-store")
	if h.updates == nil {
		writeAPIError(w, http.StatusServiceUnavailable, errors.New("deployment updates are unavailable on this Auth App"))
		return
	}
	if r.URL.Path == "/api/admin/update/status" {
		if r.Method != http.MethodGet {
			w.WriteHeader(http.StatusMethodNotAllowed)
			return
		}
		job, err := h.updates.Status()
		if err != nil {
			writeAPIError(w, 500, err)
			return
		}
		if job == nil {
			writeAPIError(w, 404, errors.New("no deployment update recorded"))
			return
		}
		writeJSON(w, 200, job)
		return
	}
	switch r.Method {
	case http.MethodGet:
		result, err := h.updates.Check(r.Context())
		if err != nil {
			writeAPIError(w, 502, err)
			return
		}
		result.Job, err = h.updates.Status()
		if err != nil {
			writeAPIError(w, 500, err)
			return
		}
		writeJSON(w, 200, result)
	case http.MethodPost:
		var req UpdateRequest
		d := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024))
		d.DisallowUnknownFields()
		if d.Decode(&req) != nil || d.Decode(new(any)) != io.EOF || !ValidUpdateVersion(req.Version) {
			writeAPIError(w, 400, errors.New("expected a release version vX.Y.Z and optional allTenants"))
			return
		}
		job, err := h.updates.Start(req)
		if errors.Is(err, ErrUpdateActive) {
			writeAPIError(w, 409, err)
			return
		}
		if err != nil {
			writeAPIError(w, 500, err)
			return
		}
		writeJSON(w, 202, job)
	default:
		w.WriteHeader(http.StatusMethodNotAllowed)
	}
}
