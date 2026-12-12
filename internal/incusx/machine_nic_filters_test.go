package incusx

import (
	"context"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// addAppProject gives the fake tenant acme one more app project whose default
// profile has the given kind marker and one NIC.
func addAppProject(server *fakeDomainServer, project string, kind string, nic map[string]string) *fakeDomainResources {
	name := "sc2-acme-" + project
	server.projects[name] = &api.Project{Name: name, ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme",
	}}}
	config := map[string]string{}
	if kind != "" {
		config[meta.KeyKind] = kind
	}
	resources := &fakeDomainResources{
		profiles:  map[string]api.ProfilePut{"default": {Config: config, Devices: map[string]map[string]string{"eth0": nic}}},
		instances: map[string]*api.Instance{},
		storage:   newFakeVolumeFiles(),
	}
	server.resources[name] = resources
	return resources
}

func unfilteredTenantNIC() map[string]string {
	return map[string]string{"type": "nic", "nictype": "bridged", "parent": "sc2-acme"}
}

// Both projects of the tenant were rendered by a release without the
// filters. Asking for one tenant must filter both: they share the bridge.
func TestEnsureMachineNICFiltersRendersEveryUnfilteredProjectOfTheTenant(t *testing.T) {
	server := newFakeDomainServer()
	zp := addAppProject(server, "zp", "profile", unfilteredTenantNIC())
	web := addAppProject(server, "web", "profile", unfilteredTenantNIC())
	creator := TenantCreator{Server: server}

	filters, err := creator.EnsureMachineNICFiltersV2(context.Background(), "sc2", "acme")
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(filters.Rendered, []string{"web", "zp"}) || filters.Err() != nil {
		t.Fatalf("filters = %+v, want web and zp rendered and nothing unfiltered", filters)
	}
	for name, resources := range map[string]*fakeDomainResources{"zp": zp, "web": web} {
		nic := resources.profiles["default"].Devices["eth0"]
		if nic["security.ipv4_filtering"] != "true" || nic["security.mac_filtering"] != "true" {
			t.Fatalf("project %s: NIC after the pass = %v, want both filters", name, nic)
		}
	}

	writes := zp.profileWrites + web.profileWrites
	filters, err = creator.EnsureMachineNICFiltersV2(context.Background(), "sc2", "acme")
	if err != nil || len(filters.Rendered) != 0 || filters.Err() != nil {
		t.Fatalf("second pass = %+v, %v, want nothing to do", filters, err)
	}
	if got := zp.profileWrites + web.profileWrites; got != writes {
		t.Fatalf("a filtered tenant had %d profile writes on the second pass", got-writes)
	}
}

// The render skips a default profile Sandcastle did not write. When that
// profile puts Machines on the tenant bridge the pass must report it and
// leave it as it is. A hand-built profile on another network is no concern.
func TestEnsureMachineNICFiltersReportsWhatTheRenderDoesNotReach(t *testing.T) {
	server := newFakeDomainServer()
	addAppProject(server, "zp", "profile", unfilteredTenantNIC())
	handBuilt := addAppProject(server, "demos", "", unfilteredTenantNIC())
	before := handBuilt.profiles["default"]
	addAppProject(server, "lab", "", map[string]string{"type": "nic", "network": "demo0"})
	web := addAppProject(server, "web", "profile", map[string]string{
		"type": "nic", "nictype": "bridged", "parent": "sc2-acme", "security.ipv4_filtering": "true", "security.mac_filtering": "true",
	})
	web.instances["box"] = &api.Instance{
		InstancePut:     api.InstancePut{Devices: map[string]map[string]string{"eth1": unfilteredTenantNIC()}},
		ExpandedDevices: map[string]map[string]string{"eth0": web.profiles["default"].Devices["eth0"], "eth1": unfilteredTenantNIC()},
	}

	filters, err := (TenantCreator{Server: server}).EnsureMachineNICFiltersV2(context.Background(), "sc2", "acme")
	if err != nil {
		t.Fatal(err)
	}
	want := []tenant.UnfilteredNIC{
		{Project: "demos", IncusProject: "sc2-acme-demos", Device: "eth0"},
		{Project: "web", IncusProject: "sc2-acme-web", Machine: "box", Local: true, Device: "eth1"},
	}
	if !reflect.DeepEqual(filters.Unfiltered, want) {
		t.Fatalf("unfiltered = %+v, want %+v", filters.Unfiltered, want)
	}
	if !slices.Equal(filters.Rendered, []string{"web", "zp"}) {
		t.Fatalf("rendered = %v, want web and zp", filters.Rendered)
	}
	if got := handBuilt.profiles["default"]; !reflect.DeepEqual(got, before) {
		t.Fatalf("the hand-built profile was rewritten: %+v", got)
	}
	message := filters.Err().Error()
	for _, fix := range []string{
		"incus profile device set default eth0 security.ipv4_filtering=true security.mac_filtering=true --project sc2-acme-demos",
		"incus config device set box eth1 security.ipv4_filtering=true security.mac_filtering=true --project sc2-acme-web",
	} {
		if !strings.Contains(message, fix) {
			t.Fatalf("refusal %q does not name the fix %q", message, fix)
		}
	}
}

func TestEnsureMachineNICFiltersStopsWhenTheRequestIsGone(t *testing.T) {
	server := newFakeDomainServer()
	zp := addAppProject(server, "zp", "profile", unfilteredTenantNIC())
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := (TenantCreator{Server: server}).EnsureMachineNICFiltersV2(ctx, "sc2", "acme"); err == nil {
		t.Fatal("a cancelled request was served")
	}
	if zp.profileWrites != 0 {
		t.Fatalf("a cancelled request wrote %d profiles", zp.profileWrites)
	}
}
