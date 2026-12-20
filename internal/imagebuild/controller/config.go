// Package controller is the image build controller of one install (#472, ADR-0042): a private mTLS service on
// its own Machine that authenticates the Kitchen's enrolled credential, maps it to a scope on the server, plans
// a Spec, admits jobs into the store and answers status, logs, artifacts and the mutations. This release runs
// no executor or verifier: submissions are refused unless the deploy chose the paused test queue, whose jobs
// stay queued.
package controller

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// ConfigSchema versions Config's JSON.
const ConfigSchema = "sandcastle.image-build-controller/v1"

// Config is the controller's configuration file, written by `sc-adm image-build deploy`. It holds no secret:
// the server key is made on the Machine beside it, and the registry is read anonymously.
type Config struct {
	Schema  string `json:"schema"`
	Install string `json:"install"`
	Tenant  string `json:"tenant"`
	// Listen is host:port; the deploy binds the Machine's tenant address, never a public one.
	Listen    string        `json:"listen"`
	DataDir   string        `json:"data_dir"`
	Execution api.Execution `json:"execution"`
	Platforms []string      `json:"platforms"`
	// Approvals and AllowedSigners are the signed Kitchen base approval list; planning is unavailable without.
	Approvals      string         `json:"approvals,omitempty"`
	AllowedSigners string         `json:"allowed_signers,omitempty"`
	Registry       RegistryConfig `json:"registry,omitempty"`
	// BuildProject and VerifyProject are the projects the administrator prepared for a later executor and
	// verifier. They are recorded only; this release starts nothing in them.
	BuildProject  string `json:"build_project,omitempty"`
	VerifyProject string `json:"verify_project,omitempty"`
}

// RegistryConfig is the install's registry, the build's docker.io mirror.
type RegistryConfig struct {
	Address   string `json:"address,omitempty"`
	CAFile    string `json:"ca_file,omitempty"`
	PlainHTTP bool   `json:"plain_http,omitempty"`
}

func (r RegistryConfig) kitchenbase() kitchenbase.RegistryConfig {
	return kitchenbase.RegistryConfig{Address: r.Address, CAFile: r.CAFile, PlainHTTP: r.PlainHTTP}
}

// Paths under DataDir.
func (c Config) DBPath() string          { return filepath.Join(c.DataDir, "builds.db") }
func (c Config) SpoolDir() string        { return filepath.Join(c.DataDir, "spool") }
func (c Config) EnrollmentsPath() string { return filepath.Join(c.DataDir, "enrollments.json") }
func (c Config) Identity() api.Identity  { return api.IdentityIn(filepath.Join(c.DataDir, "identity")) }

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

// Validate checks a configuration. A mode this release cannot run is refused, so no file can turn on a build.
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
	case len(c.Platforms) == 0:
		return fmt.Errorf("controller config names no platform")
	case (c.Approvals == "") != (c.AllowedSigners == ""):
		return fmt.Errorf("controller config needs both approvals and allowed_signers, or neither")
	}
	switch c.Execution {
	case api.ExecutionDisabled, api.ExecutionTestPaused:
	default:
		return fmt.Errorf("execution %q: this release has no executor or verifier; use %q, or %q for the admission test", c.Execution, api.ExecutionDisabled, api.ExecutionTestPaused)
	}
	for _, p := range c.Platforms {
		if _, err := kitchenbase.ParsePlatform(p); err != nil {
			return err
		}
	}
	return nil
}
