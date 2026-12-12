package incusx

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"net/http"
	"strings"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// Shared Tenants (spec docs/spec/shared-tenants.md): a tenant's Tenant Members
// live on its infra project as meta.KeyV2Members, and every member's own
// login keys (read off the member's Personal Tenant, meta.KeyV2SSHKey) are
// rendered into the tenant's app-project profiles next to the tenant's own
// keys. Membership and keys are Tenant Metadata, so the admin CLI (direct
// Incus) and the Auth App (web grant, login-time key rotation) converge on the
// same state without a shared database.

// normalizeInstallPrefix maps the admin-facing prefix ("" / "sc") onto the
// v2 project prefix, mirroring every other v2 entry point.
func normalizeInstallPrefix(installPrefix string) string {
	installPrefix = strings.TrimSpace(installPrefix)
	if installPrefix == "" || installPrefix == naming.DefaultIncusProjectPrefix {
		return naming.V2IncusProjectPrefix
	}
	return installPrefix
}

// tenantV2Infra reads a tenant's infra project: its name, the project and the
// ETag a subsequent UpdateProject must present.
func tenantV2Infra(server TenantCreateServer, installPrefix string, tenantName string) (string, *api.Project, string, error) {
	if err := naming.ValidateTenantName(tenantName); err != nil {
		return "", nil, "", err
	}
	infraProject, err := naming.V2TenantInfraProjectName(normalizeInstallPrefix(installPrefix), tenantName)
	if err != nil {
		return "", nil, "", err
	}
	infra, etag, err := server.GetProject(infraProject)
	if err != nil {
		return "", nil, "", fmt.Errorf("tenant %q infra project %s not found: %w", tenantName, infraProject, err)
	}
	return infraProject, infra, etag, nil
}

// tenantV2AppProjects lists the short names of a tenant's app projects
// (<infra>-<short>), sorted.
func tenantV2AppProjects(server TenantCreateServer, tenantName string, infraProject string) ([]string, error) {
	names, err := tenantKeyProjects(server, tenantName, infraProject)
	if err != nil {
		return nil, err
	}
	projects := make([]string, 0, len(names))
	for _, name := range names {
		projects = append(projects, strings.TrimPrefix(name, infraProject+"-"))
	}
	return projects, nil
}

// MemberSSHKeysV2 returns each member's login keys as recorded on their
// Personal Tenant (meta.KeyV2SSHKey of <prefix>-<member>), keyed by member.
// Members without a Personal Tenant on this install are reported in `missing`
// rather than failing the whole read: a Shared Tenant's prerequisite is that
// every member has logged in here, and callers turn a missing member into the
// "run sc login first" refusal or a warning as suits them.
//
// A member whose Personal Tenant could not be read is neither: Incus did not
// say whether it exists. Such a member is in err and in neither result, and
// the other members are still read.
func MemberSSHKeysV2(server TenantCreateServer, installPrefix string, members []string) (keys map[string]string, missing []string, err error) {
	read, missing, err := readMemberKeys(server, installPrefix, members)
	keys = map[string]string{}
	for _, member := range read {
		keys[member.Member] = meta.FormatSSHKeys(member.Keys)
	}
	return keys, missing, err
}

// readMemberKeys is MemberSSHKeysV2 with what the Tenant Authorized Keys need
// besides the keys: whether the member is suspended. A suspended member's
// keys are still returned, because a revoke has to tombstone them.
func readMemberKeys(server TenantCreateServer, installPrefix string, members []string) (keys []tenant.MemberKeys, missing []string, err error) {
	prefix := normalizeInstallPrefix(installPrefix)
	var unread []error
	for _, member := range meta.ParseMembers(strings.Join(members, ",")) {
		infraProject, err := naming.V2TenantInfraProjectName(prefix, member)
		if err != nil {
			missing = append(missing, member)
			continue
		}
		infra, _, err := server.GetProject(infraProject)
		if err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
			unread = append(unread, fmt.Errorf("read the Personal Tenant %s of member %s: %w", infraProject, member, err))
			continue
		}
		if err != nil || !meta.IsManaged(infra.Config) || infra.Config[meta.KeyKind] != meta.KindInfra {
			missing = append(missing, member)
			continue
		}
		keys = append(keys, tenant.MemberKeys{
			Member:    member,
			Keys:      meta.ParseSSHKeys(infra.Config[keyV2SSHKey]),
			Suspended: strings.TrimSpace(infra.Config[meta.KeyV2Suspended]) != "",
		})
	}
	return keys, missing, errors.Join(unread...)
}

// readKeyFacts reads what the Tenant Authorized Keys are derived from: the
// tenant's own keys (infra config), every Tenant Member's Personal Tenant
// keys, and the key of the tenant's Kitchen when it has one. Members missing
// on this install contribute nothing (MemberSSHKeysV2 reports them to the
// callers that care). The Kitchen's key is kept in the Kitchen record, not
// among the tenant's own keys: it must never be the key that `tenant
// remove-ssh-key` counts as the tenant's last way in.
//
// With an error the facts are what could be read, short of a member's keys
// or the Kitchen's key. A profile may still be rendered from them. A key
// file must not be: it would drop a key that is still granted.
func readKeyFacts(server TenantCreateServer, installPrefix string, infraConfig map[string]string) (tenant.KeyFacts, error) {
	facts := tenant.KeyFacts{
		LoginUser:  infraConfig[keyV2User],
		TenantKeys: meta.ParseSSHKeys(infraConfig[keyV2SSHKey]),
	}
	var membersErr error
	facts.Members, _, membersErr = readMemberKeys(server, firstNonEmpty(infraConfig[keyV2Prefix], installPrefix), meta.ParseMembers(infraConfig[keyV2Members]))
	record, kitchenErr := kitchenRecordFromConfig(infraConfig)
	if kitchenErr == nil && record != nil {
		facts.KitchenKey = record.SSHKey
	}
	return facts, errors.Join(membersErr, kitchenErr)
}

// v2CreateInfraConfig is the infra project's config as a create leaves it:
// what is stored, with the plan's settings on top. A CreatePlanV2 carries
// only the tenant's own keys and the members a create was asked for; the
// stored members and the Kitchen record are on the infra project, and the
// Tenant Authorized Keys need all of them. A tenant that does not exist yet
// has only the plan.
func v2CreateInfraConfig(server TenantCreateServer, plan tenant.CreatePlanV2) map[string]string {
	config := map[string]string{}
	if infra, _, err := server.GetProject(plan.InfraProject); err == nil && infra != nil {
		maps.Copy(config, infra.Config)
	}
	maps.Copy(config, v2InfraMetadata(plan))
	return config
}

func firstNonEmpty(values ...string) string {
	for _, value := range values {
		if strings.TrimSpace(value) != "" {
			return strings.TrimSpace(value)
		}
	}
	return ""
}

// renderTenantProfilesV2 re-renders the default + homeshare profiles of the
// given app projects (short names; all of the tenant's when nil) from the
// infra project's stored settings, so machines created from now on authorize
// the tenant's current key set, and publishes that set to every app project
// of the tenant, also when only some were named. Each project's Project
// Domain is read off the app project itself (meta.KeyV2Domain) — a re-render
// must not drop the public-name seed a `sc project create --domain` baked in.
func (c TenantCreator) renderTenantProfilesV2(server TenantCreateServer, tenantName string, infraProject string, config map[string]string, projects []string) error {
	prefix := config[keyV2Prefix]
	if prefix == "" {
		prefix = naming.V2IncusProjectPrefix
	}
	if len(projects) == 0 {
		var err error
		if projects, err = tenantV2AppProjects(server, tenantName, infraProject); err != nil {
			return err
		}
	}
	// Re-rendering the profile rebuilds its cloud-init, which embeds the machine
	// Caddy's signer URL. Derive the sidecar address or we would silently replace
	// a working signer with "http://:9443".
	dnsAddress, err := tenant.DNSAddressForCIDR(config[keyV2CIDR])
	if err != nil {
		return fmt.Errorf("tenant %q: %w", tenantName, err)
	}
	var renders []appProjectRender
	for _, project := range projects {
		project = strings.TrimSpace(project)
		if project == "" {
			continue
		}
		incusProject, err := naming.V2ProjectName(prefix, tenantName, project)
		if err != nil {
			return err
		}
		if handBuiltDefaultProfile(server.UseProject(incusProject)) {
			c.log("skip " + incusProject + ": its default profile was not rendered by Sandcastle; leaving it untouched")
			continue
		}
		domain := ""
		if app, _, err := server.GetProject(incusProject); err == nil {
			domain = strings.TrimSpace(app.Config[meta.KeyV2Domain])
		}
		plan := tenant.CreatePlanV2{
			Tenant:             tenantName,
			Prefix:             prefix,
			DefaultProject:     incusProject,
			Bridge:             config[keyV2Bridge],
			StoragePool:        config[keyV2Pool],
			DefaultProfileUser: config[keyV2User],
			DNSSuffix:          config[keyV2Suffix],
			DNSAddress:         dnsAddress,
			ProjectDomain:      domain,
			SCVolumes:          tenant.V2SCVolumes(),
		}
		if plan.DefaultProfileUser == "" {
			plan.DefaultProfileUser = tenant.DefaultV2UnixUser
		}
		// Re-render both profiles: the same pass backfills the opt-in homeshare
		// profile into projects created before it existed (it carries no key
		// material of its own).
		c.log("re-render default + homeshare profiles of " + incusProject)
		renders = append(renders, appProjectRender{plan: plan, short: project})
	}
	return c.renderProfilesAndPublishKeys(server, tenantName, infraProject, config, renders...)
}

// handBuiltDefaultProfile reports a default profile someone configured by
// hand: it has devices but lacks the kind marker every Sandcastle render
// writes. Re-rendering it would replace its network and storage wiring, and
// Incus rejects the render outright when the project restricts NICs to managed
// networks. A fresh project's empty default profile is not hand-built.
func handBuiltDefaultProfile(server TenantResourceServer) bool {
	current, _, err := server.GetProfile("default")
	if err != nil || current == nil {
		return false
	}
	return current.Config[meta.KeyKind] != "profile" && len(current.Devices) > 0
}

// updateTenantInfraV2 rewrites one infra-project config key (deleting it for
// an empty value), records a tombstone for every key in removed, and
// re-renders every app project's profiles from the result. The fact and its
// tombstones are one write: a removal is never stored without them.
func (c TenantCreator) updateTenantInfraV2(server TenantCreateServer, tenantName string, infraProject string, infra *api.Project, etag string, key string, value string, removed ...removedKeys) (map[string]string, error) {
	config := map[string]string{}
	for k, v := range infra.Config {
		config[k] = v
	}
	if strings.TrimSpace(value) == "" {
		delete(config, key)
	} else {
		config[key] = value
	}
	for _, removal := range removed {
		c.recordRemovedKeys(tenantName, config, removal)
	}
	c.log("update " + key + " on " + infraProject)
	if err := server.UpdateProject(infraProject, api.ProjectPut{Config: config, Description: infra.Description}, etag); err != nil {
		return nil, fmt.Errorf("store %s on %s: %w", key, infraProject, err)
	}
	return config, c.renderTenantProfilesV2(server, tenantName, infraProject, config, nil)
}

// GetTenantMembersV2 reads a tenant's Tenant Members.
func (c TenantCreator) GetTenantMembersV2(_ context.Context, installPrefix string, tenantName string) ([]string, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	_, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return nil, err
	}
	return meta.ParseMembers(infra.Config[keyV2Members]), nil
}

// SetTenantMembersV2 replaces a tenant's Tenant Members and re-renders its
// profiles so new machines authorize exactly the resulting key set.
func (c TenantCreator) SetTenantMembersV2(_ context.Context, installPrefix string, tenantName string, members []string) error {
	return c.setTenantMembers(installPrefix, tenantName, members, nil)
}

// setTenantMembers is SetTenantMembersV2 with the login keys the caller
// knows of the members that leave (leavingMemberKeys).
func (c TenantCreator) setTenantMembers(installPrefix string, tenantName string, members []string, loginKeys map[string][]string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	infraProject, infra, etag, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return err
	}
	for _, member := range meta.ParseMembers(strings.Join(members, ",")) {
		if member == strings.ToLower(strings.TrimSpace(tenantName)) {
			return fmt.Errorf("user %s owns tenant %s; a Personal Tenant needs no member entry for its owner", member, tenantName)
		}
	}
	// A member that leaves takes their keys along. The keys are read before
	// anything is stored: a member whose keys cannot be read cannot be
	// tombstoned, and their key would stay on every Machine unnoticed.
	staying := map[string]bool{}
	for _, member := range meta.ParseMembers(strings.Join(members, ",")) {
		staying[member] = true
	}
	var leaving []string
	for _, member := range meta.ParseMembers(infra.Config[keyV2Members]) {
		if !staying[member] {
			leaving = append(leaving, member)
		}
	}
	left, _, err := readMemberKeys(server, firstNonEmpty(infra.Config[keyV2Prefix], installPrefix), leaving)
	if err != nil {
		return fmt.Errorf("tenant %s: nothing was changed, the keys of a member to remove could not be read: %w", tenantName, err)
	}
	personal := map[string][]string{}
	hasPersonalTenant := map[string]bool{}
	for _, member := range left {
		personal[member.Member], hasPersonalTenant[member.Member] = member.Keys, true
	}
	var removed []removedKeys
	for _, member := range leaving {
		removed = append(removed, c.leavingMemberKeys(server, tenantName, infraProject, infra.Config, member, personal[member], hasPersonalTenant[member], loginKeys[member]))
	}
	_, err = c.updateTenantInfraV2(server, tenantName, infraProject, infra, etag, keyV2Members, meta.FormatMembers(members), removed...)
	return err
}

// AddTenantMemberV2 grants userKey Tenant Membership (idempotent) and returns
// the resulting member list. It refuses a member without a Personal Tenant on
// this install: their login key is unknown, so the machines could never admit
// them — the prerequisite is `sc login` first.
func (c TenantCreator) AddTenantMemberV2(ctx context.Context, installPrefix string, tenantName string, userKey string) ([]string, error) {
	userKey = strings.ToLower(strings.TrimSpace(userKey))
	if err := naming.ValidateGitHubUsernameTenantName(userKey); err != nil {
		return nil, fmt.Errorf("tenant member %q: %w", userKey, err)
	}
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	_, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return nil, err
	}
	_, missing, err := MemberSSHKeysV2(server, firstNonEmpty(infra.Config[keyV2Prefix], installPrefix), []string{userKey})
	if err != nil {
		return nil, err
	}
	if len(missing) > 0 {
		return nil, fmt.Errorf("user %s has no Personal Tenant on this install (no login SSH key to enrol); they must run `sc login` here before being added to %s", userKey, tenantName)
	}
	members := append(meta.ParseMembers(infra.Config[keyV2Members]), userKey)
	if err := c.SetTenantMembersV2(ctx, installPrefix, tenantName, members); err != nil {
		return nil, err
	}
	return meta.ParseMembers(strings.Join(members, ",")), nil
}

// RemoveTenantMemberV2 revokes userKey's Tenant Membership (idempotent) and
// returns the resulting member list. The member's keys are tombstoned with
// the same write and are gone from the published key file when it returns;
// StripRevokedKeys then takes them out of the Machines. loginKeys is the
// member's key as the caller knows it; see leavingMemberKeys.
func (c TenantCreator) RemoveTenantMemberV2(_ context.Context, installPrefix string, tenantName string, userKey string, loginKeys ...string) ([]string, error) {
	userKey = strings.ToLower(strings.TrimSpace(userKey))
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	_, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return nil, err
	}
	var members []string
	for _, member := range meta.ParseMembers(infra.Config[keyV2Members]) {
		if member != userKey {
			members = append(members, member)
		}
	}
	if err := c.setTenantMembers(installPrefix, tenantName, members, map[string][]string{userKey: loginKeys}); err != nil {
		return nil, err
	}
	return members, nil
}

// AddTenantSSHKeyV2 appends an authorized key to the tenant's own key list
// (idempotent) and re-renders the profiles; returns the resulting list.
func (c TenantCreator) AddTenantSSHKeyV2(_ context.Context, installPrefix string, tenantName string, sshKey string) ([]string, error) {
	sshKey = strings.TrimSpace(sshKey)
	if sshKey == "" {
		return nil, fmt.Errorf("ssh key is required")
	}
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	infraProject, infra, etag, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return nil, err
	}
	keys := append(meta.ParseSSHKeys(infra.Config[keyV2SSHKey]), meta.ParseSSHKeys(sshKey)...)
	if _, err := c.updateTenantInfraV2(server, tenantName, infraProject, infra, etag, keyV2SSHKey, meta.FormatSSHKeys(keys)); err != nil {
		return nil, err
	}
	return meta.ParseSSHKeys(meta.FormatSSHKeys(keys)), nil
}

// RemoveTenantSSHKeyV2 drops an authorized key from the tenant's own key list
// (matched on the key material, ignoring the comment), tombstones it and
// re-renders the profiles; returns the resulting list. The tenant's last key cannot be
// removed — machines with no way in are worse than machines with a stale key.
func (c TenantCreator) RemoveTenantSSHKeyV2(_ context.Context, installPrefix string, tenantName string, sshKey string) ([]string, error) {
	target := tenant.SSHKeyMaterial(sshKey)
	if target == "" {
		return nil, fmt.Errorf("ssh key is required")
	}
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	infraProject, infra, etag, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return nil, err
	}
	var keys []string
	stored := meta.ParseSSHKeys(infra.Config[keyV2SSHKey])
	for _, key := range stored {
		if tenant.SSHKeyMaterial(key) != target {
			keys = append(keys, key)
		}
	}
	if len(keys) == len(stored) {
		c.warn(fmt.Sprintf("tenant %s: %s is not one of the tenant's own keys. It is recorded as removed all the same, and is taken off every Machine unless a Tenant Member or the Kitchen holds it",
			tenantName, firstNonEmpty(tenant.SSHKeyFingerprint(target), target)))
	}
	if len(keys) == 0 {
		return nil, fmt.Errorf("refusing to remove the last SSH key of tenant %s; set a replacement first (sc-adm tenant set-ssh-key)", tenantName)
	}
	if _, err := c.updateTenantInfraV2(server, tenantName, infraProject, infra, etag, keyV2SSHKey, meta.FormatSSHKeys(keys), removedKeys{origin: tenant.RemovedKeyOriginTenant, keys: []string{sshKey}}); err != nil {
		return nil, err
	}
	return keys, nil
}

// SidecarTailnetIPV2 returns the tenant sidecar's tailnet IPv4 — the address a
// member's Incus remote must point at (the Incus Reach, ADR-0017) — or "" when
// the sidecar has not joined a tailnet yet. It also (idempotently) completes
// the Reach itself: a sidecar joined through the interactive login URL of
// `sc-adm tenant create` has an address but no `tailscale serve` yet, because
// that step only runs on a provisioning pass AFTER the join and the admin
// create does not re-poll the way login does. Without it a member's
// `sc tenant switch` fails with "connection refused" on :8443.
func (c TenantCreator) SidecarTailnetIPV2(_ context.Context, installPrefix string, tenantName string) (string, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return "", err
	}
	infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return "", err
	}
	script := "tailscale ip -4 2>/dev/null | head -1"
	if gateway, err := gatewayIPFromCIDR(infra.Config[keyV2CIDR]); err == nil && gateway != "" {
		script = "if tailscale ip -4 >/dev/null 2>&1; then " +
			"tailscale serve status 2>/dev/null | grep -q ':8443' || " + incusReachCommand(gateway, hostIncusPort(server)) + " >/dev/null 2>&1; " +
			"fi; " + script
	}
	out, err := execSidecarCapture(server.UseProject(infraProject), naming.V2SidecarInstanceName, script)
	if err != nil {
		return "", fmt.Errorf("read sidecar tailnet address of %s: %w", tenantName, err)
	}
	return strings.TrimSpace(out), nil
}

// RenderTenantProfilesV2 re-renders every app project's profiles from the
// tenant's current stored settings and key set (own keys + members' keys).
func (c TenantCreator) RenderTenantProfilesV2(_ context.Context, installPrefix string, tenantName string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return err
	}
	return c.renderTenantProfilesV2(server, tenantName, infraProject, infra.Config, nil)
}

// RenderProjectProfilesV2 re-renders ONE app project's profiles from the
// tenant's current stored settings (login user, key set, domain, payload
// mounts). This is how a project created under an older release picks up a
// newer profile document. Cloud-init only reads it on machine creation, but
// Incus applies a changed profile device, such as the Machine NIC filters, to
// the existing machines of the project at once.
func (c TenantCreator) RenderProjectProfilesV2(_ context.Context, installPrefix string, tenantName string, project string) error {
	if err := naming.ValidateProjectName(project); err != nil {
		return err
	}
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return err
	}
	return c.renderTenantProfilesV2(server, tenantName, infraProject, infra.Config, []string{project})
}
