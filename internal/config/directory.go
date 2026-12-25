package config

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"gopkg.in/yaml.v2"
)

// DirectoryConfig is a directory's selection. Credentials remain in the user config.
type DirectoryConfig struct {
	Remote  string `yaml:"remote"`
	Project string `yaml:"project"`
	// Tenant is the directory's Current Tenant (a Shared Tenant or the
	// user's own); empty means whatever the remote was enrolled for.
	Tenant         string            `yaml:"tenant,omitempty"`
	RemoteProjects map[string]string `yaml:"remote_projects,omitempty"`
	// Level truncates the Current Position above the project: "root",
	// "install" or "tenant" (empty means the project level, the only level
	// before path navigation existed). "remote", the install level's name
	// before ADR-0032, is read as "install". Remote and Project stay filled in so
	// the credentials and the remembered project survive a `cd ..`.
	Level string `yaml:"level,omitempty"`
	// Previous is the absolute Sandcastle Path the directory stood at before
	// the last `sc cd`, for `sc cd -`. Written in the install form; a
	// remote-form path from an older binary is rewritten when read.
	Previous string `yaml:"previous,omitempty"`
}

// Position levels of a directory selection, in tree order.
const (
	PositionRoot    = "root"
	PositionInstall = "install"
	// PositionRemote is the pre-ADR-0032 name of PositionInstall, still read.
	PositionRemote  = "remote"
	PositionTenant  = "tenant"
	PositionProject = "project"
)

// PositionLevel returns the selection's level with the project default made
// explicit.
func (c DirectoryConfig) PositionLevel() string {
	if level := strings.TrimSpace(c.Level); level != "" {
		return level
	}
	return PositionProject
}

// PositionDepth is the number of path segments the level keeps: 0 for root,
// 3 for project.
func PositionDepth(level string) int {
	switch level {
	case PositionRoot:
		return 0
	case PositionInstall, PositionRemote:
		return 1
	case PositionTenant:
		return 2
	default:
		return 3
	}
}

// DirectoryConfigFile is the Directory Config's file name.
const DirectoryConfigFile = ".sandcastle.yml"

// legacyDirectoryConfigFile is the name before 2026-11-26. It clashed with
// ~/.sandcastle/, the local DNS state directory (localdns.DefaultStatePath),
// so every command under $HOME failed after a full `sc login`. A legacy FILE
// is still read when a directory has no DirectoryConfigFile, and the next
// save moves it to the new name; a legacy DIRECTORY is not a Directory Config.
const legacyDirectoryConfigFile = ".sandcastle"

// LoadDirectoryConfig walks from start to the filesystem root. Only the nearest
// file is read; an unreadable or invalid file is an error, never a fallback.
// With no file, path is empty. An empty start uses the working directory.
func LoadDirectoryConfig(start string) (cfg DirectoryConfig, path string, err error) {
	if start == "" {
		start, err = os.Getwd()
		if err != nil {
			return
		}
	}
	dir, err := filepath.Abs(start)
	if err != nil {
		return cfg, "", err
	}
	for {
		for _, name := range []string{DirectoryConfigFile, legacyDirectoryConfigFile} {
			path = filepath.Join(dir, name)
			if name == legacyDirectoryConfigFile && isDirectory(path) {
				continue
			}
			var found bool
			if cfg, found, err = readDirectoryConfig(path); found || err != nil {
				return cfg, path, err
			}
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return cfg, "", nil
		}
		dir = parent
	}
}

// readDirectoryConfig reads one candidate file. A missing file is not found;
// anything else that cannot be read or parsed is an error.
func readDirectoryConfig(path string) (cfg DirectoryConfig, found bool, err error) {
	data, readErr := os.ReadFile(path)
	if readErr != nil {
		if _, statErr := os.Lstat(path); os.IsNotExist(readErr) && statErr != nil {
			return cfg, false, nil
		}
		return cfg, true, fmt.Errorf("read %s: %w", path, readErr)
	}
	if err = yaml.UnmarshalStrict(data, &cfg); err == nil {
		err = cfg.validate()
	}
	if err != nil {
		return cfg, true, fmt.Errorf("read %s: %w", path, err)
	}
	return cfg, true, nil
}

func isDirectory(path string) bool {
	info, err := os.Stat(path)
	return err == nil && info.IsDir()
}

func (c DirectoryConfig) validate() error {
	if strings.TrimSpace(c.Remote) == "" {
		return fmt.Errorf("remote is required")
	}
	if strings.TrimSpace(c.Project) == "" {
		return fmt.Errorf("project is required")
	}
	if err := naming.ValidateProjectName(c.Project); err != nil {
		return err
	}
	switch strings.TrimSpace(c.Level) {
	case "", PositionRoot, PositionInstall, PositionRemote, PositionTenant, PositionProject:
	default:
		return fmt.Errorf("invalid level %q", c.Level)
	}
	for _, project := range c.RemoteProjects {
		if err := naming.ValidateProjectName(project); err != nil {
			return err
		}
	}
	return nil
}

// SaveDirectoryConfig updates the nearest file, or creates one in the working
// directory. Atomic replacement prevents interrupted switches truncating it.
// A legacy .sandcastle file is replaced by a DirectoryConfigFile beside it.
func SaveDirectoryConfig(cfg DirectoryConfig) (string, error) {
	_, path, err := LoadDirectoryConfig("")
	if err != nil {
		return "", err
	}
	legacy := ""
	if filepath.Base(path) == legacyDirectoryConfigFile {
		legacy, path = path, filepath.Join(filepath.Dir(path), DirectoryConfigFile)
	}
	if path == "" {
		path, err = filepath.Abs(DirectoryConfigFile)
		if err != nil {
			return "", err
		}
	}
	if err := cfg.validate(); err != nil {
		return "", err
	}
	data, err := yaml.Marshal(cfg)
	if err != nil {
		return "", err
	}
	// Follow an existing file symlink when replacing its contents.
	target := path
	if resolved, err := filepath.EvalSymlinks(path); err == nil {
		target = resolved
	}
	file, err := os.CreateTemp(filepath.Dir(target), DirectoryConfigFile+"-*")
	if err != nil {
		return "", fmt.Errorf("write %s: %w", path, err)
	}
	defer os.Remove(file.Name())
	if _, err := file.Write(data); err != nil {
		file.Close()
		return "", err
	}
	if err := file.Close(); err != nil {
		return "", err
	}
	if err := os.Rename(file.Name(), target); err != nil {
		return "", fmt.Errorf("write %s: %w", path, err)
	}
	// The new file shadows the legacy one; removing it (a symlink, not its
	// target) only finishes the move.
	if legacy != "" {
		if err := os.Remove(legacy); err != nil && !os.IsNotExist(err) {
			return "", fmt.Errorf("remove %s after moving it to %s: %w", legacy, path, err)
		}
	}
	return path, nil
}

// SelectRemote resolves an enrolled remote's identity without persisting it.
// Unknown remotes retain the legacy behavior used by explicit global config edits.
func (c *SandcastleConfig) SelectRemote(remote string) {
	c.Remote = remote
	host := c.AuthHostnameForRemote(remote)
	if host == "" {
		return
	}
	if tenant := c.TenantForRemote(remote); tenant != "" {
		c.Tenant = tenant
	}
	c.AuthHostname = host
	ambiguous := false
	normalize := func(s string) string { return strings.TrimRight(strings.TrimSpace(s), "/") }
	for other, otherHost := range c.Installs {
		if other != remote && normalize(otherHost) == normalize(host) {
			ambiguous = true
			break
		}
	}
	c.AuthToken = c.AuthTokenForRemote(remote)
	c.Broker = c.BrokerForRemote(remote)
	if !ambiguous {
		if c.AuthToken == "" {
			c.AuthToken = c.AuthTokenForAuthHostname(host)
		}
		if c.Broker == "" {
			c.Broker = c.BrokerForAuthHostname(host)
		}
	}
}

// LoadUserWithError resolves directory selection before applying environment
// overrides. The legacy global selection is used only when no local file exists.
func LoadUserWithError() (Admin, error) {
	cfg, err := LoadSandcastleConfig(DefaultConfigPath())
	if err != nil {
		return Admin{}, err
	}
	originalRemote := cfg.Remote
	local, path, err := LoadDirectoryConfig("")
	if err != nil {
		return Admin{}, err
	}
	if path != "" {
		cfg.Remote, cfg.Project = local.Remote, local.Project
	} else if remote := SharedIncusDefaultRemote(); remote != "" {
		cfg.Remote = remote
	}
	env := loadProcessEnv()
	remote := firstNonEmpty(strings.TrimSpace(env["SANDCASTLE_REMOTE"]), cfg.Remote)
	// A directory must not borrow the previous install's credentials when it
	// refers to an unknown enrollment. Explicit environment credentials still win.
	if path != "" && remote != originalRemote && cfg.AuthHostnameForRemote(remote) == "" {
		cfg.Tenant, cfg.AuthHostname, cfg.AuthToken, cfg.Broker = "", "", "", ""
	}
	if path != "" || remote != originalRemote {
		cfg.SelectRemote(remote)
	}
	// The directory's tenant wins over the remote's enrolled tenant: a
	// Shared Tenant's remote and its members' Personal Tenants are distinct
	// selections that `sc tenant switch` records here.
	if path != "" && strings.TrimSpace(local.Tenant) != "" && (remote == local.Remote || strings.TrimSpace(env["SANDCASTLE_REMOTE"]) == "") {
		cfg.Tenant = strings.TrimSpace(local.Tenant)
	}
	admin := adminFromConfigAndEnv(cfg, env)
	admin.DirectoryConfigPath = path
	if path != "" {
		admin.DirectoryRemote = strings.TrimSpace(local.Remote)
	}
	if path != "" {
		// A position above the project level leaves the project unset, so
		// commands see "not in a project" rather than a silent default. An
		// explicit SANDCASTLE_PROJECT still wins, as everywhere else.
		admin.PositionLevel = local.PositionLevel()
		if PositionDepth(admin.PositionLevel) < PositionDepth(PositionProject) && strings.TrimSpace(env["SANDCASTLE_PROJECT"]) == "" {
			admin.Project = ""
		}
	}
	return admin, nil
}
