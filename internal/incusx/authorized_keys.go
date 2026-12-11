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
// it: the admin CLI and the Auth App. The tenant's restricted certificate
// cannot read the infra project; its commands create the volume and attach
// the device, and never write the file.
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
// logged, not returned: no Machine reads the volume yet, and `sc-adm tenant
// keys-sync` reports and repairs them.
func (c TenantCreator) renderProfilesAndPublishKeys(server TenantCreateServer, tenantName string, infraProject string, infraConfig map[string]string, renders ...appProjectRender) error {
	keys := tenant.DeriveAuthorizedKeys(readKeyFacts(server, infraConfig[keyV2Prefix], infraConfig))
	shifted := server.SupportsIdmappedMounts()
	var renderErr error
	for _, render := range renders {
		render.plan.SSHPublicKey = strings.Join(keys.Lines(), "\n")
		resource := server.UseProject(render.plan.DefaultProject)
		// The default profile names every /.sc volume as a disk source, and a
		// project made by an older release lacks the newer ones.
		if err := ensureV2SCVolumes(resource, render.plan.StoragePool, shifted); err != nil {
			renderErr = fmt.Errorf("ensure /.sc volumes of %s: %w", render.plan.DefaultProject, err)
			break
		}
		if err := ensureV2ProfilePair(resource, render.plan, render.short, c.log); err != nil {
			renderErr = fmt.Errorf("update profiles of %s: %w", render.plan.DefaultProject, err)
			break
		}
	}
	publication, err := publishTenantKeys(server, tenantName, infraProject, infraConfig[keyV2Pool], keys, false)
	if err != nil {
		c.log("WARNING: Tenant Authorized Keys of " + tenantName + " not published: " + err.Error() + " (repair: sc-adm tenant keys-sync " + tenantName + ")")
	} else if err := publication.Err(); err != nil {
		c.log("WARNING: " + err.Error() + " (repair: sc-adm tenant keys-sync " + tenantName + ")")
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
		keys := tenant.DeriveAuthorizedKeys(readKeyFacts(server, installPrefix, infra.Config))
		publication, err := publishTenantKeys(server, tenantName, infraProject, infra.Config[keyV2Pool], keys, checkOnly)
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
func publishTenantKeys(server TenantCreateServer, tenantName string, infraProject string, pool string, keys tenant.AuthorizedKeys, checkOnly bool) (tenant.KeyPublication, error) {
	publication := tenant.KeyPublication{
		Tenant:    tenantName,
		LoginUser: keys.LoginUser(),
		Desired:   keys.ID(),
		Keys:      len(keys.Lines()),
		Projects:  []tenant.ProjectKeyStatus{},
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
			observed.status.Detail = "the default profile was not rendered by Sandcastle; the project is left alone (sc payload-sync onboards it)"
			return observed.status
		}
	} else if err := ensureSCVolumesAndDevices(resource, pool, shifted); err != nil {
		return fail("ensure the volume and its device", err)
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

type observedProjectKeys struct {
	status tenant.ProjectKeyStatus
	// fileCurrent: the key file holds the derived bytes with the mode and
	// owner it is published with, whatever the volume's device says.
	fileCurrent bool
}

// observeProjectKeys reads what one app project publishes: the volume, its
// device on the default profile, and the key file.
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
	fileState, detail, err := observeKeyFile(resource, pool, keys, &observed.status)
	if err != nil {
		return unknown("read the key file", err)
	}
	observed.fileCurrent = fileState == tenant.ProjectKeysCurrent
	profile, _, err := resource.GetProfile("default")
	if err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return unknown("get the default profile", err)
	}
	if device := keysVolumeDevice(pool); profile == nil || !maps.Equal(profile.Devices[device.name], device.config) {
		observed.status.State = tenant.ProjectKeysMissingDevice
		if profile != nil && profile.Devices[device.name] != nil {
			observed.status.Detail = fmt.Sprintf("the default profile's %s device is %v, want %v", device.name, profile.Devices[device.name], device.config)
		}
		return observed
	}
	observed.status.State, observed.status.Detail = fileState, detail
	return observed
}

// observeKeyFile classifies the key file alone and records its content
// identity on status.
func observeKeyFile(resource TenantResourceServer, pool string, keys tenant.AuthorizedKeys, status *tenant.ProjectKeyStatus) (tenant.ProjectKeyState, string, error) {
	reader, info, err := resource.GetStorageVolumeFile(pool, "custom", tenant.V2SCKeysVolumeName, "/"+keys.LoginUser())
	if err != nil {
		// The local-directory read fallback answers a missing file with the
		// filesystem's error, not the API's 404.
		if api.StatusErrorCheck(err, http.StatusNotFound) || errors.Is(err, fs.ErrNotExist) {
			return tenant.ProjectKeysMissingFile, "", nil
		}
		return "", "", err
	}
	defer reader.Close()
	content, err := io.ReadAll(reader)
	if err != nil {
		return "", "", err
	}
	state, published := keys.PublishedState(content)
	status.Published = published
	if state == tenant.ProjectKeysCurrent && info != nil && (info.Mode != tenant.KeyFileMode || info.UID != 0 || info.GID != 0) {
		return tenant.ProjectKeysStale, fmt.Sprintf("the key file is %d:%d mode %04o, want 0:0 mode %04o", info.UID, info.GID, info.Mode, tenant.KeyFileMode), nil
	}
	return state, "", nil
}

type profileDevice struct {
	name   string
	config map[string]string
}

func keysVolumeDevice(pool string) profileDevice {
	for _, v := range tenant.V2SCVolumes() {
		if v.Volume == tenant.V2SCKeysVolumeName {
			return profileDevice{name: v.DeviceName, config: v.Device(pool)}
		}
	}
	panic("tenant.V2SCVolumes has no " + tenant.V2SCKeysVolumeName + " entry")
}
