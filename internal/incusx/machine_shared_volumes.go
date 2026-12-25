package incusx

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"net/http"
	"slices"
	"strings"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// A Machine created with --no-shared-volumes (ADR-0008 decision 3a, kitchen/)
// mounts no writable shared volume. Its profiles stay as they are; an instance
// device of type "none" hides each shared disk. The masks are by category, so a
// shared volume added later is covered too, once a command that adds profile
// disks calls maskMarkedMachines.

// SharedVolumeMount is one custom volume a Machine mounts.
type SharedVolumeMount struct {
	Device   string `json:"device"`
	Source   string `json:"source"`
	Pool     string `json:"pool"`
	Path     string `json:"path"`
	ReadOnly bool   `json:"readonly"`
	// OwnScratch is true for the Machine's own scratch volume. Its name is
	// not always "<machine>-scratch" (tenant.MachineScratch.VolumeName).
	OwnScratch bool `json:"own_scratch"`
}

// MachineSharedVolumes is the answer of `sc shared-volumes`.
type MachineSharedVolumes struct {
	Machine         string              `json:"machine"`
	NoSharedVolumes bool                `json:"no_shared_volumes"`
	Mounts          []SharedVolumeMount `json:"mounts"`
}

// knownSharedDevices are masked whatever the profiles hold: a profile that is
// re-rendered with one of them after the create cannot mount it.
var knownSharedDevices = []string{"workspace", "home", "sc-local"}

// customVolumeMounts lists the disk devices whose source is a custom volume,
// sorted by device name. A disk with a source and no pool is a host path or a
// generated config drive; a masked device has type "none".
func customVolumeMounts(devices map[string]map[string]string) []SharedVolumeMount {
	mounts := []SharedVolumeMount{}
	for _, name := range slices.Sorted(maps.Keys(devices)) {
		device := devices[name]
		if device["type"] != "disk" || device["pool"] == "" || device["source"] == "" {
			continue
		}
		mounts = append(mounts, SharedVolumeMount{
			Device:   name,
			Source:   device["source"],
			Pool:     device["pool"],
			Path:     device["path"],
			ReadOnly: device["readonly"] == "true",
		})
	}
	return mounts
}

// sharedVolumesToMask names the devices to hide: every custom volume but the
// read-only sc-platform and sc-keys.
func sharedVolumesToMask(devices map[string]map[string]string) []string {
	var names []string
	for _, mount := range customVolumeMounts(devices) {
		if mount.ReadOnly && readOnlyLayer(mount.Source) {
			continue
		}
		names = append(names, mount.Device)
	}
	return names
}

// readOnlyLayer reports a /.sc volume that Machines mount read-only:
// sc-platform and sc-keys.
func readOnlyLayer(source string) bool {
	return slices.ContainsFunc(tenant.V2SCVolumes(), func(v tenant.SCVolume) bool {
		return v.ReadOnly && v.Volume == source
	})
}

func maskDevice() map[string]string { return map[string]string{"type": "none"} }

// noSharedVolumeDevices are the instance devices of a new Machine created
// without shared volumes, computed from the profiles it is created with.
func noSharedVolumeDevices(project TenantResourceServer, profiles []string) (api.DevicesMap, error) {
	expanded := map[string]map[string]string{}
	for _, name := range profiles {
		profile, _, err := project.GetProfile(name)
		if err != nil {
			return nil, fmt.Errorf("read the %s profile for --no-shared-volumes: %w", name, err)
		}
		maps.Copy(expanded, profile.Devices)
	}
	masks := api.DevicesMap{}
	for _, name := range append(sharedVolumesToMask(expanded), knownSharedDevices...) {
		masks[name] = maskDevice()
	}
	return masks, nil
}

// missingMasks names the shared disks a marked instance gets from its profiles,
// or is about to get from incoming profile devices, and does not hide yet. A
// device of the instance's own is left alone: it is not a profile disk (the
// scratch volume is one).
func missingMasks(instance api.Instance, incoming map[string]map[string]string) []string {
	if instance.Config[meta.KeyV2NoSharedVolumes] != "true" {
		return nil
	}
	after := map[string]map[string]string{}
	maps.Copy(after, instance.ExpandedDevices)
	maps.Copy(after, incoming)
	return slices.DeleteFunc(sharedVolumesToMask(after), func(name string) bool {
		_, own := instance.Devices[name]
		return own
	})
}

// maskMarkedMachines hides new shared disks from every Machine of the project
// that carries the marker. Call it BEFORE writing incoming to a profile: Incus
// plugs a profile disk into a running Machine at once. It is idempotent.
func maskMarkedMachines(server TenantResourceServer, incoming map[string]map[string]string) error {
	instances, err := server.GetInstances(api.InstanceTypeAny)
	if err != nil {
		return fmt.Errorf("list machines to keep shared volumes masked: %w", err)
	}
	var failed []error
	for _, listed := range instances {
		if len(missingMasks(listed, incoming)) == 0 {
			continue
		}
		if err := maskMachine(server, listed.Name, incoming); err != nil {
			failed = append(failed, fmt.Errorf("mask shared volumes of %s: %w", listed.Name, err))
		}
	}
	return errors.Join(failed...)
}

func maskMachine(server TenantResourceServer, name string, incoming map[string]map[string]string) error {
	instance, etag, err := server.GetInstance(name)
	if err != nil {
		return err
	}
	put := instance.Writable()
	devices := map[string]map[string]string{}
	maps.Copy(devices, put.Devices)
	for _, device := range missingMasks(*instance, incoming) {
		devices[device] = maskDevice()
	}
	put.Devices = devices
	op, err := server.UpdateInstance(name, put, etag)
	if err != nil {
		return err
	}
	return op.Wait()
}

// MachineSharedVolumesV2 reads the custom volumes a Machine would mount. It
// needs only read access to the Machine's Incus project.
func (c TenantCreator) MachineSharedVolumesV2(_ context.Context, incusProject string, name string) (MachineSharedVolumes, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return MachineSharedVolumes{}, err
	}
	instance, _, err := server.UseProject(incusProject).GetInstance(name)
	if err != nil {
		if api.StatusErrorCheck(err, http.StatusNotFound) {
			return MachineSharedVolumes{}, fmt.Errorf("machine %q not found in project %s", name, incusProject)
		}
		return MachineSharedVolumes{}, fmt.Errorf("get machine %s: %w", name, err)
	}
	mounts := customVolumeMounts(instance.ExpandedDevices)
	scratch := tenant.MachineScratch{Machine: name}.VolumeName()
	for i := range mounts {
		mounts[i].OwnScratch = mounts[i].Source == scratch
	}
	return MachineSharedVolumes{
		Machine:         name,
		NoSharedVolumes: strings.TrimSpace(instance.Config[meta.KeyV2NoSharedVolumes]) == "true",
		Mounts:          mounts,
	}, nil
}
