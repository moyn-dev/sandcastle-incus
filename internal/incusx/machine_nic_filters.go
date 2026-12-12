package incusx

import (
	"context"
	"fmt"
	"net/http"
	"slices"
	"sort"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// EnsureMachineNICFiltersV2 makes every Machine NIC on the tenant's bridge
// carry the filters of ADR-0037 decision 7. It reads the default profile and
// the Machines of every app project, re-renders the projects whose default
// profile has an unfiltered NIC and was rendered by Sandcastle, and reads
// those again. A render replaces the profile, so a project whose profile is
// filtered is never rendered: a tenant that is filtered already, or whose
// only unfiltered NICs are ones a render does not reach, costs the reads
// only. Those NICs are returned in Unfiltered: the caller decides, and a nil
// error does not mean filtered. Rendered is set on an error too.
func (c TenantCreator) EnsureMachineNICFiltersV2(ctx context.Context, installPrefix string, tenantName string) (tenant.MachineNICFilters, error) {
	result := tenant.MachineNICFilters{Tenant: tenantName}
	server, err := c.resolveV2Server()
	if err != nil {
		return result, err
	}
	infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return result, err
	}
	bridge := infra.Config[keyV2Bridge]
	if bridge == "" {
		if bridge, err = naming.V2BridgeName(firstNonEmpty(infra.Config[keyV2Prefix], naming.V2IncusProjectPrefix), tenantName); err != nil {
			return result, err
		}
	}
	projects, err := tenantV2AppProjects(server, tenantName, infraProject)
	if err != nil {
		return result, err
	}
	read := func(project string) ([]tenant.UnfilteredNIC, error) {
		if err := ctx.Err(); err != nil {
			return nil, fmt.Errorf("check the Machine NICs of tenant %s: %w", tenantName, err)
		}
		incusProject := infraProject + "-" + project
		nics, err := unfilteredMachineNICs(server.UseProject(incusProject), bridge)
		if err != nil {
			return nil, fmt.Errorf("check the Machine NICs of %s: %w", incusProject, err)
		}
		for i := range nics {
			nics[i].Project, nics[i].IncusProject = project, incusProject
		}
		return nics, nil
	}
	unfiltered := map[string][]tenant.UnfilteredNIC{}
	for _, project := range projects {
		nics, err := read(project)
		if err != nil {
			return result, err
		}
		unfiltered[project] = nics
		onProfile := slices.ContainsFunc(nics, func(nic tenant.UnfilteredNIC) bool { return nic.Machine == "" })
		if onProfile && !handBuiltDefaultProfile(server.UseProject(infraProject+"-"+project)) {
			result.Rendered = append(result.Rendered, project)
		}
	}
	if len(result.Rendered) > 0 {
		stale := result.Rendered
		if err := ctx.Err(); err != nil {
			result.Rendered = nil
			return result, fmt.Errorf("render the profiles of tenant %s: %w", tenantName, err)
		}
		if err := c.renderTenantProfilesV2(server, tenantName, infraProject, infra.Config, stale); err != nil {
			return result, err
		}
		for _, project := range stale {
			if unfiltered[project], err = read(project); err != nil {
				return result, err
			}
		}
	}
	for _, project := range projects {
		result.Unfiltered = append(result.Unfiltered, unfiltered[project]...)
	}
	return result, nil
}

// unfilteredMachineNICs lists the NICs of one app project that sit on the
// tenant bridge without both filters: those of the default profile, and
// those of each Machine that the default profile does not explain. Project
// and IncusProject are left for the caller.
func unfilteredMachineNICs(resource TenantResourceServer, bridge string) ([]tenant.UnfilteredNIC, error) {
	var nics []tenant.UnfilteredNIC
	fromProfile := map[string]bool{}
	profile, _, err := resource.GetProfile("default")
	if err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return nil, err
	}
	if profile != nil {
		for _, device := range unfilteredBridgeNICs(profile.Devices, bridge) {
			fromProfile[device] = true
			nics = append(nics, tenant.UnfilteredNIC{Device: device})
		}
	}
	instances, err := resource.GetInstances(api.InstanceTypeAny)
	if err != nil {
		return nil, err
	}
	sort.Slice(instances, func(i, j int) bool { return instances[i].Name < instances[j].Name })
	for _, instance := range instances {
		for _, device := range unfilteredBridgeNICs(instance.ExpandedDevices, bridge) {
			_, local := instance.Devices[device]
			if !local && fromProfile[device] {
				continue
			}
			nics = append(nics, tenant.UnfilteredNIC{Machine: instance.Name, Local: local, Device: device})
		}
	}
	return nics, nil
}

// unfilteredBridgeNICs names, sorted, the NIC devices attached to bridge
// that lack security.ipv4_filtering or security.mac_filtering.
func unfilteredBridgeNICs(devices map[string]map[string]string, bridge string) []string {
	var names []string
	for name, device := range devices {
		if device["type"] != "nic" || (device["parent"] != bridge && device["network"] != bridge) {
			continue
		}
		if device["security.ipv4_filtering"] != "true" || device["security.mac_filtering"] != "true" {
			names = append(names, name)
		}
	}
	sort.Strings(names)
	return names
}
