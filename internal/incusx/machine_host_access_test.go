package incusx

import (
	"maps"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func TestCreateMachineCarriesHostAccessInTheCreateCall(t *testing.T) {
	resource, creator, ctx := scratchCreateFixture(t)
	request := scratchRequest()
	request.HostAccess = MachineHostAccess{Nesting: true, KVM: true, Vsock: true}
	result, err := creator.CreateMachineV2(ctx, request)
	if err != nil {
		t.Fatalf("CreateMachineV2: %v", err)
	}
	if len(resource.createdInstances) != 1 {
		t.Fatalf("created %d instances, want 1", len(resource.createdInstances))
	}
	post := resource.createdInstances[0]
	if len(resource.updatedInstances) != 0 || resource.instances["web"].StatusCode != api.Running {
		t.Fatalf("want the machine started once with its create-time config: updates=%v status=%v", resource.updatedInstances, resource.instances["web"].StatusCode)
	}
	if post.Config["security.nesting"] != "true" {
		t.Fatalf("security.nesting = %q, want true", post.Config["security.nesting"])
	}
	want := map[string]map[string]string{
		"kvm":         {"type": "unix-char", "source": "/dev/kvm", "path": "/dev/kvm", "mode": "0666"},
		"vsock":       {"type": "unix-char", "source": "/dev/vsock", "path": "/dev/vsock", "required": "false"},
		"vhost-vsock": {"type": "unix-char", "source": "/dev/vhost-vsock", "path": "/dev/vhost-vsock", "required": "false"},
		"vhost-net":   {"type": "unix-char", "source": "/dev/vhost-net", "path": "/dev/vhost-net", "required": "false"},
	}
	for name, device := range want {
		if !maps.Equal(post.Devices[name], device) {
			t.Fatalf("device %s = %v, want %v", name, post.Devices[name], device)
		}
	}
	if post.Devices[tenant.ScratchDeviceName] == nil {
		t.Fatalf("host access displaced the scratch device: %v", post.Devices)
	}
	if result.MachineHostAccess != request.HostAccess {
		t.Fatalf("result host access = %+v, want %+v", result.MachineHostAccess, request.HostAccess)
	}
}

func TestCreateMachineHostAccessIsPerFlag(t *testing.T) {
	for name, tc := range map[string]struct {
		access      MachineHostAccess
		nesting     bool
		wantDevices []string
	}{
		"none":    {},
		"nesting": {access: MachineHostAccess{Nesting: true}, nesting: true},
		"kvm":     {access: MachineHostAccess{KVM: true}, wantDevices: []string{"kvm"}},
		"vsock":   {access: MachineHostAccess{Vsock: true}, wantDevices: []string{"vsock", "vhost-vsock", "vhost-net"}},
	} {
		t.Run(name, func(t *testing.T) {
			resource, creator, ctx := scratchCreateFixture(t)
			request := scratchRequest()
			request.HostAccess = tc.access
			if _, err := creator.CreateMachineV2(ctx, request); err != nil {
				t.Fatalf("CreateMachineV2: %v", err)
			}
			post := resource.createdInstances[0]
			if _, set := post.Config["security.nesting"]; set != tc.nesting {
				t.Fatalf("security.nesting set = %v, want %v", set, tc.nesting)
			}
			got := map[string]bool{}
			for device := range post.Devices {
				if device != tenant.ScratchDeviceName {
					got[device] = true
				}
			}
			if len(got) != len(tc.wantDevices) {
				t.Fatalf("devices = %v, want %v", got, tc.wantDevices)
			}
			for _, device := range tc.wantDevices {
				if !got[device] {
					t.Fatalf("devices = %v, want %v", got, tc.wantDevices)
				}
			}
		})
	}
}

func TestCreateBareMachineKeepsItsMasksBesideHostAccess(t *testing.T) {
	resource, creator, ctx := scratchCreateFixture(t)
	request := scratchRequest()
	request.Bare = true
	request.HostAccess = MachineHostAccess{Nesting: true, KVM: true}
	if _, err := creator.CreateMachineV2(ctx, request); err != nil {
		t.Fatalf("CreateMachineV2: %v", err)
	}
	post := resource.createdInstances[0]
	if post.Devices["home"]["type"] != "none" || post.Devices["kvm"]["type"] != "unix-char" {
		t.Fatalf("devices = %v", post.Devices)
	}
	if post.Config["cloud-init.user-data"] == "" || post.Config["security.nesting"] != "true" {
		t.Fatalf("config = %v", post.Config)
	}
}
