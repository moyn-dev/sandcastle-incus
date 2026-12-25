package cli

import (
	"errors"
	"fmt"
	"strings"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

// directorySelection preserves local history while capturing the effective pair
// on the first switch (including any per-invocation environment overrides).
func directorySelection(config commandConfig) (scconfig.DirectoryConfig, error) {
	local, _, err := scconfig.LoadDirectoryConfig("")
	if err != nil {
		return local, err
	}
	if local.RemoteProjects == nil {
		local.RemoteProjects = map[string]string{}
	}
	if local.Remote != "" && local.Project != "" {
		local.RemoteProjects[local.Remote] = local.Project
	}
	local.Remote = strings.TrimSpace(config.adminConfig.Remote)
	local.Project = strings.TrimSpace(config.adminConfig.Project)
	if local.Project == "" {
		local.Project = "default"
	}
	local.RemoteProjects[local.Remote] = local.Project
	return local, nil
}

func selectionSource(config commandConfig) string {
	if path := config.adminConfig.DirectoryConfigPath; path != "" {
		return "Selection file: " + path
	}
	return fmt.Sprintf("Selection file: none (.sandcastle.yml not found; global fallback: %s / Incus defaults)", scconfig.DefaultConfigPath())
}

// authTokenRequiredError is the error for a command that needs the CLI Auth
// Token of the selected remote and has none. When a selection file chose that
// remote, "run sc login" alone misleads (the person may just have logged in
// to another remote), so it names the remote, the file, and the ways on.
func authTokenRequiredError(config commandConfig) error {
	path := config.adminConfig.DirectoryConfigPath
	remote := strings.TrimSpace(config.adminConfig.Remote)
	// The file chose the remote only if it still is the file's remote:
	// SANDCASTLE_REMOTE or a path such as `sc ls /<install>` can pick another.
	if path == "" || remote == "" || remote != config.adminConfig.DirectoryRemote {
		return errors.New("CLI Auth Token is required; run sc login")
	}
	login := "sc login <auth-host>"
	if host := strings.TrimSpace(config.adminConfig.AuthHostname); host != "" {
		login = "sc login " + host
	}
	return fmt.Errorf("CLI Auth Token is required: remote %q, selected by %s, has no stored CLI Auth Token; log in to it (%s), select another remote (sc remote switch <name>), or remove %s", remote, path, login, path)
}
