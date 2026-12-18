package cli

import (
	"errors"
	"path/filepath"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

func TestDeploymentWorkerRecovery(t *testing.T) {
	path := filepath.Join(t.TempDir(), "update.json")
	var running bool
	updates := func() *deploymentUpdates {
		return &deploymentUpdates{path: path, active: func() (bool, error) { return running, nil }, launch: func(id string) error {
			job, err := readUpdateJob(path)
			if err != nil || job == nil || job.ID != id || job.State != "queued" {
				t.Fatalf("queued job = %+v, %v", job, err)
			}
			running = true
			return nil
		}}
	}
	req := authapp.UpdateRequest{Version: "v1.2.3"}
	first, err := updates().Start(req)
	if err != nil {
		t.Fatal(err)
	}
	restarted := updates()
	if _, err := restarted.Start(req); !errors.Is(err, authapp.ErrUpdateActive) {
		t.Fatalf("concurrent update = %v", err)
	}
	if job, err := restarted.Status(); err != nil || *job != first {
		t.Fatalf("job after restart = %+v %v", job, err)
	}
	running = false
	if job, err := restarted.Status(); err != nil || job.State != "failed" || job.Error == "" {
		t.Fatalf("interrupted job = %+v %v", job, err)
	}
	retry, err := restarted.Start(req)
	if err != nil || first.ID == retry.ID {
		t.Fatalf("retry = %+v %v", retry, err)
	}
	restarted.active = func() (bool, error) {
		retry.State = "succeeded"
		return false, saveUpdateJob(path, retry)
	}
	if job, err := restarted.Status(); err != nil || *job != retry {
		t.Fatalf("completion during status = %+v %v", job, err)
	}
}

func TestDeploymentWorkerLaunchFailure(t *testing.T) {
	u := deploymentUpdates{path: filepath.Join(t.TempDir(), "update.json"), active: func() (bool, error) { return false, nil }, launch: func(string) error { return errors.New("no service manager") }}
	if _, err := u.Start(authapp.UpdateRequest{Version: "v1.2.3"}); err == nil {
		t.Fatal("launch succeeded")
	}
	job, err := u.Status()
	if err != nil || job.State != "failed" || job.Error != "no service manager" {
		t.Fatalf("job = %+v %v", job, err)
	}
}

func TestKitchenAdmissionWaitsForNoRunningUpdate(t *testing.T) {
	u := deploymentUpdates{path: filepath.Join(t.TempDir(), "update.json"), active: func() (bool, error) { return true, nil }}
	if _, err := u.SetKitchenAdmission(t.Context(), authapp.KitchenAdmissionRequest{Admission: "network"}); !errors.Is(err, authapp.ErrUpdateActive) {
		t.Fatalf("a change during an update must be refused: %v", err)
	}
}
