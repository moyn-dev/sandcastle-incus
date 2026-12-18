package cli

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"strings"
	"sync"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
)

const (
	updateUnit = "sandcastle-deployment-update.service"
	updateFile = "/var/lib/sandcastle/auth/update.json"
)

type deploymentUpdates struct {
	delegatedEngine
	mu     sync.Mutex
	path   string
	launch func(string) error
	active func() (bool, error)
}

func newDeploymentUpdates(creator incusx.TenantCreator, prefix string) *deploymentUpdates {
	engine := delegatedEngine{creator: creator, prefix: naming.NormalizeV2Prefix(prefix), ingress: os.Getenv("SANDCASTLE_AUTH_INGRESS_MODE")}
	return &deploymentUpdates{delegatedEngine: engine, path: updateFile, launch: func(id string) error {
		// A transient service owns the update even while it restarts the Auth App.
		cmd := exec.Command("systemd-run", "--quiet", "--collect", "--unit="+updateUnit, "--property=Type=exec", "--property=RuntimeMaxSec=1h",
			incusx.AuthAppBinaryPath, "deployment-update-worker", id, engine.prefix, engine.ingress)
		if out, err := cmd.CombinedOutput(); err != nil {
			return fmt.Errorf("start update worker: %w: %s", err, strings.TrimSpace(string(out)))
		}
		return nil
	}, active: func() (bool, error) {
		out, err := exec.Command("systemctl", "show", "--property=ActiveState", "--value", updateUnit).Output()
		if err != nil {
			return false, fmt.Errorf("query update worker: %w", err)
		}
		switch strings.TrimSpace(string(out)) {
		case "inactive", "failed":
			return false, nil
		default:
			return true, nil
		}
	}}
}

func readUpdateJob(path string) (*authapp.UpdateJob, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var job authapp.UpdateJob
	if err := json.Unmarshal(data, &job); err != nil {
		return nil, err
	}
	return &job, nil
}

func saveUpdateJob(path string, job authapp.UpdateJob) error {
	data, err := json.Marshal(job)
	if err != nil {
		return err
	}
	return writeFileAtomic(path, data)
}

func (u *deploymentUpdates) Status() (*authapp.UpdateJob, error) {
	u.mu.Lock()
	defer u.mu.Unlock()
	job, err := readUpdateJob(u.path)
	if err != nil || job == nil || (job.State != "running" && job.State != "queued") {
		return job, err
	}
	active, err := u.active()
	if err != nil || active {
		return job, err
	}
	// The service may have written its final result between the read and systemctl.
	job, err = readUpdateJob(u.path)
	if err == nil && job != nil && (job.State == "running" || job.State == "queued") {
		job.State = "failed"
		job.Error = "update worker stopped before completion; check the fleet and retry"
		err = saveUpdateJob(u.path, *job)
	}
	return job, err
}

func (u *deploymentUpdates) Start(req authapp.UpdateRequest) (authapp.UpdateJob, error) {
	u.mu.Lock()
	defer u.mu.Unlock()
	active, err := u.active()
	if err != nil {
		return authapp.UpdateJob{}, err
	}
	if active {
		return authapp.UpdateJob{}, authapp.ErrUpdateActive
	}
	job := authapp.UpdateJob{ID: rand.Text(), Version: req.Version, AllTenants: req.AllTenants, State: "queued"}
	if err := saveUpdateJob(u.path, job); err != nil {
		return job, err
	}
	if err := u.launch(job.ID); err != nil {
		job.State = "failed"
		job.Error = err.Error()
		return job, errors.Join(err, saveUpdateJob(u.path, job))
	}
	return job, nil
}

// SetKitchenAdmission runs in the request, not in the update worker: it
// restarts no Auth App and takes seconds. It is refused while an update runs,
// and an update that starts meanwhile waits for it.
func (u *deploymentUpdates) SetKitchenAdmission(_ context.Context, req authapp.KitchenAdmissionRequest) (authapp.KitchenAdmissionResult, error) {
	u.mu.Lock()
	defer u.mu.Unlock()
	active, err := u.active()
	if err != nil {
		return authapp.KitchenAdmissionResult{}, err
	}
	if active {
		return authapp.KitchenAdmissionResult{}, authapp.ErrUpdateActive
	}
	return u.delegatedEngine.SetKitchenAdmission(req)
}

func runDeploymentUpdate(id, prefix, ingress string) error {
	job, err := readUpdateJob(updateFile)
	if err != nil {
		return err
	}
	if job == nil || job.ID != id || job.State != "queued" {
		return errors.New("no matching queued update")
	}
	server, err := adminSocketServer()
	if err != nil {
		return err
	}
	if server == nil {
		return errors.New("Auth App Incus socket unavailable")
	}
	engine := delegatedEngine{creator: incusx.NewTenantCreatorForServer(server), prefix: prefix, ingress: ingress}
	ctx, cancel := context.WithTimeout(context.Background(), 55*time.Minute)
	defer cancel()
	job.State = "running"
	if err := saveUpdateJob(updateFile, *job); err != nil {
		return err
	}
	err = engine.Apply(ctx, job, func(progress string) {
		job.Progress = progress
		if e := saveUpdateJob(updateFile, *job); e != nil {
			fmt.Fprintln(os.Stderr, e)
		}
	})
	job.State = "succeeded"
	if err == nil {
		job.Progress = "Health checks passed"
	}
	if err != nil {
		job.State = "failed"
		job.Error = err.Error()
	}
	return errors.Join(err, saveUpdateJob(updateFile, *job))
}
