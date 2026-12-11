package cli

import (
	"context"
	"fmt"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// tailBuffer keeps the last bytes written to it: enough for the line ssh
// ends a refused login with, however long the session's stderr was.
type tailBuffer struct {
	tail []byte
}

const tailBufferSize = 4096

func (b *tailBuffer) Write(p []byte) (int, error) {
	b.tail = append(b.tail, p...)
	if len(b.tail) > tailBufferSize {
		b.tail = b.tail[len(b.tail)-tailBufferSize:]
	}
	return len(p), nil
}

func (b *tailBuffer) String() string { return string(b.tail) }

// publicKeyRefused reports whether ssh ended because the Machine accepted
// none of the offered keys.
func publicKeyRefused(sshStderr string) bool {
	return strings.Contains(sshStderr, "Permission denied (publickey")
}

// refusedLoginTimeout bounds the question to the Machine: the login already
// failed, and the answer is only a hint.
const refusedLoginTimeout = 15 * time.Second

// refusedLoginHint names why a Machine may have refused the CLI's key and
// which command repairs it. It asks the Machine over the tenant's Incus API,
// because SSH is what just failed, and returns "" when it cannot ask.
func refusedLoginHint(ctx context.Context, config commandConfig, dialed dialedV2Machine) string {
	if dialed.incusProject == "" {
		return ""
	}
	check := config.machineKeyCheck
	if check == nil {
		incusDir := resolveIncusDir(config.adminConfig.Remote)
		if incusDir == "" {
			return ""
		}
		check = incusx.MachineSSHKeyReconciler{Remote: config.adminConfig.Remote, ConfigPath: incusDir + "/config.yml"}.CheckMachineKeys
	}
	ctx, cancel := context.WithTimeout(ctx, refusedLoginTimeout)
	defer cancel()
	result, err := check(ctx, dialed.incusProject, dialed.machine, dialed.loginUser)
	if err != nil {
		verboseCLI(config, "refused login: could not ask %s for its %s state: %v", dialed.machine, tenant.MachineKeysFixupName, err)
		return ""
	}
	reference := dialed.project + ":" + dialed.machine
	enrol := "sc fix " + reference + " --only ssh-key"
	if result.State == tenant.MachineKeysEffective {
		return fmt.Sprintf("%s reads the Tenant Authorized Keys from %s and refused the key this CLI offers, so that key is not among them.\n  publish it: sc login\n  or enrol it on this Machine alone: %s",
			currentMachinePath(config, dialed.project, dialed.machine), tenant.SCKeysPath, enrol)
	}
	state := string(result.State)
	if result.Detail != "" {
		state += ": " + result.Detail
	}
	// The fixup runs over SSH, which is what just failed: the key comes first.
	return fmt.Sprintf("%s does not read the Tenant Authorized Keys from %s (%s), so only a key in its ~/.ssh/authorized_keys logs in.\n  enrol this CLI's key through Incus: %s\n  then repair: %s",
		currentMachinePath(config, dialed.project, dialed.machine), tenant.SCKeysPath, state, enrol, result.State.Repair(config.adminConfig.Tenant, reference))
}

// cachedIncusProject is the Incus project of a cache-dialed Machine, "" when
// the cached summary does not carry the tenant's infra project.
func cachedIncusProject(summary tenant.Summary, project string) string {
	if strings.TrimSpace(summary.InfraProject) == "" {
		return ""
	}
	return summary.V2IncusProjectName(project)
}
