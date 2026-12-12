package incusx

import (
	"context"
	"errors"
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

func filteredTenantNIC() map[string]string {
	return map[string]string{"type": "nic", "nictype": "bridged", "parent": "sc2-acme", "security.ipv4_filtering": "true", "security.mac_filtering": "true"}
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
	if !slices.Equal(filters.Rendered, []string{"zp"}) {
		t.Fatalf("rendered = %v, want zp alone: the profile of web is filtered, and a render does not reach a Machine's own NIC", filters.Rendered)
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

// A Machine's own unfiltered NIC is not something a render changes. A repeat
// of the request must report it and must not write the filtered profile
// again, because a render replaces what a tenant changed in it.
func TestEnsureMachineNICFiltersLeavesAFilteredProfileAlone(t *testing.T) {
	server := newFakeDomainServer()
	web := addAppProject(server, "web", "profile", filteredTenantNIC())
	web.instances["box"] = &api.Instance{
		InstancePut:     api.InstancePut{Devices: map[string]map[string]string{"eth1": unfilteredTenantNIC()}},
		ExpandedDevices: map[string]map[string]string{"eth0": filteredTenantNIC(), "eth1": unfilteredTenantNIC()},
	}
	for pass := 1; pass <= 2; pass++ {
		filters, err := (TenantCreator{Server: server}).EnsureMachineNICFiltersV2(context.Background(), "sc2", "acme")
		if err != nil {
			t.Fatal(err)
		}
		want := []tenant.UnfilteredNIC{{Project: "web", IncusProject: "sc2-acme-web", Machine: "box", Local: true, Device: "eth1"}}
		if !reflect.DeepEqual(filters.Unfiltered, want) || len(filters.Rendered) != 0 {
			t.Fatalf("pass %d: filters = %+v, want box reported and nothing rendered", pass, filters)
		}
		if web.profileWrites != 0 {
			t.Fatalf("pass %d wrote the filtered profile %d times", pass, web.profileWrites)
		}
	}
}

// One filter is not enough, and Incus names the bridge of a NIC by parent
// or by network. Each of these profiles must be rendered.
func TestEnsureMachineNICFiltersNeedsBothFiltersOnEitherAttachment(t *testing.T) {
	for name, nic := range map[string]map[string]string{
		"ipv4 filter only": {"type": "nic", "nictype": "bridged", "parent": "sc2-acme", "security.ipv4_filtering": "true"},
		"mac filter only":  {"type": "nic", "nictype": "bridged", "parent": "sc2-acme", "security.mac_filtering": "true"},
		"network key":      {"type": "nic", "network": "sc2-acme"},
	} {
		t.Run(name, func(t *testing.T) {
			server := newFakeDomainServer()
			zp := addAppProject(server, "zp", "profile", nic)
			filters, err := (TenantCreator{Server: server}).EnsureMachineNICFiltersV2(context.Background(), "sc2", "acme")
			if err != nil {
				t.Fatal(err)
			}
			if !slices.Equal(filters.Rendered, []string{"zp"}) || filters.Err() != nil {
				t.Fatalf("filters = %+v, want zp rendered and nothing unfiltered", filters)
			}
			got := zp.profiles["default"].Devices["eth0"]
			if got["security.ipv4_filtering"] != "true" || got["security.mac_filtering"] != "true" {
				t.Fatalf("NIC after the pass = %v, want both filters", got)
			}
		})
	}
}

// A Machine that sets a NIC of its own under the name its profile uses does
// not take the profile's NIC, so filtering the profile does not filter it.
// It must be named beside the profile, with the command for a Machine NIC.
func TestEnsureMachineNICFiltersReportsAMachineOverrideOfAnUnfilteredProfileNIC(t *testing.T) {
	server := newFakeDomainServer()
	demos := addAppProject(server, "demos", "", unfilteredTenantNIC())
	demos.instances["box"] = &api.Instance{
		InstancePut:     api.InstancePut{Devices: map[string]map[string]string{"eth0": unfilteredTenantNIC()}},
		ExpandedDevices: map[string]map[string]string{"eth0": unfilteredTenantNIC()},
	}
	demos.instances["plain"] = &api.Instance{ExpandedDevices: map[string]map[string]string{"eth0": unfilteredTenantNIC()}}

	filters, err := (TenantCreator{Server: server}).EnsureMachineNICFiltersV2(context.Background(), "sc2", "acme")
	if err != nil {
		t.Fatal(err)
	}
	want := []tenant.UnfilteredNIC{
		{Project: "demos", IncusProject: "sc2-acme-demos", Device: "eth0"},
		{Project: "demos", IncusProject: "sc2-acme-demos", Machine: "box", Local: true, Device: "eth0"},
	}
	if !reflect.DeepEqual(filters.Unfiltered, want) {
		t.Fatalf("unfiltered = %+v, want the profile and the Machine that overrides it, not the Machine that inherits it", filters.Unfiltered)
	}
	if fix := "incus config device set box eth0 security.ipv4_filtering=true security.mac_filtering=true --project sc2-acme-demos"; !strings.Contains(filters.Err().Error(), fix) {
		t.Fatalf("refusal %q does not name the fix %q", filters.Err(), fix)
	}
}

// The request can end while the NICs are read. Nothing may be rendered for
// a request that is gone by then.
func TestEnsureMachineNICFiltersDoesNotRenderForARequestThatEndedDuringTheReads(t *testing.T) {
	server := newFakeDomainServer()
	zp := addAppProject(server, "zp", "profile", unfilteredTenantNIC())
	ctx, cancel := context.WithCancel(context.Background())
	zp.onGetInstances = cancel
	filters, err := (TenantCreator{Server: server}).EnsureMachineNICFiltersV2(ctx, "sc2", "acme")
	if err == nil {
		t.Fatal("a request that ended during the reads was served")
	}
	if zp.profileWrites != 0 || len(filters.Rendered) != 0 {
		t.Fatalf("a request that ended during the reads wrote %d profiles and reports %v rendered", zp.profileWrites, filters.Rendered)
	}
}

// A render that fails may have written some profiles already. The result
// must still name the projects it was started for.
func TestEnsureMachineNICFiltersNamesTheProjectsOfAFailedRender(t *testing.T) {
	server := newFakeDomainServer()
	addAppProject(server, "web", "profile", unfilteredTenantNIC())
	zp := addAppProject(server, "zp", "profile", unfilteredTenantNIC())
	zp.profileWriteErr = errors.New("incus is away")
	filters, err := (TenantCreator{Server: server}).EnsureMachineNICFiltersV2(context.Background(), "sc2", "acme")
	if err == nil {
		t.Fatal("a failed render was reported as done")
	}
	if !slices.Equal(filters.Rendered, []string{"web", "zp"}) {
		t.Fatalf("rendered after a failed render = %v, want web and zp", filters.Rendered)
	}
}
