package incusx

import (
	"fmt"
	"slices"
	"strings"
)

// KitchenAdmissionChange is what SetKitchenAdmission did to one Kitchen.
type KitchenAdmissionChange struct {
	Tenant    string `json:"tenant"`
	Project   string `json:"project"`
	Machine   string `json:"machine"`
	Previous  string `json:"previous"`
	Admission string `json:"admission"`
	Changed   bool   `json:"changed"`
}

// SetKitchenAdmission changes who the Kitchen of a tenant lets in, and only
// that: it rewrites KITCHEN_ADMISSION in the Kitchen's environment file,
// restarts the units that read it, and waits for /healthz. Everything else the
// Kitchen was deployed with stays, so the Auth App can run it for a Sandcastle
// Admin who holds no Incus certificate. A Kitchen that already has the mode is
// left alone, unless a run that wrote it failed before its restart. Network admission is refused while the Machine records a Machine
// Tunnel, as `kitchen deploy --admission network` refuses it.
func (c TenantCreator) SetKitchenAdmission(installPrefix, tenantName, admission string) (KitchenAdmissionChange, error) {
	admission = strings.ToLower(strings.TrimSpace(admission))
	if !slices.Contains(KitchenAdmissions, admission) {
		return KitchenAdmissionChange{}, fmt.Errorf("admission must be %s, got %q", strings.Join(KitchenAdmissions, " or "), admission)
	}
	server, err := c.resolveV2Server()
	if err != nil {
		return KitchenAdmissionChange{}, err
	}
	_, project, record, err := kitchenOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return KitchenAdmissionChange{}, err
	}
	psrv := server.UseProject(project)
	change := KitchenAdmissionChange{Tenant: tenantName, Project: project, Machine: record.Machine, Admission: admission}
	env, err := execSidecarCapture(psrv, record.Machine, "cat "+KitchenEnvPath)
	if err != nil {
		return change, fmt.Errorf("read the Kitchen's environment: %w", err)
	}
	change.Previous = orDefaultStr(kitchenEnvValues(env)[kitchenAdmissionEnv], KitchenDefaultAdmission)
	pending, err := execSidecarCapture(psrv, record.Machine, "[ ! -e "+kitchenRestartPendingPath+" ] || echo restart-pending")
	if err != nil {
		return change, fmt.Errorf("read the Kitchen's restart mark: %w", err)
	}
	restartPending := strings.TrimSpace(pending) == "restart-pending"
	if change.Previous == admission && !restartPending {
		return change, nil
	}
	if change.Previous != admission {
		if admission == "network" {
			if err := refuseNetworkWhilePublished(psrv, record.Project, record.Machine); err != nil {
				return change, err
			}
		}
		// The mark comes first: a run that fails after the write restarts on the next one.
		if err := execSidecar(psrv, record.Machine, "touch "+kitchenRestartPendingPath); err != nil {
			return change, fmt.Errorf("mark the Kitchen's restart pending: %w", err)
		}
		c.log("set " + kitchenAdmissionEnv + "=" + admission + " in " + project + "/" + record.Machine)
		file := applianceFile{KitchenEnvPath, []byte(withKitchenEnv(env, kitchenAdmissionEnv, admission)), 0o600}
		if err := writeApplianceFile(psrv, record.Machine, file); err != nil {
			return change, fmt.Errorf("write the Kitchen's environment: %w", err)
		}
		change.Changed = true
	}
	c.log("restart the Kitchen's units in " + record.Machine)
	if err := execSidecar(psrv, record.Machine, kitchenRestartScript()); err != nil {
		return change, fmt.Errorf("restart the Kitchen in %s/%s: %w", project, record.Machine, err)
	}
	if _, err := kitchenHealth(psrv, record.Machine, record.Hostname, 10); err != nil {
		return change, err
	}
	return change, nil
}

// withKitchenEnv sets one key of an environment file as kitchenEnv writes it,
// in place when the file has the key, else at the end, and keeps every other
// line as it was.
func withKitchenEnv(env, key, value string) string {
	line := key + "=" + kitchenEnvValue(value)
	lines := strings.Split(strings.TrimSuffix(env, "\n"), "\n")
	for i, existing := range lines {
		if k, _, ok := strings.Cut(strings.TrimSpace(existing), "="); ok && k == key {
			lines[i] = line
			return strings.Join(lines, "\n") + "\n"
		}
	}
	if len(lines) == 1 && lines[0] == "" {
		lines = nil
	}
	return strings.Join(append(lines, line), "\n") + "\n"
}
