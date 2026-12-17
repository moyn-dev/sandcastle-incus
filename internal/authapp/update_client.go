package authapp

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strings"
)

func (c DeviceClient) CheckDeploymentUpdate(ctx context.Context) (UpdateStatus, error) {
	var status UpdateStatus
	err := c.deploymentUpdateCall(ctx, "/api/admin/update", nil, &status)
	return status, err
}

func (c DeviceClient) StartDeploymentUpdate(ctx context.Context, request UpdateRequest) (UpdateJob, error) {
	var job UpdateJob
	err := c.deploymentUpdateCall(ctx, "/api/admin/update", &request, &job)
	return job, err
}

func (c DeviceClient) DeploymentUpdateStatus(ctx context.Context) (UpdateJob, error) {
	var job UpdateJob
	err := c.deploymentUpdateCall(ctx, "/api/admin/update/status", nil, &job)
	return job, err
}

// ErrUpdateUnavailable lets a poller wait through an Auth App restart.
var ErrUpdateUnavailable = errors.New("update service temporarily unavailable")

func (c DeviceClient) deploymentUpdateCall(ctx context.Context, path string, body *UpdateRequest, out any) error {
	method, want := http.MethodGet, http.StatusOK
	var reader io.Reader
	if body != nil {
		payload, err := json.Marshal(body)
		if err != nil {
			return err
		}
		method, want, reader = http.MethodPost, http.StatusAccepted, bytes.NewReader(payload)
	}
	req, err := http.NewRequestWithContext(ctx, method, c.url(path), reader)
	if err != nil {
		return err
	}
	req.Header.Set("Authorization", "Bearer "+strings.TrimSpace(c.AuthToken))
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	response, err := c.client().Do(req)
	if err != nil {
		return fmt.Errorf("%w: %w", ErrUpdateUnavailable, err)
	}
	defer response.Body.Close()
	payload, err := io.ReadAll(io.LimitReader(response.Body, 4<<20))
	if err != nil {
		return fmt.Errorf("%w: %w", ErrUpdateUnavailable, err)
	}
	if response.StatusCode != want {
		var refusal struct {
			Error string `json:"error"`
		}
		message := response.Status
		if json.Unmarshal(payload, &refusal) == nil && refusal.Error != "" {
			message += ": " + refusal.Error
		}
		if response.StatusCode >= 500 {
			return fmt.Errorf("%w: %s", ErrUpdateUnavailable, message)
		}
		return fmt.Errorf("deployment update: %s", message)
	}
	return json.Unmarshal(payload, out)
}
