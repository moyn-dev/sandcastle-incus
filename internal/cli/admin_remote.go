package cli

import (
	"fmt"
	"io"
	"strings"
)

// resolveExplicitAdminRemote picks the Incus remote the operator named for
// sc-adm, in this order: SANDCASTLE_ADMIN_REMOTE, SANDCASTLE_REMOTE,
// admin_remote from config.yml (#317). The file used to win over
// SANDCASTLE_REMOTE, so a command could act on another host than the one the
// environment named. When SANDCASTLE_REMOTE overrides a different
// admin_remote, one line on stderr says which remote is in use. An empty
// result means nothing was named, and detection runs as before; a named
// remote is used as it is, never replaced by another host, so a name the
// Incus config does not know fails at the first connection.
//
// adminEnv reads SANDCASTLE_ADMIN_REMOTE as the admin loader does (process
// environment and ./.env); remoteEnv reads SANDCASTLE_REMOTE from the process
// environment only, as sc-adm always has for an explicit remote.
func resolveExplicitAdminRemote(adminEnv, remoteEnv func(string) string, fileAdminRemote string, stderr io.Writer) string {
	admin := strings.TrimSpace(adminEnv("SANDCASTLE_ADMIN_REMOTE"))
	remote := strings.TrimSpace(remoteEnv("SANDCASTLE_REMOTE"))
	fileAdminRemote = strings.TrimSpace(fileAdminRemote)
	switch {
	case admin != "":
		return admin
	case remote != "":
		if fileAdminRemote != "" && fileAdminRemote != remote {
			fmt.Fprintf(stderr, "sc-adm: using Incus remote %q from SANDCASTLE_REMOTE (admin_remote in config.yml names %q)\n", remote, fileAdminRemote)
		}
		return remote
	default:
		return fileAdminRemote
	}
}
