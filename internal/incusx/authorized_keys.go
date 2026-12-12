package incusx

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"maps"
	"net/http"
	"sort"
	"strings"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// Publication of the Tenant Authorized Keys (ADR-0034). Every app project of
// a tenant carries the same key file on its sc-keys volume, and every Machine
// mounts that volume read-only at /.sc/keys. The file is a function of the
// tenant's facts on the infra project, so only a holder of those facts writes
// it: the admin CLI and the Auth App. They also create the volume and attach
// its device (tenant.SCVolumeFactHolder). The tenant's restricted certificate
// cannot read the infra project, and its commands do none of the three.
//
// That certificate can still write the volume through the Incus API, so the
// publisher owns the whole volume: every entry but the login user's key file
// is deleted.
//
// Nothing is remembered between runs. A publication reads each project's
// volume, writes what differs, and reads it back, so a run after a partial
// failure repairs exactly what is left.

// appProjectRender is one app project whose profile pair is to be rendered.
type appProjectRender struct {
	plan  tenant.CreatePlanV2
	short string
}

// renderProfilesAndPublishKeys is the one path that renders app-project
// profiles, and it never ends without publishing: the keys a profile bakes
// and the keys the volume holds are derived once, from the same facts.
// infraConfig is the infra project's config as the caller leaves it, so a
// caller that has just stored a new key publishes that key.
//
// The publication reaches every app project of the tenant, whichever
// projects were rendered: a changed fact changes the set of all of them. It
// runs after a failed render too, so one project with a broken profile does
// not keep a revoked key published in the others. Its own failures are
// warned about, not returned: no Machine reads the volume yet, and `sc-adm
// tenant keys-sync` reports and repairs them.
//
// A fact that cannot be read does not stop the render: the profiles bake the
// keys that could be read, as they did before the volume existed. It does
// stop the publication, because a file written from part of the facts would
// drop keys that are still granted.
func (c TenantCreator) renderProfilesAndPublishKeys(server TenantCreateServer, tenantName string, infraProject string, infraConfig map[string]string, renders ...appProjectRender) error {
	facts, factsErr := readKeyFacts(server, infraConfig[keyV2Prefix], infraConfig)
	keys := tenant.DeriveAuthorizedKeys(facts)
	shifted := server.SupportsIdmappedMounts()
	var renderErr error
	for _, render := range renders {
		render.plan.SSHPublicKey = strings.Join(keys.Lines(), "\n")
		resource := server.UseProject(render.plan.DefaultProject)
		// The default profile names every /.sc volume as a disk source, and a
		// project made by an older release lacks the newer ones.
		if err := ensureV2SCVolumes(resource, render.plan.StoragePool, shifted, tenant.V2SCVolumesFor(tenant.SCVolumeFactHolder)); err != nil {
			renderErr = fmt.Errorf("ensure /.sc volumes of %s: %w", render.plan.DefaultProject, err)
			break
		}
		if err := ensureV2ProfilePair(resource, render.plan, render.short, c.log); err != nil {
			renderErr = fmt.Errorf("update profiles of %s: %w", render.plan.DefaultProject, err)
			break
		}
	}
	c.forgetRegrantedKeys(server, infraProject)
	publication, err := publishTenantKeys(server, tenantName, infraProject, infraConfig[keyV2Pool], keys, factsErr, false)
	if err == nil {
		err = publication.Err()
	} else {
		err = fmt.Errorf("tenant %s: Tenant Authorized Keys not published: %w", tenantName, err)
	}
	if err != nil {
		c.warn(err.Error() + " (repair: sc-adm tenant keys-sync " + tenantName + ")")
	}
	return renderErr
}

// PublishAuthorizedKeys publishes the Tenant Authorized Keys of the named
// tenants, or of every tenant of the install when none is named, and reports
// each app project. With checkOnly it reads and compares and writes nothing.
// A tenant that cannot be read is reported in the error and does not stop
// the others. It needs the admin certificate or the Auth App's access.
func (c TenantCreator) PublishAuthorizedKeys(_ context.Context, installPrefix string, tenants []string, checkOnly bool) ([]tenant.KeyPublication, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	if len(tenants) == 0 {
		if tenants, err = installTenants(server, installPrefix); err != nil {
			return nil, err
		}
	}
	publications := make([]tenant.KeyPublication, 0, len(tenants))
	var failed []error
	for _, tenantName := range tenants {
		infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
		if err != nil {
			failed = append(failed, err)
			continue
		}
		facts, factsErr := readKeyFacts(server, installPrefix, infra.Config)
		publication, err := publishTenantKeys(server, tenantName, infraProject, infra.Config[keyV2Pool], tenant.DeriveAuthorizedKeys(facts), factsErr, checkOnly)
		if err != nil {
			failed = append(failed, fmt.Errorf("tenant %s: %w", tenantName, err))
			continue
		}
		publications = append(publications, publication)
	}
	return publications, errors.Join(failed...)
}

// installTenants lists the tenants of one install by their infra projects,
// sorted.
func installTenants(server TenantCreateServer, installPrefix string) ([]string, error) {
	names, err := server.GetProjectNames()
	if err != nil {
		return nil, fmt.Errorf("list Incus projects: %w", err)
	}
	prefix := normalizeInstallPrefix(installPrefix)
	var tenants []string
	for _, name := range names {
		if !strings.HasPrefix(name, prefix+"-") {
			continue
		}
		project, _, err := server.GetProject(name)
		if err != nil {
			return nil, fmt.Errorf("get project %s: %w", name, err)
		}
		tenantName := project.Config[meta.KeyTenant]
		if !meta.IsManaged(project.Config) || project.Config[meta.KeyKind] != meta.KindInfra || tenantName == "" {
			continue
		}
		if infraProject, err := naming.V2TenantInfraProjectName(prefix, tenantName); err == nil && infraProject == name {
			tenants = append(tenants, tenantName)
		}
	}
	sort.Strings(tenants)
	return tenants, nil
}

// publishTenantKeys brings every app project of the tenant to the derived
// set and reports each. One failing project does not stop the others. The
// error is for the project listing alone.
//
// With factsErr the facts were not all read and keys is not the tenant's
// set. Every project is then reported facts-unreadable and no volume is
// touched: a failed read must never shrink a published file.
func publishTenantKeys(server TenantCreateServer, tenantName string, infraProject string, pool string, keys tenant.AuthorizedKeys, factsErr error, checkOnly bool) (tenant.KeyPublication, error) {
	publication := tenant.KeyPublication{
		Tenant:    tenantName,
		LoginUser: keys.LoginUser(),
		Projects:  []tenant.ProjectKeyStatus{},
	}
	if factsErr == nil {
		publication.Desired, publication.Keys = keys.ID(), len(keys.Lines())
	}
	if strings.TrimSpace(pool) == "" {
		pool = "default"
	}
	projects, err := tenantKeyProjects(server, tenantName, infraProject)
	if err != nil {
		return publication, err
	}
	shifted := server.SupportsIdmappedMounts()
	for _, incusProject := range projects {
		if factsErr != nil {
			publication.Projects = append(publication.Projects, tenant.ProjectKeyStatus{
				IncusProject: incusProject,
				State:        tenant.ProjectKeysFactsUnreadable,
				Detail:       "the published file was left as it is: " + factsErr.Error(),
			})
			continue
		}
		publication.Projects = append(publication.Projects, publishProjectKeys(server.UseProject(incusProject), incusProject, pool, shifted, keys, checkOnly))
	}
	return publication, nil
}

// tenantKeyProjects lists the tenant's app projects by name and by metadata.
// The name alone is not enough to render profiles or publish keys by: tenant
// names may hold a hyphen, so the infra project of tenant "acme-eu" starts
// with the app project prefix of tenant "acme".
func tenantKeyProjects(server TenantCreateServer, tenantName string, infraProject string) ([]string, error) {
	names, err := server.GetProjectNames()
	if err != nil {
		return nil, fmt.Errorf("list Incus projects: %w", err)
	}
	var projects []string
	for _, name := range names {
		if !strings.HasPrefix(name, infraProject+"-") {
			continue
		}
		project, _, err := server.GetProject(name)
		if err != nil {
			return nil, fmt.Errorf("get project %s: %w", name, err)
		}
		if isV2AppProjectOfTenant(project.Config, tenantName) {
			projects = append(projects, name)
		}
	}
	sort.Strings(projects)
	return projects, nil
}

// publishProjectKeys makes one app project publish keys, or only reports it
// with checkOnly. The returned state is what the volume holds afterwards.
func publishProjectKeys(resource TenantResourceServer, incusProject string, pool string, shifted bool, keys tenant.AuthorizedKeys, checkOnly bool) tenant.ProjectKeyStatus {
	observed := observeProjectKeys(resource, incusProject, pool, keys)
	if checkOnly || observed.status.State == tenant.ProjectKeysCurrent {
		return observed.status
	}
	fail := func(step string, err error) tenant.ProjectKeyStatus {
		status := observeProjectKeys(resource, incusProject, pool, keys).status
		status.Detail = step + ": " + err.Error()
		return status
	}
	// A default profile that Sandcastle did not render is never changed, as
	// in the profile render. Its project gets the file once someone gave it
	// the volume, and the device stays the operator's to add.
	if handBuiltDefaultProfile(resource) {
		if observed.status.State == tenant.ProjectKeysMissingVolume {
			observed.status.Detail = "the default profile was not rendered by Sandcastle; the project is left alone"
			return observed.status
		}
	} else if err := ensureKeysVolumeAndDevice(resource, pool, shifted); err != nil {
		return fail("ensure the volume and its device", err)
	}
	// Only the entries seen above are deleted. A temporary file another
	// publisher created since then is not among them.
	if err := removeKeyVolumeEntries(resource, pool, observed.foreign); err != nil {
		return fail("delete the entries the publisher did not write", err)
	}
	write := tenant.KeyFileUnwritten
	if !observed.fileCurrent {
		var err error
		if write, err = writeKeyFile(resource, pool, keys.File()); err != nil {
			return fail("write the key file", err)
		}
	}
	status := observeProjectKeys(resource, incusProject, pool, keys).status
	status.Write = write
	return status
}

// ensureKeysVolumeAndDevice creates the sc-keys volume when it is missing
// and makes the default profile's device the one Sandcastle renders. A
// device that exists under the name with another config is replaced: one
// without readonly would let a Machine write the key file.
func ensureKeysVolumeAndDevice(resource TenantResourceServer, pool string, shifted bool) error {
	volume := keysVolume()
	if err := ensureV2SCVolumes(resource, pool, shifted, []tenant.SCVolume{volume}); err != nil {
		return err
	}
	profile, etag, err := resource.GetProfile("default")
	if err != nil {
		return fmt.Errorf("get default profile: %w", err)
	}
	device := volume.Device(pool)
	if maps.Equal(profile.Devices[volume.DeviceName], device) {
		return nil
	}
	put := profile.Writable()
	if put.Devices == nil {
		put.Devices = map[string]map[string]string{}
	}
	put.Devices[volume.DeviceName] = device
	if err := resource.UpdateProfile("default", put, etag); err != nil {
		return fmt.Errorf("set the %s device of the default profile: %w", volume.DeviceName, err)
	}
	return nil
}

// writeKeyFile is the only writer of the sc-keys volume.
func writeKeyFile(resource TenantResourceServer, pool string, file tenant.KeyFile) (tenant.KeyFileWrite, error) {
	atomic, err := resource.ReplaceStorageVolumeFile(pool, tenant.V2SCKeysVolumeName, "/"+file.Name, file.Content, file.Mode)
	if err != nil {
		return tenant.KeyFileUnwritten, err
	}
	if !atomic {
		return tenant.KeyFileWrittenInPlace, nil
	}
	return tenant.KeyFileWrittenAtomic, nil
}

// removeKeyVolumeEntries is the only path that deletes from the sc-keys
// volume.
func removeKeyVolumeEntries(resource TenantResourceServer, pool string, names []string) error {
	var failed []error
	for _, name := range names {
		if err := resource.RemoveStorageVolumeEntry(pool, tenant.V2SCKeysVolumeName, "/"+name); err != nil {
			failed = append(failed, fmt.Errorf("%s: %w", name, err))
		}
	}
	return errors.Join(failed...)
}

type observedProjectKeys struct {
	status tenant.ProjectKeyStatus
	// fileCurrent: the key file holds the derived bytes with the mode and
	// owner it is published with, whatever the volume's device says.
	fileCurrent bool
	// foreign: what a publication deletes. Every entry of the volume's root
	// but the key file, and the key file's own name when the entry under it
	// is not a regular file.
	foreign []string
}

// observeProjectKeys reads what one app project publishes: the volume, its
// device on the default profile, the key file, and what else the volume
// holds.
func observeProjectKeys(resource TenantResourceServer, incusProject string, pool string, keys tenant.AuthorizedKeys) observedProjectKeys {
	observed := observedProjectKeys{status: tenant.ProjectKeyStatus{IncusProject: incusProject}}
	unknown := func(what string, err error) observedProjectKeys {
		observed.status.State = tenant.ProjectKeysUnknown
		observed.status.Detail = what + ": " + err.Error()
		return observed
	}
	if _, _, err := resource.GetStoragePoolVolume(pool, "custom", tenant.V2SCKeysVolumeName); err != nil {
		if api.StatusErrorCheck(err, http.StatusNotFound) {
			observed.status.State = tenant.ProjectKeysMissingVolume
			return observed
		}
		return unknown("get volume "+tenant.V2SCKeysVolumeName, err)
	}
	extra, err := keyVolumeExtraEntries(resource, pool, keys.LoginUser())
	if err != nil {
		return unknown("list volume "+tenant.V2SCKeysVolumeName, err)
	}
	fileState, detail, regular, err := observeKeyFile(resource, pool, keys, &observed.status)
	if err != nil {
		return unknown("read the key file", err)
	}
	observed.fileCurrent = fileState == tenant.ProjectKeysCurrent
	observed.foreign = extra
	if !regular {
		observed.foreign = append(observed.foreign, keys.LoginUser())
	}
	if len(extra) > 0 {
		if fileState == tenant.ProjectKeysCurrent {
			fileState = tenant.ProjectKeysExtraEntries
		}
		detail = strings.TrimPrefix(detail+"; entries the publisher did not write: "+strings.Join(extra, ", "), "; ")
	}
	profile, _, err := resource.GetProfile("default")
	if err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return unknown("get the default profile", err)
	}
	if device := keysVolume(); profile == nil || !maps.Equal(profile.Devices[device.DeviceName], device.Device(pool)) {
		observed.status.State = tenant.ProjectKeysMissingDevice
		if profile != nil && profile.Devices[device.DeviceName] != nil {
			observed.status.Detail = fmt.Sprintf("the default profile's %s device is %v, want %v", device.DeviceName, profile.Devices[device.DeviceName], device.Device(pool))
		}
		return observed
	}
	observed.status.State, observed.status.Detail = fileState, detail
	return observed
}

// keyVolumeExtraEntries lists the root of the sc-keys volume without the key
// file, sorted.
func keyVolumeExtraEntries(resource TenantResourceServer, pool string, keyFile string) ([]string, error) {
	reader, info, err := resource.GetStorageVolumeFile(pool, "custom", tenant.V2SCKeysVolumeName, "/")
	if err != nil {
		return nil, err
	}
	if reader != nil {
		_ = reader.Close()
	}
	if info == nil || info.Type != "directory" {
		return nil, errors.New("the volume's root is not a directory")
	}
	var extra []string
	for _, entry := range info.Entries {
		if entry != keyFile {
			extra = append(extra, entry)
		}
	}
	sort.Strings(extra)
	return extra, nil
}

// observeKeyFile classifies the key file alone and records its content
// identity on status. regular is false when the entry under the key file's
// name is a directory or a symlink: nothing a publisher writes, and a
// directory is nothing a rename can replace.
func observeKeyFile(resource TenantResourceServer, pool string, keys tenant.AuthorizedKeys, status *tenant.ProjectKeyStatus) (state tenant.ProjectKeyState, detail string, regular bool, err error) {
	reader, info, err := resource.GetStorageVolumeFile(pool, "custom", tenant.V2SCKeysVolumeName, "/"+keys.LoginUser())
	if err != nil {
		// The local-directory read fallback answers a missing file with the
		// filesystem's error, not the API's 404.
		if api.StatusErrorCheck(err, http.StatusNotFound) || errors.Is(err, fs.ErrNotExist) {
			return tenant.ProjectKeysMissingFile, "", true, nil
		}
		return "", "", true, err
	}
	if reader != nil {
		defer reader.Close()
	}
	if info != nil && info.Type != "" && info.Type != "file" {
		return tenant.ProjectKeysTorn, "the key file's name holds a " + info.Type, false, nil
	}
	content, err := io.ReadAll(reader)
	if err != nil {
		return "", "", true, err
	}
	state, published := keys.PublishedState(content)
	status.Published = published
	if state == tenant.ProjectKeysCurrent && info != nil && (info.Mode != tenant.KeyFileMode || info.UID != 0 || info.GID != 0) {
		return tenant.ProjectKeysStale, fmt.Sprintf("the key file is %d:%d mode %04o, want 0:0 mode %04o", info.UID, info.GID, info.Mode, tenant.KeyFileMode), true, nil
	}
	return state, "", true, nil
}

// publishedMemberKeys reads the member's keys from the key file of every app
// project. A file that cannot be read contributes nothing.
func publishedMemberKeys(server TenantCreateServer, tenantName string, infraProject string, infraConfig map[string]string, member string) []string {
	projects, err := tenantKeyProjects(server, tenantName, infraProject)
	if err != nil {
		return nil
	}
	loginUser := firstNonEmpty(infraConfig[keyV2User], tenant.DefaultV2UnixUser)
	pool := firstNonEmpty(infraConfig[keyV2Pool], "default")
	var keys []string
	for _, incusProject := range projects {
		reader, _, err := server.UseProject(incusProject).GetStorageVolumeFile(pool, "custom", tenant.V2SCKeysVolumeName, "/"+loginUser)
		if err != nil || reader == nil {
			continue
		}
		content, err := io.ReadAll(reader)
		reader.Close()
		if err != nil {
			continue
		}
		if published, err := tenant.ParseKeyFile(loginUser, content); err == nil {
			keys = append(keys, published.MemberKeys(member)...)
		}
	}
	return keys
}

func keysVolume() tenant.SCVolume {
	for _, v := range tenant.V2SCVolumes() {
		if v.Volume == tenant.V2SCKeysVolumeName {
			return v
		}
	}
	panic("tenant.V2SCVolumes has no " + tenant.V2SCKeysVolumeName + " entry")
}
