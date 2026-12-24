package cli

import (
	"fmt"
	"io"
	"strings"
)

// adminRemoteLocal is the Incus remote every host has: the unix socket.
const adminRemoteLocal = "local"

// resolveExplicitAdminRemote picks the Incus remote the operator named for
// sc-adm, in this order: SANDCASTLE_ADMIN_REMOTE, SANDCASTLE_REMOTE,
// admin_remote from config.yml (#317). The file used to win over
// SANDCASTLE_REMOTE, so a command could act on another host than the one the
// environment named. When SANDCASTLE_REMOTE overrides a different
// admin_remote, one line on stderr says which remote is in use. An empty
// result means nothing was named, and detection runs as before. A named
// remote that known reports missing is an error: sc-adm never falls back to
// another host. known may be nil when the Incus config cannot be read.
func resolveExplicitAdminRemote(getenv func(string) string, fileAdminRemote string, known func(string) bool, stderr io.Writer) (string, error) {
	adminEnv := strings.TrimSpace(getenv("SANDCASTLE_ADMIN_REMOTE"))
	remoteEnv := strings.TrimSpace(getenv("SANDCASTLE_REMOTE"))
	fileAdminRemote = strings.TrimSpace(fileAdminRemote)
	remote, source := "", ""
	switch {
	case adminEnv != "":
		remote, source = adminEnv, "SANDCASTLE_ADMIN_REMOTE"
	case remoteEnv != "":
		remote, source = remoteEnv, "SANDCASTLE_REMOTE"
		if fileAdminRemote != "" && fileAdminRemote != remoteEnv {
			fmt.Fprintf(stderr, "sc-adm: using Incus remote %q from SANDCASTLE_REMOTE (admin_remote in config.yml names %q)\n", remoteEnv, fileAdminRemote)
		}
	case fileAdminRemote != "":
		remote, source = fileAdminRemote, "admin_remote in config.yml"
	default:
		return "", nil
	}
	if remote != adminRemoteLocal && known != nil && !known(remote) {
		return "", fmt.Errorf("Incus remote %q (from %s) is not configured; `incus remote list` shows the remotes this client knows", remote, source)
	}
	return remote, nil
}
