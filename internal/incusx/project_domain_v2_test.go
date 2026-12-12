package incusx

import (
	"context"
	"errors"
	"fmt"
	"io"
	"maps"
	"net/http"
	"slices"
	"strconv"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/projectbroker"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// fakeDomainServer implements the slice of TenantCreateServer the Project
// Domain seam touches: project config and, per project, profiles + instances.
type fakeDomainServer struct {
	TenantCreateServer
	projects  map[string]*api.Project
	resources map[string]*fakeDomainResources
	updates   []string
	// projectErr fails the read of the named projects, updateErr the write.
	projectErr map[string]error
	updateErr  map[string]error
	// versions counts the writes of each project and is its ETag: a write
	// that presents the ETag of an older read is refused, as Incus does.
	versions map[string]int
}

func (s *fakeDomainServer) GetProject(name string) (*api.Project, string, error) {
	if err := s.projectErr[name]; err != nil {
		return nil, "", err
	}
	project, ok := s.projects[name]
	if !ok {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "Project not found")
	}
	return project, strconv.Itoa(s.versions[name]), nil
}

func (s *fakeDomainServer) UpdateProject(name string, put api.ProjectPut, etag string) error {
	project, ok := s.projects[name]
	if !ok {
		return api.StatusErrorf(http.StatusNotFound, "Project not found")
	}
	if err := s.updateErr[name]; err != nil {
		return err
	}
	if etag != "" && etag != strconv.Itoa(s.versions[name]) {
		return api.StatusErrorf(http.StatusPreconditionFailed, "ETag doesn't match")
	}
	if s.versions == nil {
		s.versions = map[string]int{}
	}
	s.versions[name]++
	project.Config = put.Config
	s.updates = append(s.updates, name)
	return nil
}

func (s *fakeDomainServer) CreateProject(post api.ProjectsPost) error {
	s.projects[post.Name] = &api.Project{Name: post.Name, ProjectPut: post.ProjectPut}
	return nil
}

func (s *fakeDomainServer) GetProjectNames() ([]string, error) {
	return slices.Sorted(maps.Keys(s.projects)), nil
}

func (s *fakeDomainServer) SupportsIdmappedMounts() bool { return true }

func (s *fakeDomainServer) UseProject(name string) TenantResourceServer {
	if s.resources[name] == nil {
		s.resources[name] = &fakeDomainResources{profiles: map[string]api.ProfilePut{}, instances: map[string]*api.Instance{}, storage: newFakeVolumeFiles()}
	}
	return s.resources[name]
}

type fakeDomainResources struct {
	TenantResourceServer
	profiles  map[string]api.ProfilePut
	instances map[string]*api.Instance
	storage   *fakeVolumeFiles
	// profileWrites counts UpdateProfile calls.
	profileWrites int
	// profileWriteErr fails UpdateProfile.
	profileWriteErr error
	// onGetInstances runs when the instances are listed.
	onGetInstances func()
	// checkDiskSources makes a profile write fail when a disk device names a
	// custom volume that does not exist, as Incus does.
	checkDiskSources bool
}

func (r *fakeDomainResources) missingDiskSource(put api.ProfilePut) error {
	if !r.checkDiskSources {
		return nil
	}
	for name, device := range put.Devices {
		if _, ok := r.storage.volumes[device["source"]]; device["type"] == "disk" && device["source"] != "" && !ok {
			return fmt.Errorf("Invalid device %q: Failed loading custom volume: Storage volume not found", name)
		}
	}
	return nil
}

func (r *fakeDomainResources) GetStoragePoolVolume(_ string, _ string, name string) (*api.StorageVolume, string, error) {
	return r.storage.getVolume(name)
}

func (r *fakeDomainResources) CreateStoragePoolVolume(_ string, post api.StorageVolumesPost) error {
	return r.storage.createVolume(post)
}

func (r *fakeDomainResources) GetStorageVolumeFile(_ string, _ string, volume string, path string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	return r.storage.getFile(volume, path)
}

func (r *fakeDomainResources) CreateStorageVolumeFile(_ string, _ string, volume string, path string, args incus.InstanceFileArgs) error {
	return r.storage.createFile(volume, path, args)
}

func (r *fakeDomainResources) ReplaceStorageVolumeFile(_ string, volume string, path string, content []byte, mode int) (bool, error) {
	return r.storage.replaceFile(volume, path, content, mode)
}

func (r *fakeDomainResources) RemoveStorageVolumeEntry(_ string, volume string, path string) error {
	return r.storage.removeEntry(volume, path)
}

func (r *fakeDomainResources) GetProfile(name string) (*api.Profile, string, error) {
	put, ok := r.profiles[name]
	if !ok {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "Profile not found")
	}
	return &api.Profile{Name: name, ProfilePut: put}, "etag", nil
}

func (r *fakeDomainResources) CreateProfile(profile api.ProfilesPost) error {
	if err := r.missingDiskSource(profile.ProfilePut); err != nil {
		return err
	}
	r.profiles[profile.Name] = profile.ProfilePut
	return nil
}

func (r *fakeDomainResources) UpdateProfile(name string, put api.ProfilePut, _ string) error {
	if r.profileWriteErr != nil {
		return r.profileWriteErr
	}
	if err := r.missingDiskSource(put); err != nil {
		return err
	}
	r.profiles[name] = put
	r.profileWrites++
	return nil
}

func (r *fakeDomainResources) GetInstanceNames(api.InstanceType) ([]string, error) {
	names := []string{}
	for name := range r.instances {
		names = append(names, name)
	}
	return names, nil
}

func (r *fakeDomainResources) GetInstances(api.InstanceType) ([]api.Instance, error) {
	if r.onGetInstances != nil {
		r.onGetInstances()
	}
	instances := []api.Instance{}
	for name, instance := range r.instances {
		listed := *instance
		listed.Name = name
		instances = append(instances, listed)
	}
	return instances, nil
}

func (r *fakeDomainResources) GetInstance(name string) (*api.Instance, string, error) {
	instance, ok := r.instances[name]
	if !ok {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "Instance not found")
	}
	return instance, "etag", nil
}

func newFakeDomainServer() *fakeDomainServer {
	return &fakeDomainServer{
		projects: map[string]*api.Project{
			"sc2-acme": {Name: "sc2-acme", ProjectPut: api.ProjectPut{Config: map[string]string{
				keyV2Bridge: "sc2-acme", keyV2Pool: "default", keyV2Suffix: "acme", keyV2CIDR: "10.249.7.0/24",
				keyV2User: "dev", keyV2SSHKey: "ssh-ed25519 AAAA", keyV2Prefix: "sc2",
			}}},
			"sc2-acme-zp": {Name: "sc2-acme-zp", ProjectPut: api.ProjectPut{Config: map[string]string{
				meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme", meta.KeyV2Suffix: "acme",
			}}},
		},
		resources: map[string]*fakeDomainResources{},
	}
}

func instanceWithConfig(config map[string]string) *api.Instance {
	return &api.Instance{InstancePut: api.InstancePut{Config: config, Profiles: []string{"default"}}}
}

func TestSetProjectDomainV2WritesKeyAndRerendersProfile(t *testing.T) {
	server := newFakeDomainServer()
	creator := TenantCreator{Server: server}
	ctx := context.Background()

	if err := creator.SetProjectDomainV2(ctx, "sc2", "acme", "zp", "baum.hase.de"); err != nil {
		t.Fatalf("set: %v", err)
	}
	if got := server.projects["sc2-acme-zp"].Config[meta.KeyV2Domain]; got != "baum.hase.de" {
		t.Fatalf("KeyV2Domain = %q", got)
	}
	profile := server.resources["sc2-acme-zp"].profiles["default"]
	userData := profile.Config["cloud-init.user-data"]
	// The identity stays the private name; the domain lands in the
	// public-name seed line (ADR-0028).
	if !strings.Contains(userData, "fqdn: {{ v1.local_hostname }}.zp.acme\n") || tenant.PublicHostnamesEnvLineOf(userData) != tenant.PublicHostnamesEnvLine("baum.hase.de") || !strings.Contains(userData, "SIGNER=http://10.249.7.3:9443") || strings.Contains(userData, "MODE=") {
		t.Fatalf("domain profile not rendered:\n%s", userData)
	}
	if _, ok := server.resources["sc2-acme-zp"].profiles["homeshare"]; !ok {
		t.Fatal("homeshare profile not (re-)rendered alongside default")
	}

	// unset: key removed, profile back to private
	if err := creator.SetProjectDomainV2(ctx, "sc2", "acme", "zp", ""); err != nil {
		t.Fatalf("unset: %v", err)
	}
	if _, present := server.projects["sc2-acme-zp"].Config[meta.KeyV2Domain]; present {
		t.Fatal("KeyV2Domain survived unset")
	}
	userData = server.resources["sc2-acme-zp"].profiles["default"].Config["cloud-init.user-data"]
	if !strings.Contains(userData, "fqdn: {{ v1.local_hostname }}.zp.acme\n") || tenant.PublicHostnamesEnvLineOf(userData) != tenant.PublicHostnamesEnvLine("") {
		t.Fatalf("private profile not restored:\n%s", userData)
	}

	// unknown project → ErrProjectNotFound (404 at the Auth App)
	err := creator.SetProjectDomainV2(ctx, "sc2", "acme", "nope", "x.hase.de")
	if !errors.Is(err, projectbroker.ErrProjectNotFound) {
		t.Fatalf("missing project: %v", err)
	}
}

// The broker adapter maps the seam onto the creator (and refuses deletion
// without a deleter).
func TestProjectBrokerCreatorDomainSeam(t *testing.T) {
	server := newFakeDomainServer()
	adapter := ProjectBrokerCreator{Creator: TenantCreator{Server: server}, Prefix: "sc2"}
	ctx := context.Background()
	if err := adapter.SetProjectDomain(ctx, "acme", "zp", "baum.hase.de"); err != nil {
		t.Fatal(err)
	}
	if got := server.projects["sc2-acme-zp"].Config[meta.KeyV2Domain]; got != "baum.hase.de" {
		t.Fatalf("KeyV2Domain = %q", got)
	}
	if err := adapter.DeleteTenantProject(ctx, "acme", "zp"); err == nil || !strings.Contains(err.Error(), "not configured") {
		t.Fatalf("delete without deleter: %v", err)
	}
}
