package incusx

import (
	"fmt"
	"sort"
	"strconv"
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
	// DiskReadBytes and DiskWriteBytes are the instance's disk I/O summed over
	// its devices; absent when the metrics endpoint could not be read.
	DiskReadBytes  *int64 `json:"diskReadBytes,omitempty"`
	DiskWriteBytes *int64 `json:"diskWriteBytes,omitempty"`
	// NetworkRxBytes and NetworkTxBytes are summed over the non-loopback interfaces.
	NetworkRxBytes *int64 `json:"networkRxBytes,omitempty"`
	NetworkTxBytes *int64 `json:"networkTxBytes,omitempty"`
	Processes      *int64 `json:"processes,omitempty"`
}

// InstanceUsageV2 reads the CPU and memory usage of every instance in the
// given app project with one GetInstancesFull call, sorted by name.
func (c TenantCreator) InstanceUsageV2(incusProject string) ([]InstanceUsage, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	project := server.UseProject(incusProject)
	instances, err := project.GetInstancesFull(api.InstanceTypeAny)
	if err != nil {
		return nil, fmt.Errorf("list instances in %s: %w", incusProject, err)
	}
	usage := make([]InstanceUsage, 0, len(instances))
	for _, instance := range instances {
		usage = append(usage, instanceUsage(instance))
	}
	// Disk I/O is not in the instance state; a failed read leaves it absent.
	if metrics, err := project.GetMetrics(); err == nil {
		disk := parseDiskMetrics(metrics)
		for i := range usage {
			if usage[i].CPUUsageNs == nil {
				continue
			}
			if d, ok := disk[usage[i].Name]; ok {
				read, write := d.read, d.write
				usage[i].DiskReadBytes, usage[i].DiskWriteBytes = &read, &write
			}
		}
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
	var rx, tx int64
	var nics int
	for name, nic := range state.Network {
		if nic.Type == "loopback" || name == "lo" {
			continue
		}
		nics++
		rx += nic.Counters.BytesReceived
		tx += nic.Counters.BytesSent
	}
	if nics > 0 {
		usage.NetworkRxBytes, usage.NetworkTxBytes = &rx, &tx
	}
	if state.Processes >= 0 {
		usage.Processes = &state.Processes
	}
	return usage
}

type diskTotals struct{ read, write int64 }

// parseDiskMetrics reads the per-instance disk counters out of the Prometheus
// text of /1.0/metrics, summing over devices. Only the two disk metrics and the
// name label matter, so it does not parse the format in general.
func parseDiskMetrics(text string) map[string]diskTotals {
	totals := map[string]diskTotals{}
	for _, line := range strings.Split(text, "\n") {
		var isRead bool
		switch {
		case strings.HasPrefix(line, "incus_disk_read_bytes_total{"):
			isRead = true
		case strings.HasPrefix(line, "incus_disk_written_bytes_total{"):
		default:
			continue
		}
		open, closing := strings.IndexByte(line, '{'), strings.LastIndexByte(line, '}')
		if closing < open {
			continue
		}
		const key = `name="`
		labels := line[open+1 : closing]
		i := strings.Index(labels, key)
		if i < 0 || (i > 0 && labels[i-1] != ',') {
			continue
		}
		rest := labels[i+len(key):]
		end := strings.IndexByte(rest, '"')
		fields := strings.Fields(line[closing+1:])
		if end < 0 || len(fields) == 0 {
			continue
		}
		value, err := strconv.ParseFloat(fields[0], 64)
		if err != nil {
			continue
		}
		t := totals[rest[:end]]
		if isRead {
			t.read += int64(value)
		} else {
			t.write += int64(value)
		}
		totals[rest[:end]] = t
	}
	return totals
}
