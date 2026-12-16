package incusx

import (
	"fmt"
	"sort"
	"strings"

	"github.com/lxc/incus/v6/shared/api"
)

// InstanceUsage is one instance's CPU and memory reading. The numbers are set
// only for a running instance whose state Incus returned; otherwise they are
// nil and absent from the JSON, never zero.
type InstanceUsage struct {
	Name  string `json:"name"`
	State string `json:"state"`
	// CPUUsageNs is the CPU time the instance has used, in nanoseconds.
	CPUUsageNs *int64 `json:"cpuUsageNs,omitempty"`
	// CPUAllowanceNs is the CPU time available to the instance per second of
	// wall time, in nanoseconds; 0 when Incus does not report it.
	CPUAllowanceNs   *int64 `json:"cpuAllowanceNs,omitempty"`
	MemoryUsageBytes *int64 `json:"memoryUsageBytes,omitempty"`
	MemoryPeakBytes  *int64 `json:"memoryPeakBytes,omitempty"`
	// MemoryLimitBytes is the memory limit, or the host total without one.
	MemoryLimitBytes *int64 `json:"memoryLimitBytes,omitempty"`
}

// InstanceUsageV2 reads the CPU and memory usage of every instance in the
// given app project with one GetInstancesFull call, sorted by name.
func (c TenantCreator) InstanceUsageV2(incusProject string) ([]InstanceUsage, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	instances, err := server.UseProject(incusProject).GetInstancesFull(api.InstanceTypeAny)
	if err != nil {
		return nil, fmt.Errorf("list instances in %s: %w", incusProject, err)
	}
	usage := make([]InstanceUsage, 0, len(instances))
	for _, instance := range instances {
		usage = append(usage, instanceUsage(instance))
	}
	sort.Slice(usage, func(i, j int) bool { return usage[i].Name < usage[j].Name })
	return usage, nil
}

func instanceUsage(instance api.InstanceFull) InstanceUsage {
	usage := InstanceUsage{Name: instance.Name, State: strings.ToLower(instance.Status)}
	state := instance.State
	if state == nil || instance.StatusCode != api.Running {
		return usage
	}
	usage.CPUUsageNs = &state.CPU.Usage
	usage.CPUAllowanceNs = &state.CPU.AllocatedTime
	usage.MemoryUsageBytes = &state.Memory.Usage
	usage.MemoryPeakBytes = &state.Memory.UsagePeak
	usage.MemoryLimitBytes = &state.Memory.Total
	return usage
}
