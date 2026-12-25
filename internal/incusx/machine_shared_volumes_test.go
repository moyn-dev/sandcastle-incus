package incusx

import (
	"maps"
	"reflect"
	"slices"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

// linkProfileDevices is a project's default and homeshare devices plus a
// shared volume no release has yet.
func linkProfileDevices() api.DevicesMap {
	devices := v2AppProfileDevices(devicesTestPlan())
	devices["home"] = map[string]string{"type": "disk", "pool": "default", "source": "home", "path": "/home"}
	devices["cache"] = map[string]string{"type": "disk", "pool": "default", "source": "git-cache", "path": "/cache"}
	devices["host"] = map[string]string{"type": "disk", "source": "/srv/x", "path": "/x"}
	return devices
}

func TestSharedVolumesToMaskIsByCategory(t *testing.T) {
	got := sharedVolumesToMask(linkProfileDevices())
	if want := []string{"cache", "home", "sc-local", "workspace"}; !slices.Equal(got, want) {
		t.Fatalf("masked %v, want %v", got, want)
	}
	// A writable device of a read-only layer's volume is not the read-only layer.
	writable := api.DevicesMap{"sc-keys": {"type": "disk", "pool": "default", "source": "sc-keys", "path": "/.sc/keys"}}
	if got := sharedVolumesToMask(writable); !slices.Equal(got, []string{"sc-keys"}) {
		t.Fatalf("masked %v, want the writable sc-keys device", got)
	}
}

func TestCreateMachineWithoutSharedVolumes(t *testing.T) {
	bare := scratchRequest()
	bare.Bare = true
	linkBox := scratchRequest()
	linkBox.HostAccess, linkBox.DefaultPort = MachineHostAccess{Nesting: true, KVM: true, Vsock: true}, 3773
	for name, request := range map[string]CreateMachineV2Request{"container": linkBox, "bare": bare} {
		t.Run(name, func(t *testing.T) {
			resource, creator, ctx := scratchCreateFixture(t)
			resource.profile.Devices = linkProfileDevices()
			request.NoSharedVolumes = true
			result, err := creator.CreateMachineV2(ctx, request)
			if err != nil {
				t.Fatalf("CreateMachineV2: %v", err)
			}
			post := resource.createdInstances[0]
			if !result.NoSharedVolumes || post.Config[meta.KeyV2NoSharedVolumes] != "true" {
				t.Fatalf("marker = %q, result %v", post.Config[meta.KeyV2NoSharedVolumes], result.NoSharedVolumes)
			}
			var masked []string
			for device, config := range post.Devices {
				if config["type"] == "none" {
					masked = append(masked, device)
				}
			}
			slices.Sort(masked)
			if want := []string{"cache", "home", "sc-local", "workspace"}; !slices.Equal(masked, want) {
				t.Fatalf("masked %v, want %v", masked, want)
			}
			if post.Devices["scratch"]["source"] != "web-scratch" {
				t.Fatalf("the machine's own scratch volume was lost: %v", post.Devices)
			}
		})
	}
}

// The known names are masked even when no profile has them yet, and a
// project whose profile cannot be read gets no machine.
func TestCreateMachineWithoutSharedVolumesMasksKnownNamesAndFailsClosed(t *testing.T) {
	resource, creator, ctx := scratchCreateFixture(t)
	request := scratchRequest()
	request.NoSharedVolumes = true
	if _, err := creator.CreateMachineV2(ctx, request); err != nil {
		t.Fatalf("CreateMachineV2: %v", err)
	}
	for _, device := range []string{"workspace", "home", "sc-local"} {
		if got := resource.createdInstances[0].Devices[device]; !maps.Equal(got, map[string]string{"type": "none"}) {
			t.Fatalf("device %s = %v, want a mask", device, got)
		}
	}
	if _, err := noSharedVolumeDevices(unreadableProfiles{resource}, []string{"default"}); err == nil {
		t.Fatal("an unreadable profile must stop the create")
	}
}

type unreadableProfiles struct{ *fakeScratchResource }

func (unreadableProfiles) GetProfile(string) (*api.Profile, string, error) {
	return nil, "", api.StatusErrorf(500, "no")
}

// A shared disk added to the profile is masked on the marked machine before
// the profile write, and on no other machine; a second pass writes nothing.
func TestAddingAProfileDiskMasksItOnMarkedMachinesFirst(t *testing.T) {
	resource := &maskOrderResource{scProfileResource: scProfileResource{fakeScratchResource: newFakeScratchResource("tank")}}
	resource.profile.Devices = map[string]map[string]string{"root": {"type": "disk", "pool": "tank", "path": "/"}}
	own := map[string]map[string]string{"scratch": {"type": "disk", "pool": "tank", "source": "link-scratch", "path": "/scratch"}}
	marked := api.Instance{Name: "link", InstancePut: api.InstancePut{Config: api.ConfigMap{meta.KeyV2NoSharedVolumes: "true"}, Devices: own}}
	marked.ExpandedDevices = own
	resource.instances["link"] = &marked
	resource.instances["other"] = &api.Instance{Name: "other"}

	for range 2 {
		if err := ensureSCVolumesAndDevices(resource, "tank", false); err != nil {
			t.Fatalf("ensureSCVolumesAndDevices: %v", err)
		}
		// What Incus reports once the profile and the mask are stored.
		link := resource.instances["link"]
		link.ExpandedDevices = maps.Clone(resource.updatedProfile.Devices)
		maps.Copy(link.ExpandedDevices, link.Devices)
		resource.profile.Devices = resource.updatedProfile.Devices
	}
	if want := []string{"mask link", "profile"}; !reflect.DeepEqual(resource.writes, want) {
		t.Fatalf("writes = %v, want %v", resource.writes, want)
	}
	devices := resource.instances["link"].Devices
	if !maps.Equal(devices["sc-local"], map[string]string{"type": "none"}) || devices["sc-platform"] != nil || devices["scratch"]["source"] != "link-scratch" {
		t.Fatalf("devices = %v", devices)
	}
}

// A marked machine that already mounts a shared disk (a profile rendered by
// another path) is repaired with no incoming change.
func TestMaskMarkedMachinesRepairs(t *testing.T) {
	resource := newFakeScratchResource("tank")
	resource.instances["link"] = &api.Instance{
		Name:            "link",
		InstancePut:     api.InstancePut{Config: api.ConfigMap{meta.KeyV2NoSharedVolumes: "true"}},
		ExpandedDevices: linkProfileDevices(),
	}
	if err := maskMarkedMachines(resource, nil); err != nil {
		t.Fatalf("maskMarkedMachines: %v", err)
	}
	var masked []string
	for device := range resource.instances["link"].Devices {
		masked = append(masked, device)
	}
	slices.Sort(masked)
	if want := []string{"cache", "home", "sc-local", "workspace"}; !slices.Equal(masked, want) {
		t.Fatalf("masked %v, want %v", masked, want)
	}
}

type maskOrderResource struct {
	scProfileResource
	writes []string
}

func (r *maskOrderResource) UpdateProfile(name string, put api.ProfilePut, etag string) error {
	r.writes = append(r.writes, "profile")
	return r.scProfileResource.UpdateProfile(name, put, etag)
}

func (r *maskOrderResource) UpdateInstance(name string, put api.InstancePut, etag string) (incus.Operation, error) {
	r.writes = append(r.writes, "mask "+name)
	return r.scProfileResource.UpdateInstance(name, put, etag)
}
