// Package controller is the image build controller of one install (#472, ADR-0042): a private mTLS service on
// its own Machine that authenticates the Kitchen's enrolled credential, maps it to a scope on the server, admits
// jobs into the store, runs each in a disposable worker and answers status, logs, the image's files and the
// mutations.
package controller

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
)

// ConfigSchema versions Config's JSON.
const ConfigSchema = "sandcastle.image-build-controller/v1"

// Config is the controller's configuration file, written by `sc-adm image-build deploy`. It holds no secret:
// the server key is made on the Machine beside it, and the Incus client key lives in Worker.IncusDir.
type Config struct {
	Schema  string `json:"schema"`
	Install string `json:"install"`
	Tenant  string `json:"tenant"`
	// Listen is host:port; the deploy binds the Machine's tenant address, never a public one.
	Listen    string        `json:"listen"`
	DataDir   string        `json:"data_dir"`
	Execution api.Execution `json:"execution"`
	// Architecture is what the workers build: the Incus host's, amd64 or arm64.
	Architecture string `json:"architecture"`
	// Worker is required for ExecutionIsolated.
	Worker *WorkerConfig `json:"worker,omitempty"`
	// ArtifactMinutes is how long a ready job's image files stay to be fetched.
	ArtifactMinutes int `json:"artifact_minutes,omitempty"`
}

// WorkerConfig is where and how a job's disposable worker runs. The administrator prepared the project, the
// network and the image; the controller's Incus certificate reaches that project alone.
type WorkerConfig struct {
	// IncusDir holds config.yml, client.crt, client.key and servercerts/ of the controller's restricted
	// Incus certificate; Remote names the remote in it.
	IncusDir string `json:"incus_dir"`
	Remote   string `json:"remote"`
	// Project is the Incus project of the workers (restricted, build-only).
	Project string `json:"project"`
	Network string `json:"network"`
	// Image is the alias of the worker image in Project: Ubuntu with Docker.
	Image     string `json:"image"`
	Type      string `json:"type"` // container or virtual-machine
	CPUs      int    `json:"cpus"`
	MemoryMiB int    `json:"memory_mib"`
	DiskGiB   int    `json:"disk_gib"`
	Processes int    `json:"processes"`
	// BuildMinutes bounds one attempt, from the worker's create to the packaged image.
	BuildMinutes int `json:"build_minutes"`
}

// Paths under DataDir.
func (c Config) DBPath() string          { return filepath.Join(c.DataDir, "builds.db") }
func (c Config) SpoolDir() string        { return filepath.Join(c.DataDir, "spool") }
func (c Config) ArtifactDir() string     { return filepath.Join(c.DataDir, "artifacts") }
func (c Config) EnrollmentsPath() string { return filepath.Join(c.DataDir, "enrollments.json") }
func (c Config) Identity() api.Identity  { return api.IdentityIn(filepath.Join(c.DataDir, "identity")) }

// ArtifactTTL is how long a ready job's files stay.
func (c Config) ArtifactTTL() time.Duration {
	if c.ArtifactMinutes <= 0 {
		return 2 * time.Hour
	}
	return time.Duration(c.ArtifactMinutes) * time.Minute
}

// BuildTimeout bounds one attempt.
func (w WorkerConfig) BuildTimeout() time.Duration {
	return time.Duration(w.BuildMinutes) * time.Minute
}

// ReadConfig reads and checks a configuration file.
func ReadConfig(path string) (Config, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return Config{}, err
	}
	var c Config
	dec := json.NewDecoder(strings.NewReader(string(data)))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&c); err != nil {
		return Config{}, fmt.Errorf("%s: %w", path, err)
	}
	return c, c.Validate()
}

var incusName = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,62}$`)

// Validate checks a configuration.
func (c Config) Validate() error {
	switch {
	case c.Schema != ConfigSchema:
		return fmt.Errorf("controller config schema %q, want %q", c.Schema, ConfigSchema)
	case c.Install == "" || c.Tenant == "":
		return fmt.Errorf("controller config names no install or tenant")
	case c.Listen == "":
		return fmt.Errorf("controller config names no listen address")
	case !filepath.IsAbs(c.DataDir):
		return fmt.Errorf("controller config data_dir %q is not absolute", c.DataDir)
	case c.Architecture != "amd64" && c.Architecture != "arm64":
		return fmt.Errorf("controller config architecture %q is not amd64 or arm64", c.Architecture)
	}
	switch c.Execution {
	case api.ExecutionDisabled, api.ExecutionTestPaused:
		return nil
	case api.ExecutionIsolated:
		if c.Worker == nil {
			return fmt.Errorf("execution %q needs a worker", c.Execution)
		}
		return c.Worker.Validate()
	}
	return fmt.Errorf("execution %q is not %q, %q or %q", c.Execution, api.ExecutionDisabled, api.ExecutionTestPaused, api.ExecutionIsolated)
}

// Validate checks the worker's bounds: every one is set, so no worker runs unbounded.
func (w WorkerConfig) Validate() error {
	switch {
	case !filepath.IsAbs(w.IncusDir) || w.Remote == "":
		return fmt.Errorf("worker: incus_dir must be absolute and remote set")
	case !incusName.MatchString(w.Project) || !incusName.MatchString(w.Network) || w.Image == "":
		return fmt.Errorf("worker: project, network and image are required")
	case w.Type != "container" && w.Type != "virtual-machine":
		return fmt.Errorf("worker: type %q is not container or virtual-machine", w.Type)
	case w.CPUs < 1 || w.CPUs > 64:
		return fmt.Errorf("worker: cpus %d is not 1 to 64", w.CPUs)
	case w.MemoryMiB < 512 || w.MemoryMiB > 256<<10:
		return fmt.Errorf("worker: memory_mib %d is not 512 to 262144", w.MemoryMiB)
	case w.DiskGiB < 4 || w.DiskGiB > 2048:
		return fmt.Errorf("worker: disk_gib %d is not 4 to 2048", w.DiskGiB)
	case w.Processes < 100 || w.Processes > 1<<20:
		return fmt.Errorf("worker: processes %d is not 100 to 1048576", w.Processes)
	case w.BuildMinutes < 1 || w.BuildMinutes > 6*60:
		return fmt.Errorf("worker: build_minutes %d is not 1 to 360", w.BuildMinutes)
	}
	return nil
}
