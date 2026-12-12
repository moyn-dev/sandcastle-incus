package incusx

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// machineKeyExecTimeout bounds one script run in one Machine, so a Machine
// whose agent hangs does not hold up the rest of the fleet.
const machineKeyExecTimeout = 2 * time.Minute

type machineKeyExecServer interface {
	ExecInstance(instanceName string, exec api.InstanceExecPost, args *incus.InstanceExecArgs) (incus.Operation, error)
}

// runMachineKeyScript runs the check, or the apply, as root in one Machine
// through the Incus API and reads the state it reports.
func runMachineKeyScript(ctx context.Context, server machineKeyExecServer, machine string, loginUser string, apply bool) (tenant.MachineKeyCheck, error) {
	setup, err := tenant.NewSSHDKeysSetup(loginUser)
	if err != nil {
		return tenant.MachineKeyCheck{}, err
	}
	script := setup.CheckScript()
	if apply {
		script = setup.ApplyScript()
	}
	var stdout, stderr bytes.Buffer
	dataDone := make(chan bool)
	op, err := server.ExecInstance(machine, api.InstanceExecPost{
		Command:   []string{"/bin/sh", "-c", script},
		WaitForWS: true,
	}, &incus.InstanceExecArgs{Stdin: strings.NewReader(""), Stdout: &stdout, Stderr: &stderr, DataDone: dataDone})
	if err != nil {
		return tenant.MachineKeyCheck{}, err
	}
	if err := waitMachineKeyExec(ctx, op); err != nil {
		return tenant.MachineKeyCheck{}, err
	}
	<-dataDone
	check, parseErr := tenant.ParseMachineKeyCheck(stdout.String())
	if parseErr != nil {
		output := strings.TrimSpace(stdout.String() + "\n" + stderr.String())
		return tenant.MachineKeyCheck{}, fmt.Errorf("%w (exit %d): %s", parseErr, execReturnCode(op), output)
	}
	return check, nil
}

// waitMachineKeyExec waits for one script for at most machineKeyExecTimeout.
// A script that is given up on is cancelled: left alone it keeps its shell
// in the Machine and the lock on ~/.ssh.
func waitMachineKeyExec(ctx context.Context, op incus.Operation) error {
	ctx, cancel := context.WithTimeout(ctx, machineKeyExecTimeout)
	defer cancel()
	err := op.WaitContext(ctx)
	if err != nil && ctx.Err() != nil {
		_ = op.Cancel()
	}
	return err
}

// convergeMachineKeys checks one running Machine and, unless checkOnly,
// applies the sshd setup when the check says it is missing.
func convergeMachineKeys(ctx context.Context, server machineKeyExecServer, machine string, loginUser string, checkOnly bool) (state tenant.MachineKeyCheck, before tenant.MachineKeyState) {
	unknown := func(err error) tenant.MachineKeyCheck {
		return tenant.MachineKeyCheck{State: tenant.MachineKeysUnknown, Detail: err.Error()}
	}
	check, err := runMachineKeyScript(ctx, server, machine, loginUser, false)
	if err != nil {
		return unknown(err), ""
	}
	if checkOnly || (check.State != tenant.MachineKeysNotInstalled && check.State != tenant.MachineKeysNotEffective) {
		return check, ""
	}
	applied, err := runMachineKeyScript(ctx, server, machine, loginUser, true)
	if err != nil {
		return unknown(err), check.State
	}
	return applied, check.State
}

// machineKeyPass is what one walk over a tenant's Machines does in each
// running one.
type machineKeyPass struct {
	loginUser string
	// readSSHD: read the Machine Key State. A revoke's strip does not.
	readSSHD bool
	// installSSHD: install the sshd setup where the check says it is missing.
	installSSHD bool
	// strip builds the tenant's strip for the next Machine. It is nil when
	// the list could not be built; no Machine is then asked about revoked
	// keys.
	strip func() (tenant.KeyStrip, error)
	// remove: take the revoked keys out. Without it they are counted.
	remove bool
	// countUnmanaged: while the tenant has no revoked key, still count each
	// Machine's unmanaged lines. Without it such a Machine is not entered.
	countUnmanaged bool
}

func (p machineKeyPass) revokedKeys(ctx context.Context, server machineKeyExecServer, status *tenant.MachineKeyStatus) {
	strip, err := p.strip()
	if err != nil {
		status.RevokedKeysError = err.Error()
		return
	}
	if strip.Revoked() == 0 {
		if !p.countUnmanaged {
			return
		}
		// Nothing can be removed, so a Machine that cannot run the script,
		// one made from an image without awk for example, fails nothing.
		report, err := runKeyStripScript(ctx, server, status.Machine, strip, false)
		if err != nil {
			status.RevokedKeysNote = err.Error()
			return
		}
		status.RevokedKeys = report
		return
	}
	report, err := runKeyStripScript(ctx, server, status.Machine, strip, p.remove)
	status.RevokedKeys = report
	if err != nil {
		status.RevokedKeysError = err.Error()
	}
}

// MigrateMachineKeys makes sshd on the Machines of the named tenants, or of
// every tenant of the install when none is named, read the Tenant Authorized
// Keys from the sc-keys volume, and removes the tenants' revoked keys from
// the Machines. It publishes the keys first, because the setup is only
// installed where the volume is mounted, then checks every running Machine of
// every app project, installs the sshd setup where it is missing and strips
// the keys on the tenant's strip list. It writes no key into a Machine. With
// checkOnly nothing is published, installed or removed, and the revoked keys
// are counted. Stopped and bare Machines are listed and never fail the run;
// any other Machine that is not settled afterwards does, after every Machine
// was tried.
//
// A tenant whose facts or tombstones cannot be read is still set up, and none
// of its Machines loses a key.
func (c TenantCreator) MigrateMachineKeys(ctx context.Context, installPrefix string, tenants []string, checkOnly bool) ([]tenant.KeyPublication, []tenant.MachineKeyStatus, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, nil, err
	}
	publications, publishErr := c.PublishAuthorizedKeys(ctx, installPrefix, tenants, checkOnly)
	statuses := []tenant.MachineKeyStatus{}
	failed := []error{publishErr}
	for _, publication := range publications {
		pass := machineKeyPass{loginUser: publication.LoginUser, readSSHD: true, installSSHD: !checkOnly, remove: !checkOnly, countUnmanaged: true}
		stored := storedKeyStrip(server, installPrefix, publication.Tenant)
		if _, err := stored(); err != nil {
			failed = append(failed, err)
		} else {
			pass.strip = stored
		}
		notAsked := 0
		for _, project := range publication.Projects {
			rows, skipped, err := migrateProjectMachineKeys(ctx, server.UseProject(project.IncusProject), publication.Tenant, project.IncusProject, pass)
			if err != nil {
				failed = append(failed, err)
			}
			statuses = append(statuses, rows...)
			notAsked += skipped
		}
		failed = append(failed, notAskedErr(ctx, publication.Tenant, notAsked))
	}
	unsettled := 0
	for _, status := range statuses {
		if !status.State.Settled() {
			unsettled++
		}
	}
	if unsettled > 0 {
		failed = append(failed, fmt.Errorf("%d Machine(s) do not read the Tenant Authorized Keys from %s", unsettled, tenant.SCKeysPath))
	}
	failed = append(failed, revokedKeysErr(statuses))
	return publications, statuses, errors.Join(failed...)
}

// migrateProjectMachineKeys reports every Machine of one app project. One
// failing Machine does not stop the others. Once ctx has ended no further
// Machine is entered; notAsked counts the running ones that were left out.
func migrateProjectMachineKeys(ctx context.Context, resource TenantResourceServer, tenantName string, incusProject string, pass machineKeyPass) (statuses []tenant.MachineKeyStatus, notAsked int, err error) {
	instances, err := resource.GetInstances(api.InstanceTypeAny)
	if err != nil {
		return nil, 0, fmt.Errorf("list Machines in %s: %w", incusProject, err)
	}
	for _, instance := range instances {
		if !isScratchMigrationCandidate(instance) {
			continue
		}
		status := tenant.MachineKeyStatus{Tenant: tenantName, IncusProject: incusProject, Machine: instance.Name, Type: instance.Type}
		switch {
		case instanceIsBareV2(instance.Config):
			status.State = tenant.MachineKeysBare
		case instance.StatusCode != api.Running:
			status.State, status.Detail = tenant.MachineKeysStopped, strings.ToLower(instance.Status)
		case ctx.Err() != nil:
			notAsked++
			continue
		default:
			status.State = tenant.MachineKeysRunning
			if pass.readSSHD {
				var check tenant.MachineKeyCheck
				check, status.Before = convergeMachineKeys(ctx, resource, instance.Name, pass.loginUser, !pass.installSSHD)
				status.State, status.Detail = check.State, check.Detail
			}
			if pass.strip != nil {
				pass.revokedKeys(ctx, resource, &status)
			}
		}
		statuses = append(statuses, status)
	}
	return statuses, notAsked, nil
}

// CheckMachineKeys reads one running Machine's state through the tenant's
// own restricted Incus API, changing nothing. `sc connect` calls it after a
// refused login, when SSH itself is what failed.
func (r MachineSSHKeyReconciler) CheckMachineKeys(ctx context.Context, incusProject string, machine string, loginUser string) (tenant.MachineKeyCheck, error) {
	server, err := r.server()
	if err != nil {
		return tenant.MachineKeyCheck{}, err
	}
	return runMachineKeyScript(ctx, server.UseProject(incusProject), machine, loginUser, false)
}
