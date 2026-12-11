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
	ctx, cancel := context.WithTimeout(ctx, machineKeyExecTimeout)
	defer cancel()
	if err := op.WaitContext(ctx); err != nil {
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
	// installSSHD: install the sshd setup where the check says it is missing.
	// Without it the sshd state is only read.
	installSSHD bool
	// strip is nil when the tenant's strip list could not be built; no
	// Machine is then asked about revoked keys.
	strip *tenant.KeyStrip
	// remove: take the revoked keys out. Without it they are counted.
	remove bool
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
		pass := machineKeyPass{loginUser: publication.LoginUser, installSSHD: !checkOnly, remove: !checkOnly}
		_, infra, _, err := tenantV2Infra(server, installPrefix, publication.Tenant)
		if err == nil {
			var strip tenant.KeyStrip
			if _, strip, err = tenantKeyStrip(server, installPrefix, publication.Tenant, infra.Config); err == nil {
				pass.strip = &strip
			}
		}
		if err != nil {
			failed = append(failed, err)
		}
		for _, project := range publication.Projects {
			rows, err := migrateProjectMachineKeys(ctx, server.UseProject(project.IncusProject), publication.Tenant, project.IncusProject, pass)
			if err != nil {
				failed = append(failed, err)
			}
			statuses = append(statuses, rows...)
		}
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
// failing Machine does not stop the others.
func migrateProjectMachineKeys(ctx context.Context, resource TenantResourceServer, tenantName string, incusProject string, pass machineKeyPass) ([]tenant.MachineKeyStatus, error) {
	instances, err := resource.GetInstances(api.InstanceTypeAny)
	if err != nil {
		return nil, fmt.Errorf("list Machines in %s: %w", incusProject, err)
	}
	var statuses []tenant.MachineKeyStatus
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
		default:
			var check tenant.MachineKeyCheck
			check, status.Before = convergeMachineKeys(ctx, resource, instance.Name, pass.loginUser, !pass.installSSHD)
			status.State, status.Detail = check.State, check.Detail
			if pass.strip != nil {
				if report, err := runKeyStripScript(ctx, resource, instance.Name, *pass.strip, pass.remove); err != nil {
					status.RevokedKeysError = err.Error()
				} else {
					status.RevokedKeys = &report
				}
			}
		}
		statuses = append(statuses, status)
	}
	return statuses, nil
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
