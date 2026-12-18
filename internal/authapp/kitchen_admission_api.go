package authapp

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"
)

// KitchenAdmissionRequest asks the Auth App to change who a Kitchen lets in.
// Tenant names the Kitchen's Shared Tenant and may be empty when the install
// has one Kitchen.
type KitchenAdmissionRequest struct {
	Tenant    string `json:"tenant,omitempty"`
	Admission string `json:"admission"`
}

// KitchenAdmissionResult is what the change did.
type KitchenAdmissionResult struct {
	Tenant    string `json:"tenant"`
	Project   string `json:"project"`
	Machine   string `json:"machine"`
	Previous  string `json:"previous"`
	Admission string `json:"admission"`
	Changed   bool   `json:"changed"`
}

// KitchenAdmissions changes a Kitchen's admission with the Auth App's own
// Incus access, for a Sandcastle Admin who holds no Incus certificate.
type KitchenAdmissions interface {
	SetKitchenAdmission(context.Context, KitchenAdmissionRequest) (KitchenAdmissionResult, error)
}

func (h handler) kitchenAdmissionAPI(w http.ResponseWriter, r *http.Request) {
	if _, code, err := h.requireAdminBearer(r); err != nil {
		writeAPIError(w, code, err)
		return
	}
	w.Header().Set("Cache-Control", "no-store")
	if r.Method != http.MethodPost {
		w.WriteHeader(http.StatusMethodNotAllowed)
		return
	}
	admissions, ok := h.updates.(KitchenAdmissions)
	if !ok {
		writeAPIError(w, http.StatusServiceUnavailable, errors.New("Kitchen settings are unavailable on this Auth App"))
		return
	}
	var req KitchenAdmissionRequest
	d := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024))
	d.DisallowUnknownFields()
	if d.Decode(&req) != nil || d.Decode(new(any)) != io.EOF {
		writeAPIError(w, http.StatusBadRequest, errors.New("expected admission and an optional tenant"))
		return
	}
	switch strings.ToLower(strings.TrimSpace(req.Admission)) {
	case "organization", "network":
	default:
		writeAPIError(w, http.StatusBadRequest, errors.New("admission must be organization or network"))
		return
	}
	result, err := admissions.SetKitchenAdmission(r.Context(), req)
	if errors.Is(err, ErrUpdateActive) {
		writeAPIError(w, http.StatusConflict, err)
		return
	}
	if err != nil {
		writeAPIError(w, http.StatusUnprocessableEntity, err)
		return
	}
	writeJSON(w, http.StatusOK, result)
}

// SetKitchenAdmission asks the Auth App to change who a Kitchen lets in and
// waits for the Kitchen to answer /healthz again.
func (c DeviceClient) SetKitchenAdmission(ctx context.Context, request KitchenAdmissionRequest) (KitchenAdmissionResult, error) {
	var result KitchenAdmissionResult
	payload, err := json.Marshal(request)
	if err != nil {
		return result, err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, c.url("/api/admin/kitchen/admission"), strings.NewReader(string(payload)))
	if err != nil {
		return result, err
	}
	req.Header.Set("Authorization", "Bearer "+strings.TrimSpace(c.AuthToken))
	req.Header.Set("Content-Type", "application/json")
	response, err := c.client().Do(req)
	if err != nil {
		return result, err
	}
	defer response.Body.Close()
	body, err := io.ReadAll(io.LimitReader(response.Body, 1<<20))
	if err != nil {
		return result, err
	}
	if response.StatusCode == http.StatusNotFound {
		return result, errors.New("kitchen admission: this Auth App has no Kitchen admission API yet; update it first (sc-adm update --via-auth)")
	}
	if response.StatusCode != http.StatusOK {
		var refusal struct {
			Error string `json:"error"`
		}
		message := response.Status
		if json.Unmarshal(body, &refusal) == nil && refusal.Error != "" {
			message += ": " + refusal.Error
		}
		return result, errors.New("kitchen admission: " + message)
	}
	return result, json.Unmarshal(body, &result)
}
