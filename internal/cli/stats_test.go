package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type statsServer struct {
	incusx.TenantCreateServer
	project *statsProject
}

func (s statsServer) UseProject(name string) incusx.TenantResourceServer {
	s.project.name = name
	return s.project
}

// statsProject is one app project whose instances GetInstancesFull returns.
// Any other resource call panics through the nil embedded interface.
type statsProject struct {
	incusx.TenantResourceServer
	name       string
	instances  []api.InstanceFull
	calls      int
	metrics    string
	metricsErr error
}

func (p *statsProject) GetMetrics() (string, error) { return p.metrics, p.metricsErr }

func (p *statsProject) GetInstancesFull(api.InstanceType) ([]api.InstanceFull, error) {
	p.calls++
	return p.instances, nil
}

func runStats(t *testing.T, project *statsProject, args ...string) string {
	t.Helper()
	useLoginHomeForTest(t)
	var stdout, stderr bytes.Buffer
	root := NewRootCommand(commandConfig{
		stdout:        &stdout,
		stderr:        &stderr,
		adminConfig:   scconfig.Admin{Remote: "obelix", Tenant: "acme", Project: "default"},
		tenantStore:   tenant.MemoryStore{Projects: v2TenantProjects("acme", "10.61.0.0/24", "default", "kitchen")},
		tenantCreator: incusx.TenantCreator{Server: statsServer{project: project}},
	})
	root.SetArgs(args)
	if err := root.ExecuteContext(context.Background()); err != nil {
		t.Fatal(err)
	}
	return stdout.String()
}

func compactJSON(t *testing.T, out string) string {
	t.Helper()
	var b bytes.Buffer
	if err := json.Compact(&b, []byte(out)); err != nil {
		t.Fatalf("not JSON: %v\n%s", err, out)
	}
	return b.String()
}

func TestStatsPrintsUsageOfRunningMachinesAndOnlyTheStateOfOthers(t *testing.T) {
	project := &statsProject{instances: []api.InstanceFull{
		// Incus returns a zeroed state for a stopped instance; it must not
		// show up as zero usage.
		{Instance: api.Instance{Name: "bob-kitchen-8", Status: "Stopped", StatusCode: api.Stopped}, State: &api.InstanceState{}},
		{
			Instance: api.Instance{Name: "bob-kitchen-7", Status: "Running", StatusCode: api.Running},
			State: &api.InstanceState{
				CPU:    api.InstanceStateCPU{Usage: 3637691016, AllocatedTime: 4000000000},
				Memory: api.InstanceStateMemory{Usage: 73248768, UsagePeak: 73785344, Total: 4294967296},
			},
		},
		{Instance: api.Instance{Name: "bob-kitchen-9", Status: "Running", StatusCode: api.Running}},
	}}

	got := compactJSON(t, runStats(t, project, "stats", "--project", "kitchen", "--json"))

	want := `[` +
		`{"name":"bob-kitchen-7","state":"running","cpuUsageNs":3637691016,"cpuAllowanceNs":4000000000,"memoryUsageBytes":73248768,"memoryPeakBytes":73785344,"memoryLimitBytes":4294967296,"processes":0},` +
		`{"name":"bob-kitchen-8","state":"stopped"},` +
		`{"name":"bob-kitchen-9","state":"running"}` +
		`]`
	if got != want {
		t.Fatalf("stats JSON\n got %s\nwant %s", got, want)
	}
	if project.name != "sc2-acme-kitchen" {
		t.Fatalf("read project %q, want the kitchen app project", project.name)
	}
	if project.calls != 1 {
		t.Fatalf("GetInstancesFull calls = %d, want exactly one", project.calls)
	}
}

func TestStatsPrintsAnEmptyArrayForAnEmptyProject(t *testing.T) {
	if got := compactJSON(t, runStats(t, &statsProject{}, "stats", "--json")); got != "[]" {
		t.Fatalf("stats JSON = %s, want []", got)
	}
}

func TestStatsTextShowsCPUTimeAndMemoryUsedOverLimit(t *testing.T) {
	project := &statsProject{instances: []api.InstanceFull{
		{
			Instance: api.Instance{Name: "bob-kitchen-7", Status: "Running", StatusCode: api.Running},
			State: &api.InstanceState{
				CPU:    api.InstanceStateCPU{Usage: 3637691016},
				Memory: api.InstanceStateMemory{Usage: 73248768, Total: 4294967296},
			},
		},
		{Instance: api.Instance{Name: "bob-kitchen-8", Status: "Stopped", StatusCode: api.Stopped}},
	}}

	text := runStats(t, project, "stats", "--project", "kitchen")

	for _, want := range []string{"NAME", "CPU TIME", "MEMORY", "bob-kitchen-7", "running", "4s", "69.9MB / 4.0GB", "bob-kitchen-8", "stopped"} {
		if !strings.Contains(text, want) {
			t.Fatalf("text output lacks %q:\n%s", want, text)
		}
	}
}

const statsMetricsFixture = `# HELP incus_disk_read_bytes_total The total number of bytes read.
# TYPE incus_disk_read_bytes_total counter
incus_disk_read_bytes_total{device="sda",name="bob-kitchen-7",project="sc2-acme-kitchen",type="container"} 1000
incus_disk_read_bytes_total{device="sdb",name="bob-kitchen-7",project="sc2-acme-kitchen",type="container"} 234
incus_disk_read_bytes_total{device="sda",name="bob-kitchen-77",project="sc2-acme-kitchen",type="container"} 99999
incus_disk_written_bytes_total{device="sda",name="bob-kitchen-7",project="sc2-acme-kitchen",type="container"} 5000
incus_disk_written_bytes_total{device="sdb",name="bob-kitchen-7",project="sc2-acme-kitchen",type="container"} 1
incus_disk_written_bytes_total{device="sda",name="other",project="sc2-acme-kitchen",type="container"} 77777
`

func ioProject() *statsProject {
	return &statsProject{
		metrics: statsMetricsFixture,
		instances: []api.InstanceFull{
			{Instance: api.Instance{Name: "bob-kitchen-8", Status: "Stopped", StatusCode: api.Stopped}, State: &api.InstanceState{}},
			{
				Instance: api.Instance{Name: "bob-kitchen-7", Status: "Running", StatusCode: api.Running},
				State: &api.InstanceState{
					CPU:       api.InstanceStateCPU{Usage: 3637691016, AllocatedTime: 4000000000},
					Memory:    api.InstanceStateMemory{Usage: 73248768, UsagePeak: 73785344, Total: 4294967296},
					Processes: 42,
					Network: map[string]api.InstanceStateNetwork{
						"lo":   {Type: "loopback", Counters: api.InstanceStateNetworkCounters{BytesReceived: 999, BytesSent: 999}},
						"eth0": {Type: "broadcast", Counters: api.InstanceStateNetworkCounters{BytesReceived: 100, BytesSent: 10}},
						"eth1": {Type: "broadcast", Counters: api.InstanceStateNetworkCounters{BytesReceived: 20, BytesSent: 5}},
					},
				},
			},
		},
	}
}

func TestStatsJSONAddsDiskNetworkAndProcessesAndKeepsTheOldKeys(t *testing.T) {
	project := ioProject()
	got := compactJSON(t, runStats(t, project, "stats", "--project", "kitchen", "--json"))
	want := `[` +
		`{"name":"bob-kitchen-7","state":"running","cpuUsageNs":3637691016,"cpuAllowanceNs":4000000000,"memoryUsageBytes":73248768,"memoryPeakBytes":73785344,"memoryLimitBytes":4294967296,` +
		`"diskReadBytes":1234,"diskWriteBytes":5001,"networkRxBytes":120,"networkTxBytes":15,"processes":42},` +
		`{"name":"bob-kitchen-8","state":"stopped"}` +
		`]`
	if got != want {
		t.Fatalf("stats JSON\n got %s\nwant %s", got, want)
	}
	if project.calls != 1 {
		t.Fatalf("GetInstancesFull calls = %d, want exactly one", project.calls)
	}
}

func TestStatsLeavesDiskAbsentWhenMetricsFail(t *testing.T) {
	project := ioProject()
	project.metrics, project.metricsErr = "", errors.New("forbidden")
	got := compactJSON(t, runStats(t, project, "stats", "--project", "kitchen", "--json"))
	if strings.Contains(got, "disk") {
		t.Fatalf("disk keys present after a failed metrics call: %s", got)
	}
	for _, want := range []string{`"networkRxBytes":120`, `"processes":42`, `"memoryUsageBytes":73248768`} {
		if !strings.Contains(got, want) {
			t.Fatalf("stats JSON lacks %s: %s", want, got)
		}
	}
}

func TestStatsTextShowsDiskNetworkAndProcesses(t *testing.T) {
	text := runStats(t, ioProject(), "stats", "--project", "kitchen")
	t.Log("\n" + text)
	for _, want := range []string{"DISK READ", "DISK WRITE", "NET RX", "NET TX", "PROCS", "1.2KB", "4.9KB", "120B", "15B", "42"} {
		if !strings.Contains(text, want) {
			t.Fatalf("text output lacks %q:\n%s", want, text)
		}
	}
}
