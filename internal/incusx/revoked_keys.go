package incusx

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"time"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// A revoke that reaches the Machines (ADR-0039). Every removal of a key
// stores a tombstone on the tenant's infra project with the same write that
// removes the fact. The publication then drops the key from the key file, and
// a strip takes it out of ~/.ssh/authorized_keys on every running Machine.
// The strip list is the tombstones minus the set the facts derive to today,
// so a strip cannot remove a key that is granted, and it needs no knowledge
// of how a line got into the file.

var removedKeysNow = time.Now

// removedKeys is the keys one removal takes out of a tenant's facts.
type removedKeys struct {
	origin string
	keys   []string
}

// recordRemovedKeys adds the removal's tombstones to an infra project config
// that is about to be stored.
func (c TenantCreator) recordRemovedKeys(tenantName string, config map[string]string, removal removedKeys) error {
	removed, err := tenant.ParseRemovedKeys(config[meta.KeyV2RemovedKeys])
	if err != nil {
		return fmt.Errorf("tenant %s: %w", tenantName, err)
	}
	removed, dropped := removed.Record(removedKeysNow(), removal.origin, removal.keys...)
	for _, entry := range dropped {
		c.warn(fmt.Sprintf("tenant %s: the removed-keys record is full (%d keys); the oldest tombstone, %s (%s, removed %s), was dropped. "+
			"A Machine that still carries that key is no longer cleaned; `sc-adm tenant keys-migrate --check %s` reports the key as an unmanaged line",
			tenantName, tenant.MaxRemovedKeys, tenant.SSHKeyFingerprint(entry.Key), entry.Origin, entry.At.Format(time.RFC3339), tenantName))
	}
	setOrDelete(config, meta.KeyV2RemovedKeys, removed.Format())
	return nil
}

func setOrDelete(config map[string]string, key string, value string) {
	if value == "" {
		delete(config, key)
		return
	}
	config[key] = value
}

// forgetRegrantedKeys deletes the tombstones of keys the tenant's set
// authorizes again. It runs on every render, because a key can come back
// without a write to this tenant: a member's key lives on the member's
// Personal Tenant. A failure is left for the next render; until then the
// tombstone is inert, since a strip list never holds a key of the set.
//
// The set is derived from the project as it is read here, not from the facts
// the render started with: a revoke stored in between would otherwise lose
// the tombstone it has just written, because the render still saw its key as
// granted. A revoke stored after this read changes the ETag and the update
// fails.
func (c TenantCreator) forgetRegrantedKeys(server TenantCreateServer, infraProject string) {
	infra, etag, err := server.GetProject(infraProject)
	if err != nil || infra == nil {
		return
	}
	removed, err := tenant.ParseRemovedKeys(infra.Config[meta.KeyV2RemovedKeys])
	if err != nil || len(removed) == 0 {
		return
	}
	facts, err := readKeyFacts(server, infra.Config[keyV2Prefix], infra.Config)
	if err != nil {
		return
	}
	kept := removed.Without(tenant.DeriveAuthorizedKeys(facts))
	if len(kept) == len(removed) {
		return
	}
	put := infra.Writable()
	setOrDelete(put.Config, meta.KeyV2RemovedKeys, kept.Format())
	c.log(fmt.Sprintf("forget %d tombstone(s) of keys that are granted again on %s", len(removed)-len(kept), infraProject))
	if err := server.UpdateProject(infraProject, put, etag); err != nil {
		c.log("tombstones of " + infraProject + " not updated, the next render retries: " + err.Error())
	}
}

// tenantKeyStrip builds the strip of one tenant from its infra project
// config. Any fact or tombstone that cannot be read is an error: without the
// current set nobody knows which keys are still granted, so nothing may be
// removed.
func tenantKeyStrip(server TenantCreateServer, installPrefix string, tenantName string, infraConfig map[string]string) (tenant.AuthorizedKeys, tenant.KeyStrip, error) {
	noStrip := func(err error) (tenant.AuthorizedKeys, tenant.KeyStrip, error) {
		return tenant.AuthorizedKeys{}, tenant.KeyStrip{}, fmt.Errorf("tenant %s: no key is removed from any Machine, because the keys that are still granted cannot be told: %w", tenantName, err)
	}
	facts, err := readKeyFacts(server, installPrefix, infraConfig)
	if err != nil {
		return noStrip(err)
	}
	removed, err := tenant.ParseRemovedKeys(infraConfig[meta.KeyV2RemovedKeys])
	if err != nil {
		return noStrip(err)
	}
	keys := tenant.DeriveAuthorizedKeys(facts)
	strip, err := tenant.NewKeyStrip(keys.LoginUser(), keys.StripList(removed))
	if err != nil {
		return noStrip(err)
	}
	return keys, strip, nil
}

// runKeyStripScript counts, or with remove takes out, the revoked keys in one
// Machine. A Machine that still holds one afterwards is a report, not an
// error. An error means the Machine gave no report, or one that does not
// cover every file: the script exits non-zero when it could not read or
// rewrite one.
func runKeyStripScript(ctx context.Context, server machineKeyExecServer, machine string, strip tenant.KeyStrip, remove bool) (tenant.RevokedKeysReport, error) {
	var stdout, stderr bytes.Buffer
	dataDone := make(chan bool)
	op, err := server.ExecInstance(machine, api.InstanceExecPost{
		Command:   strip.Command(remove),
		WaitForWS: true,
	}, &incus.InstanceExecArgs{Stdin: strings.NewReader(strip.Input()), Stdout: &stdout, Stderr: &stderr, DataDone: dataDone})
	if err != nil {
		return tenant.RevokedKeysReport{}, err
	}
	ctx, cancel := context.WithTimeout(ctx, machineKeyExecTimeout)
	defer cancel()
	if err := op.WaitContext(ctx); err != nil {
		return tenant.RevokedKeysReport{}, err
	}
	<-dataDone
	report, err := tenant.ParseRevokedKeysReport(stdout.String())
	code := execReturnCode(op)
	if err == nil && code != 0 {
		err = errors.New("the Machine's files were not all read or rewritten")
	}
	if err != nil {
		output := strings.TrimSpace(stdout.String() + "\n" + stderr.String())
		return tenant.RevokedKeysReport{}, fmt.Errorf("%w (exit %d): %s", err, code, output)
	}
	return report, nil
}

// StripRevokedKeys removes the tenant's revoked keys from the login user's
// authorized_keys files on every running Machine of every app project, and
// reports each Machine. It is the last step of every revoke, after the fact
// and its tombstone are stored. It publishes the key file once more first:
// the revoke only warned when its own publication failed, and a revoked key
// that is still published logs in whatever the strip removes. The sshd setup
// is only read, never installed. Stopped Machines are listed; the next
// `sc-adm tenant keys-migrate` cleans them once they run. One failing Machine
// does not stop the others, and the error counts the Machines that still hold
// a revoked key or could not be asked.
func (c TenantCreator) StripRevokedKeys(ctx context.Context, installPrefix string, tenantName string) ([]tenant.MachineKeyStatus, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return nil, err
	}
	keys, strip, err := tenantKeyStrip(server, installPrefix, tenantName, infra.Config)
	if err != nil {
		return nil, err
	}
	projects, err := tenantKeyProjects(server, tenantName, infraProject)
	if err != nil {
		return nil, err
	}
	var failed []error
	publication, err := publishTenantKeys(server, tenantName, infraProject, infra.Config[keyV2Pool], keys, nil, false)
	if err == nil {
		err = publication.Err()
	}
	if err != nil {
		failed = append(failed, fmt.Errorf("tenant %s: the revoked keys are still published in a project (repair: sc-adm tenant keys-sync %s): %w", tenantName, tenantName, err))
	}
	pass := machineKeyPass{loginUser: firstNonEmpty(infra.Config[keyV2User], tenant.DefaultV2UnixUser), strip: &strip, remove: true}
	statuses := []tenant.MachineKeyStatus{}
	for _, incusProject := range projects {
		rows, err := migrateProjectMachineKeys(ctx, server.UseProject(incusProject), tenantName, incusProject, pass)
		if err != nil {
			failed = append(failed, err)
		}
		statuses = append(statuses, rows...)
	}
	return statuses, errors.Join(append(failed, revokedKeysErr(statuses))...)
}

// revokedKeysErr counts the Machines a strip did not clean.
func revokedKeysErr(statuses []tenant.MachineKeyStatus) error {
	left := 0
	for _, status := range statuses {
		if !status.RevokedKeysSettled() {
			left++
		}
	}
	if left == 0 {
		return nil
	}
	return fmt.Errorf("%d Machine(s) still hold a revoked key in ~/.ssh or could not be asked", left)
}

// SuspendUserV2 makes a user's keys grant nothing in the Shared Tenants that
// list the user as a member, and returns those tenants. It is the key half of
// taking a user off the Login Allowlist: the suspended fact goes on the
// user's Personal Tenant first, then every Shared Tenant tombstones the keys
// and renders and publishes without them. The membership itself stays, so
// ResumeUserV2 restores exactly what was there.
//
// The user's own Personal Tenant is not touched beyond the fact: its Machines
// keep the user's keys, as they did before.
//
// Every step can be repeated. A run that failed half way is completed by the
// next one, and the error names the tenants that are not done.
func (c TenantCreator) SuspendUserV2(_ context.Context, installPrefix string, userKey string) ([]string, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	userKey = strings.ToLower(strings.TrimSpace(userKey))
	if _, err := c.setUserSuspended(server, installPrefix, userKey, true); err != nil {
		return nil, err
	}
	keys, missing, err := readMemberKeys(server, installPrefix, []string{userKey})
	if err != nil {
		return nil, err
	}
	if len(missing) > 0 || len(keys) == 0 {
		return nil, nil
	}
	tenants, err := sharedTenantsOf(server, installPrefix, userKey)
	if err != nil {
		return nil, err
	}
	var failed []error
	for _, tenantName := range tenants {
		infraProject, infra, etag, err := tenantV2Infra(server, installPrefix, tenantName)
		if err == nil {
			_, err = c.updateTenantInfraV2(server, tenantName, infraProject, infra, etag, keyV2Members, infra.Config[keyV2Members],
				removedKeys{origin: tenant.RemovedKeyOriginMember(userKey), keys: keys[0].Keys})
		}
		if err != nil {
			failed = append(failed, fmt.Errorf("suspend %s in tenant %s: %w", userKey, tenantName, err))
		}
	}
	return tenants, errors.Join(failed...)
}

// ResumeUserV2 ends a suspension: it deletes the fact and renders and
// publishes every Shared Tenant that lists the user, which also forgets the
// user's tombstones there. It returns those tenants, none when the user was
// not suspended, so calling it at every login costs one project read.
//
// A Shared Tenant whose render fails is in the error and is rendered again by
// the user's next login, which renders every Shared Tenant of a member.
func (c TenantCreator) ResumeUserV2(_ context.Context, installPrefix string, userKey string) ([]string, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	userKey = strings.ToLower(strings.TrimSpace(userKey))
	changed, err := c.setUserSuspended(server, installPrefix, userKey, false)
	if err != nil || !changed {
		return nil, err
	}
	tenants, err := sharedTenantsOf(server, installPrefix, userKey)
	if err != nil {
		return nil, err
	}
	var failed []error
	for _, tenantName := range tenants {
		infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
		if err == nil {
			err = c.renderTenantProfilesV2(server, tenantName, infraProject, infra.Config, nil)
		}
		if err != nil {
			failed = append(failed, fmt.Errorf("resume %s in tenant %s: %w", userKey, tenantName, err))
		}
	}
	return tenants, errors.Join(failed...)
}

// setUserSuspended writes or deletes the suspended fact on a user's Personal
// Tenant and reports whether it changed. A user without a Personal Tenant has
// no keys to suspend.
func (c TenantCreator) setUserSuspended(server TenantCreateServer, installPrefix string, userKey string, suspended bool) (bool, error) {
	infraProject, err := naming.V2TenantInfraProjectName(normalizeInstallPrefix(installPrefix), userKey)
	if err != nil {
		return false, nil
	}
	infra, etag, err := server.GetProject(infraProject)
	if api.StatusErrorCheck(err, http.StatusNotFound) {
		return false, nil
	}
	if err != nil {
		return false, fmt.Errorf("read the Personal Tenant %s: %w", infraProject, err)
	}
	if !meta.IsManaged(infra.Config) || infra.Config[meta.KeyKind] != meta.KindInfra {
		return false, nil
	}
	if (strings.TrimSpace(infra.Config[meta.KeyV2Suspended]) != "") == suspended {
		return false, nil
	}
	put := infra.Writable()
	value := ""
	if suspended {
		value = removedKeysNow().UTC().Format(time.RFC3339)
	}
	setOrDelete(put.Config, meta.KeyV2Suspended, value)
	c.log("update " + meta.KeyV2Suspended + " on " + infraProject)
	if err := server.UpdateProject(infraProject, put, etag); err != nil {
		return false, fmt.Errorf("store %s on %s: %w", meta.KeyV2Suspended, infraProject, err)
	}
	return true, nil
}

// sharedTenantsOf lists the tenants of the install that name userKey as a
// Tenant Member, sorted.
func sharedTenantsOf(server TenantCreateServer, installPrefix string, userKey string) ([]string, error) {
	tenants, err := installTenants(server, installPrefix)
	if err != nil {
		return nil, err
	}
	var shared []string
	for _, tenantName := range tenants {
		_, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
		if err != nil {
			return nil, err
		}
		for _, member := range meta.ParseMembers(infra.Config[keyV2Members]) {
			if member == userKey {
				shared = append(shared, tenantName)
			}
		}
	}
	return shared, nil
}
