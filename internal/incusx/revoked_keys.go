package incusx

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net/http"
	"slices"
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
// that is about to be stored. A stored record that cannot be read does not
// stop the removal: the readable entries are kept and the loss is warned
// about, because a revoke that fails on its bookkeeping revokes nothing.
func (c TenantCreator) recordRemovedKeys(tenantName string, config map[string]string, removal removedKeys) {
	removed, err := tenant.ReadableRemovedKeys(config[meta.KeyV2RemovedKeys])
	if err != nil {
		c.warn(fmt.Sprintf("tenant %s: %v. The record is rewritten with the %d tombstone(s) that could be read; "+
			"a key that was only in the lost part is no longer removed from Machines and shows as an unmanaged line in `sc-adm tenant keys-migrate --check %s`",
			tenantName, err, len(removed), tenantName))
	}
	removed, dropped := removed.Record(removedKeysNow(), removal.origin, removal.keys...)
	for _, entry := range dropped {
		c.warn(fmt.Sprintf("tenant %s: the removed-keys record is full (%d keys); the oldest tombstone, %s (%s, removed %s), was dropped. "+
			"A Machine that still carries that key is no longer cleaned; `sc-adm tenant keys-migrate --check %s` reports the key as an unmanaged line",
			tenantName, tenant.MaxRemovedKeys, tenant.SSHKeyFingerprint(entry.Key), entry.Origin, entry.At.Format(time.RFC3339), tenantName))
	}
	setOrDelete(config, meta.KeyV2RemovedKeys, removed.Format())
}

// leavingMemberKeys is every key a leaving or suspended member may have on
// the tenant's Machines. The Personal Tenant's keys are what the profiles
// baked. loginKeys is what the caller knows the per-Machine key write used
// (the Auth App's users table), which can differ from the Personal Tenant
// and is all there is once that tenant is deleted. Without a Personal Tenant
// the member's section of the tenant's published key files is read as well:
// it holds the keys of the last publication before the tenant went.
//
// A member for whom nothing is found is warned about, never passed over: a
// key of theirs stays on the Machines and nothing will remove it.
func (c TenantCreator) leavingMemberKeys(server TenantCreateServer, tenantName string, infraProject string, infraConfig map[string]string, member string, personal []string, hasPersonalTenant bool, loginKeys []string) removedKeys {
	keys := append(slices.Clone(personal), loginKeys...)
	if !hasPersonalTenant {
		keys = append(keys, publishedMemberKeys(server, tenantName, infraProject, infraConfig, member)...)
	}
	if recordable, _ := tenant.RemovedKeys(nil).Record(removedKeysNow(), "", keys...); len(recordable) == 0 {
		c.warn(fmt.Sprintf("tenant %s: NO KEY OF %s WAS REVOKED ON THE MACHINES. The member has no Personal Tenant on this install, no recorded login key and no section in the published key file, "+
			"so no key of theirs is known. A key of theirs in ~/.ssh/authorized_keys on a Machine still logs in. `sc-adm tenant keys-migrate --check %s` lists it as an unmanaged line; "+
			"`sc-adm tenant remove-ssh-key %s <key>` then removes it from every Machine", tenantName, member, tenantName, tenantName))
	}
	return removedKeys{origin: tenant.RemovedKeyOriginMember(member), keys: keys}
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
// rewrite one, and its report of the other file comes back with the error.
func runKeyStripScript(ctx context.Context, server machineKeyExecServer, machine string, strip tenant.KeyStrip, remove bool) (*tenant.RevokedKeysReport, error) {
	var stdout, stderr bytes.Buffer
	dataDone := make(chan bool)
	op, err := server.ExecInstance(machine, api.InstanceExecPost{
		Command:   strip.Command(remove),
		WaitForWS: true,
	}, &incus.InstanceExecArgs{Stdin: strings.NewReader(strip.Input()), Stdout: &stdout, Stderr: &stderr, DataDone: dataDone})
	if err != nil {
		return nil, err
	}
	if err := waitMachineKeyExec(ctx, op); err != nil {
		return nil, err
	}
	<-dataDone
	report, err := tenant.ParseRevokedKeysReport(stdout.String())
	code := execReturnCode(op)
	if err != nil {
		output := strings.TrimSpace(stdout.String() + "\n" + stderr.String())
		return nil, fmt.Errorf("%w (exit %d): %s", err, code, output)
	}
	if code != 0 {
		return &report, fmt.Errorf("the Machine's files were not all read or rewritten (exit %d): %s", code, strings.TrimSpace(stderr.String()))
	}
	return &report, nil
}

// keyPublishRounds bounds how often a strip publishes when the facts change
// under it.
const keyPublishRounds = 3

// publishStoredKeys publishes the set the stored facts derive to and returns
// the tenant's infra project. The facts are read again after every
// publication: a grant stored while the files were written has published a
// newer set, which this run then replaced with its older one, and a granted
// key missing from the file locks its holder out of every Machine whose
// ~/.ssh does not carry it.
func publishStoredKeys(server TenantCreateServer, installPrefix string, tenantName string) (infraProject string, infra *api.Project, published error, err error) {
	var last tenant.KeySetID
	for round := 0; ; round++ {
		infraProject, infra, _, err = tenantV2Infra(server, installPrefix, tenantName)
		if err != nil {
			return "", nil, nil, err
		}
		keys, _, err := tenantKeyStrip(server, installPrefix, tenantName, infra.Config)
		if err != nil {
			return "", nil, nil, err
		}
		if round > 0 && keys.ID() == last {
			return infraProject, infra, published, nil
		}
		if round == keyPublishRounds {
			return infraProject, infra, fmt.Errorf("tenant %s: the keys changed %d times while they were published; publish them with: sc-adm tenant keys-sync %s", tenantName, round, tenantName), nil
		}
		publication, err := publishTenantKeys(server, tenantName, infraProject, infra.Config[keyV2Pool], keys, nil, false)
		if err == nil {
			err = publication.Err()
		}
		published = nil
		if err != nil {
			published = fmt.Errorf("tenant %s: the revoked keys are still published in a project (repair: sc-adm tenant keys-sync %s): %w", tenantName, tenantName, err)
		}
		last = keys.ID()
	}
}

// storedKeyStrip builds the tenant's strip from the facts and tombstones as
// they are stored at the call. A fleet run calls it for every Machine: the
// run takes minutes, and a list built at its start would remove a key that
// was granted since.
func storedKeyStrip(server TenantCreateServer, installPrefix string, tenantName string) func() (tenant.KeyStrip, error) {
	return func() (tenant.KeyStrip, error) {
		_, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
		if err != nil {
			return tenant.KeyStrip{}, err
		}
		_, strip, err := tenantKeyStrip(server, installPrefix, tenantName, infra.Config)
		return strip, err
	}
}

// StripRevokedKeys removes the tenant's revoked keys from the login user's
// authorized_keys files on every running Machine of every app project, and
// reports each Machine. It is the last step of every revoke, after the fact
// and its tombstone are stored. It publishes the key file once more first:
// the revoke only warned when its own publication failed, and a revoked key
// that is still published logs in whatever the strip removes. The sshd setup
// is not read, so a Machine costs one exec, and none while the tenant has no
// revoked key. Stopped Machines are listed; the next `sc-adm tenant
// keys-migrate` cleans them once they run. One failing Machine does not stop
// the others, and the error counts the Machines that still hold a revoked
// key or could not be asked.
//
// When ctx ends the run stops before the next Machine. The rows so far are
// returned, and the error says how many running Machines were not asked.
func (c TenantCreator) StripRevokedKeys(ctx context.Context, installPrefix string, tenantName string) ([]tenant.MachineKeyStatus, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	infraProject, infra, published, err := publishStoredKeys(server, installPrefix, tenantName)
	if err != nil {
		return nil, err
	}
	projects, err := tenantKeyProjects(server, tenantName, infraProject)
	if err != nil {
		return nil, err
	}
	failed := []error{published}
	pass := machineKeyPass{
		loginUser: firstNonEmpty(infra.Config[keyV2User], tenant.DefaultV2UnixUser),
		strip:     storedKeyStrip(server, installPrefix, tenantName),
		remove:    true,
	}
	statuses := []tenant.MachineKeyStatus{}
	notAsked := 0
	for _, incusProject := range projects {
		rows, skipped, err := migrateProjectMachineKeys(ctx, server.UseProject(incusProject), tenantName, incusProject, pass)
		if err != nil {
			failed = append(failed, err)
		}
		statuses = append(statuses, rows...)
		notAsked += skipped
	}
	return statuses, errors.Join(append(failed, revokedKeysErr(statuses), notAskedErr(ctx, tenantName, notAsked))...)
}

// notAskedErr is the one line a run that ran out of time leaves, in place of
// a failure per Machine.
func notAskedErr(ctx context.Context, tenantName string, notAsked int) error {
	if notAsked == 0 {
		return nil
	}
	return fmt.Errorf("tenant %s: the run was stopped (%v) before %d running Machine(s) were asked", tenantName, context.Cause(ctx), notAsked)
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
// ResumeUserV2 restores exactly what was there. loginKeys is the user's key
// as the caller knows it; see leavingMemberKeys.
//
// The user's own Personal Tenant is not touched beyond the fact: its Machines
// keep the user's keys, as they did before.
//
// Every step can be repeated, and a repeat tombstones again whatever it
// finds stored. A run that failed half way is completed by the next one, and
// the error names the tenants whose tombstones are not stored. A tenant that
// stored them and then failed to render is in Suspension.Unrendered instead:
// the user is suspended there, and what failed is a matter of that tenant.
func (c TenantCreator) SuspendUserV2(_ context.Context, installPrefix string, userKey string, loginKeys ...string) (tenant.Suspension, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return tenant.Suspension{}, err
	}
	userKey = strings.ToLower(strings.TrimSpace(userKey))
	if _, err := c.setUserSuspended(server, installPrefix, userKey, true); err != nil {
		return tenant.Suspension{}, err
	}
	personal, _, err := readMemberKeys(server, installPrefix, []string{userKey})
	if err != nil {
		return tenant.Suspension{}, err
	}
	var personalKeys []string
	for _, member := range personal {
		personalKeys = member.Keys
	}
	tenants, err := sharedTenantsOf(server, installPrefix, userKey)
	if err != nil {
		return tenant.Suspension{}, err
	}
	suspension := tenant.Suspension{Tenants: tenants}
	var failed, unrendered []error
	for _, tenantName := range tenants {
		infraProject, infra, etag, err := tenantV2Infra(server, installPrefix, tenantName)
		if err != nil {
			failed = append(failed, fmt.Errorf("suspend %s in tenant %s: %w", userKey, tenantName, err))
			continue
		}
		removal := c.leavingMemberKeys(server, tenantName, infraProject, infra.Config, userKey, personalKeys, len(personal) > 0, loginKeys)
		switch config, err := c.updateTenantInfraV2(server, tenantName, infraProject, infra, etag, keyV2Members, infra.Config[keyV2Members], removal); {
		case err != nil && config != nil:
			unrendered = append(unrendered, fmt.Errorf("tenant %s: %w", tenantName, err))
		case err != nil:
			failed = append(failed, fmt.Errorf("suspend %s in tenant %s: %w", userKey, tenantName, err))
		}
	}
	suspension.Unrendered = errors.Join(unrendered...)
	return suspension, errors.Join(failed...)
}

// UserSuspendedV2 reports whether the user's keys are suspended. The
// per-Machine key write asks before it writes a member's key into a Shared
// Tenant: that write knows nothing of the Tenant Authorized Keys, and it
// would put a key back that the allowlist removal has just taken out.
func (c TenantCreator) UserSuspendedV2(_ context.Context, installPrefix string, userKey string) (bool, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return false, err
	}
	personal, _, err := readMemberKeys(server, installPrefix, []string{userKey})
	if err != nil {
		return false, err
	}
	return len(personal) > 0 && personal[0].Suspended, nil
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
