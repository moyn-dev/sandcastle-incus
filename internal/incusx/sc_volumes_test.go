package incusx

import (
	"context"
	"reflect"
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
			},
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			resource := newFakeScratchResource("tank")
			if err := ensureV2SCVolumes(resource, "tank", tc.shifted); err != nil {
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
	if err := ensureV2SCVolumes(resource, "tank", false); err != nil {
		t.Fatalf("ensureV2SCVolumes: %v", err)
	}
	if len(resource.createdVolumes) != 1 || resource.createdVolumes[0].Name != "sc-local" {
		t.Fatalf("want only sc-local created, got %+v", resource.createdVolumes)
	}
}

func TestV2AppProfileDevicesExact(t *testing.T) {
	want := api.DevicesMap{
		"root":        {"type": "disk", "pool": "default", "path": "/"},
		"eth0":        {"type": "nic", "nictype": "bridged", "parent": "sc2-acme"},
		"workspace":   {"type": "disk", "pool": "default", "source": "workspace", "path": "/workspace"},
		"sc-platform": {"type": "disk", "pool": "default", "source": "sc-platform", "path": "/.sc/platform", "readonly": "true"},
		"sc-local":    {"type": "disk", "pool": "default", "source": "sc-local", "path": "/.sc/local"},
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

func TestEnsureSCVolumesAndDevicesAddsMissingDevices(t *testing.T) {
	resource := &scProfileResource{fakeScratchResource: newFakeScratchResource("tank")}
	resource.profile.Devices = map[string]map[string]string{
		"root": {"type": "disk", "pool": "tank", "path": "/"},
	}
	if err := ensureSCVolumesAndDevices(resource, "tank", false); err != nil {
		t.Fatalf("ensureSCVolumesAndDevices: %v", err)
	}
	if got := len(resource.createdVolumes); got != 2 {
		t.Fatalf("created %d volumes, want 2: %+v", got, resource.createdVolumes)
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

func TestDeleteProjectV2DeletesDurableVolumesExactly(t *testing.T) {
	resource := &fakeDeleteResourceServer{instances: map[string]*api.Instance{}}
	server := &fakeDeleteServer{resourceServer: resource}
	if err := (TenantDeleter{Server: server}).DeleteProjectV2(context.Background(), "sc-acme-default", "tank"); err != nil {
		t.Fatalf("DeleteProjectV2: %v", err)
	}
	want := []string{"home", "workspace", "sc-platform", "sc-local"}
	if !reflect.DeepEqual(resource.deletedVolumes, want) {
		t.Fatalf("deleted volumes = %v, want %v", resource.deletedVolumes, want)
	}
}
