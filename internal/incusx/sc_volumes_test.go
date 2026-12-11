package incusx

import (
	"context"
	"maps"
	"reflect"
	"slices"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type scProfileResource struct {
	*fakeScratchResource
	updatedProfile *api.ProfilePut
}

func (r *scProfileResource) UpdateProfile(_ string, put api.ProfilePut, _ string) error {
	r.updatedProfile = &put
	return nil
}

func TestEnsureV2SCVolumesCreateConfig(t *testing.T) {
	for _, tc := range []struct {
		name    string
		shifted bool
		want    []api.StorageVolumesPost
	}{
		{
			name: "unshifted",
			want: []api.StorageVolumesPost{
				{Name: "sc-platform", Type: "custom", StorageVolumePut: api.StorageVolumePut{
					Description: "Shared /.sc/platform scripts (Sandcastle v2)",
					Config:      map[string]string{"initial.mode": "0755"},
				}},
				{Name: "sc-local", Type: "custom", StorageVolumePut: api.StorageVolumePut{
					Description: "Shared /.sc/local scripts (Sandcastle v2)",
					Config:      map[string]string{"initial.uid": "2000", "initial.gid": "2000", "initial.mode": "0775"},
				}},
				{Name: "sc-keys", Type: "custom", StorageVolumePut: api.StorageVolumePut{
					Description: "Tenant Authorized Keys at /.sc/keys (Sandcastle v2)",
					Config:      map[string]string{"initial.mode": "0755"},
				}},
			},
		},
		{
			name:    "shifted",
			shifted: true,
			want: []api.StorageVolumesPost{
				{Name: "sc-platform", Type: "custom", StorageVolumePut: api.StorageVolumePut{
					Description: "Shared /.sc/platform scripts (Sandcastle v2)",
					Config:      map[string]string{"initial.mode": "0755", "security.shifted": "true"},
				}},
				{Name: "sc-local", Type: "custom", StorageVolumePut: api.StorageVolumePut{
					Description: "Shared /.sc/local scripts (Sandcastle v2)",
					Config:      map[string]string{"initial.uid": "2000", "initial.gid": "2000", "initial.mode": "0775", "security.shifted": "true"},
				}},
				{Name: "sc-keys", Type: "custom", StorageVolumePut: api.StorageVolumePut{
					Description: "Tenant Authorized Keys at /.sc/keys (Sandcastle v2)",
					Config:      map[string]string{"initial.mode": "0755", "security.shifted": "true"},
				}},
			},
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			resource := newFakeScratchResource("tank")
			if err := ensureV2SCVolumes(resource, "tank", tc.shifted, tenant.V2SCVolumesFor(tenant.SCVolumeFactHolder)); err != nil {
				t.Fatalf("ensureV2SCVolumes: %v", err)
			}
			if !reflect.DeepEqual(resource.createdVolumes, tc.want) {
				t.Fatalf("created volumes:\n got %+v\nwant %+v", resource.createdVolumes, tc.want)
			}
		})
	}
}

func TestEnsureV2SCVolumesKeepsExistingVolumes(t *testing.T) {
	resource := newFakeScratchResource("tank")
	resource.volumes["sc-platform"] = &api.StorageVolume{Name: "sc-platform", Type: "custom"}
	if err := ensureV2SCVolumes(resource, "tank", false, tenant.V2SCVolumesFor(tenant.SCVolumeFactHolder)); err != nil {
		t.Fatalf("ensureV2SCVolumes: %v", err)
	}
	var created []string
	for _, volume := range resource.createdVolumes {
		created = append(created, volume.Name)
	}
	if want := []string{"sc-local", "sc-keys"}; !slices.Equal(created, want) {
		t.Fatalf("created %v, want %v", created, want)
	}
}

func TestV2AppProfileDevicesExact(t *testing.T) {
	want := api.DevicesMap{
		"root":        {"type": "disk", "pool": "default", "path": "/"},
		"eth0":        {"type": "nic", "nictype": "bridged", "parent": "sc2-acme", "security.ipv4_filtering": "true", "security.mac_filtering": "true"},
		"workspace":   {"type": "disk", "pool": "default", "source": "workspace", "path": "/workspace"},
		"sc-platform": {"type": "disk", "pool": "default", "source": "sc-platform", "path": "/.sc/platform", "readonly": "true"},
		"sc-local":    {"type": "disk", "pool": "default", "source": "sc-local", "path": "/.sc/local"},
		"sc-keys":     {"type": "disk", "pool": "default", "source": "sc-keys", "path": "/.sc/keys", "readonly": "true"},
	}
	withoutSCVolumes := devicesTestPlan()
	withSCVolumes := devicesTestPlan()
	withSCVolumes.SCVolumes = tenant.V2SCVolumes()
	for name, plan := range map[string]tenant.CreatePlanV2{"plan without SCVolumes": withoutSCVolumes, "plan with SCVolumes": withSCVolumes} {
		if got := v2AppProfileDevices(plan); !reflect.DeepEqual(got, want) {
			t.Fatalf("%s:\n got %v\nwant %v", name, got, want)
		}
	}
}

// The payload onboarding runs under the tenant's restricted certificate
// (`sc fix`, `sc payload-sync`, `sc update`), from a CLI that can be newer
// than the Auth App. It must not create sc-keys: an Auth App that does not
// know the volume could no longer delete the project.
func TestPayloadOnboardingCreatesNoKeysVolumeAndNoKeysDevice(t *testing.T) {
	resource := &scProfileResource{fakeScratchResource: newFakeScratchResource("tank")}
	resource.profile.Devices = map[string]map[string]string{
		"root": {"type": "disk", "pool": "tank", "path": "/"},
	}
	if err := ensureSCVolumesAndDevices(resource, "tank", false); err != nil {
		t.Fatalf("ensureSCVolumesAndDevices: %v", err)
	}
	var created []string
	for _, volume := range resource.createdVolumes {
		created = append(created, volume.Name)
	}
	if want := []string{"sc-platform", "sc-local"}; !slices.Equal(created, want) {
		t.Fatalf("created volumes %v, want %v", created, want)
	}
	if resource.updatedProfile == nil {
		t.Fatal("default profile not updated")
	}
	want := api.DevicesMap{
		"root":        {"type": "disk", "pool": "tank", "path": "/"},
		"sc-platform": {"type": "disk", "pool": "tank", "source": "sc-platform", "path": "/.sc/platform", "readonly": "true"},
		"sc-local":    {"type": "disk", "pool": "tank", "source": "sc-local", "path": "/.sc/local"},
	}
	if !reflect.DeepEqual(resource.updatedProfile.Devices, want) {
		t.Fatalf("profile devices:\n got %v\nwant %v", resource.updatedProfile.Devices, want)
	}
}

// A project a fact holder already gave the volume keeps its device through
// a payload onboarding.
func TestPayloadOnboardingKeepsAnExistingKeysDevice(t *testing.T) {
	resource := &scProfileResource{fakeScratchResource: newFakeScratchResource("tank")}
	keysDevice := map[string]string{"type": "disk", "pool": "tank", "source": "sc-keys", "path": "/.sc/keys", "readonly": "true"}
	resource.profile.Devices = map[string]map[string]string{"sc-keys": keysDevice}
	if err := ensureSCVolumesAndDevices(resource, "tank", false); err != nil {
		t.Fatalf("ensureSCVolumesAndDevices: %v", err)
	}
	if resource.updatedProfile == nil || !maps.Equal(resource.updatedProfile.Devices["sc-keys"], keysDevice) {
		t.Fatalf("the sc-keys device did not survive the onboarding: %+v", resource.updatedProfile)
	}
}

func TestDeleteProjectV2DeletesDurableVolumesExactly(t *testing.T) {
	resource := &fakeDeleteResourceServer{instances: map[string]*api.Instance{}}
	server := &fakeDeleteServer{resourceServer: resource}
	if err := (TenantDeleter{Server: server}).DeleteProjectV2(context.Background(), "sc-acme-default", "tank"); err != nil {
		t.Fatalf("DeleteProjectV2: %v", err)
	}
	want := []string{"home", "workspace", "sc-platform", "sc-local", "sc-keys"}
	if !reflect.DeepEqual(resource.deletedVolumes, want) {
		t.Fatalf("deleted volumes = %v, want %v", resource.deletedVolumes, want)
	}
}

// Adding a volume to tenant.V2SCVolumes must be the whole change: every
// consumer creates, attaches and deletes it without a second hand-kept list.
// Its Creator decides whether the payload onboarding attaches it too.
func TestEverySCVolumeIsCreatedAttachedAndDeleted(t *testing.T) {
	created := newFakeScratchResource("tank")
	if err := ensureV2SCVolumes(created, "tank", false, tenant.V2SCVolumesFor(tenant.SCVolumeFactHolder)); err != nil {
		t.Fatalf("ensureV2SCVolumes: %v", err)
	}
	onboarded := &scProfileResource{fakeScratchResource: newFakeScratchResource("tank")}
	onboarded.profile.Devices = map[string]map[string]string{}
	if err := ensureSCVolumesAndDevices(onboarded, "tank", false); err != nil {
		t.Fatalf("ensureSCVolumesAndDevices: %v", err)
	}
	devices := v2AppProfileDevices(devicesTestPlan())
	deleted := &fakeDeleteResourceServer{instances: map[string]*api.Instance{}}
	if err := (TenantDeleter{Server: &fakeDeleteServer{resourceServer: deleted}}).DeleteProjectV2(context.Background(), "sc-acme-default", "tank"); err != nil {
		t.Fatalf("DeleteProjectV2: %v", err)
	}

	for _, v := range tenant.V2SCVolumes() {
		post, ok := created.volumes[v.Volume]
		if !ok {
			t.Errorf("%s: ensureV2SCVolumes did not create it", v.Volume)
		} else if post.Description == "" {
			t.Errorf("%s: created without a description", v.Volume)
		}
		if devices[v.DeviceName]["source"] != v.Volume {
			t.Errorf("%s: default profile device %q = %v", v.Volume, v.DeviceName, devices[v.DeviceName])
		}
		_, attached := onboarded.updatedProfile.Devices[v.DeviceName]
		_, onboardedVolume := onboarded.volumes[v.Volume]
		switch v.Creator {
		case tenant.SCVolumeAnyCertificate:
			if !attached || !onboardedVolume {
				t.Errorf("%s: the payload onboarding did not create and attach it", v.Volume)
			}
		case tenant.SCVolumeFactHolder:
			if attached || onboardedVolume {
				t.Errorf("%s: the payload onboarding created or attached a fact holder's volume", v.Volume)
			}
		default:
			t.Errorf("%s: Creator %q is not one of the two", v.Volume, v.Creator)
		}
		if !slices.Contains(deleted.deletedVolumes, v.Volume) {
			t.Errorf("%s: DeleteProjectV2 did not delete it (deleted %v)", v.Volume, deleted.deletedVolumes)
		}
	}
}
