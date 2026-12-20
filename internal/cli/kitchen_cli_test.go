package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/spf13/pflag"
)

func TestCreateRefusesHostAccessOnAVirtualMachine(t *testing.T) {
	summary := tenant.Summary{Tenant: "acme", DNSSuffix: "acme", Projects: []meta.Project{{Name: "default"}}}
	for _, access := range []incusx.MachineHostAccess{{Nesting: true}, {KVM: true}, {Vsock: true}} {
		err := runCreateMachineV2(context.Background(), commandConfig{}, &rootOptions{}, summary, "default:web", createV2Options{VM: true, HostAccess: access})
		if err == nil || !strings.Contains(err.Error(), "cannot be combined with --vm") {
			t.Fatalf("%+v: want a refusal before touching Incus, got %v", access, err)
		}
	}
}

func createDryRunJSON(t *testing.T, access incusx.MachineHostAccess) map[string]any {
	t.Helper()
	var stdout bytes.Buffer
	config := commandConfig{stdout: &stdout, stderr: &bytes.Buffer{}, adminConfig: scconfig.Admin{Tenant: "acme", Project: "default"}}
	summary := tenant.Summary{Tenant: "acme", DNSSuffix: "acme", Projects: []meta.Project{{Name: "default"}}}
	if err := runCreateMachineV2(context.Background(), config, &rootOptions{output: outputJSON}, summary, "default:web", createV2Options{DryRun: true, HostAccess: access}); err != nil {
		t.Fatal(err)
	}
	var payload map[string]any
	if err := json.Unmarshal(stdout.Bytes(), &payload); err != nil {
		t.Fatalf("dry run JSON %q: %v", stdout.String(), err)
	}
	return payload
}

func TestCreateHostAccessFlagsReachTheCreatePlan(t *testing.T) {
	payload := createDryRunJSON(t, incusx.MachineHostAccess{Nesting: true, KVM: true, Vsock: true})
	for _, key := range []string{"nesting", "kvm", "vsock"} {
		if payload[key] != true {
			t.Fatalf("dry run %s = %v, want true (payload %v)", key, payload[key], payload)
		}
	}
	plain := createDryRunJSON(t, incusx.MachineHostAccess{})
	for _, key := range []string{"nesting", "kvm", "vsock"} {
		if _, ok := plain[key]; ok {
			t.Fatalf("a create without host-access flags reports %s: %v", key, plain)
		}
	}
}

func runListJSON(t *testing.T, args ...string) []byte {
	t.Helper()
	useLoginHomeForTest(t)
	var stdout bytes.Buffer
	cache := &fakeResourceClient{result: authapp.ResourceListResult{
		Tenant:  tenant.Summary{Tenant: "acme"},
		Project: "default",
		Machines: []meta.Machine{
			{Tenant: "acme", Project: "default", Name: "web", Type: "container", Running: true, PrivateIP: "10.0.0.5", CreatedAt: "2026-12-19T10:15:00Z"},
			{Tenant: "acme", Project: "default", Name: "db", Type: "container"},
		},
	}}
	config := commandConfig{
		stdout:        &stdout,
		stderr:        &bytes.Buffer{},
		adminConfig:   scconfig.Admin{Remote: "obelix", Tenant: "acme", Project: "default"},
		authResources: cache,
	}
	command := newListCommand(config, &rootOptions{output: outputJSON})
	command.SetArgs(args)
	if err := command.Execute(); err != nil {
		t.Fatalf("sc ls %v: %v", args, err)
	}
	return stdout.Bytes()
}

func byName(t *testing.T, machines []map[string]any) map[string]map[string]any {
	t.Helper()
	out := map[string]map[string]any{}
	for _, m := range machines {
		out[m["name"].(string)] = m
	}
	if len(out) != 2 {
		t.Fatalf("machines = %v, want web and db", machines)
	}
	return out
}

func TestListJSONNamesStateAndAddressInTheProjectListing(t *testing.T) {
	var payload struct {
		Machines []map[string]any `json:"machines"`
	}
	raw := runListJSON(t)
	if err := json.Unmarshal(raw, &payload); err != nil {
		t.Fatalf("sc ls --json %q: %v", raw, err)
	}
	machines := byName(t, payload.Machines)
	web, db := machines["web"], machines["db"]
	if web["state"] != "running" || web["privateIP"] != "10.0.0.5" || web["running"] != true {
		t.Fatalf("web = %v", web)
	}
	if db["state"] != "stopped" || db["privateIP"] != "" {
		t.Fatalf("db = %v", db)
	}
	if _, ok := db["running"]; ok {
		t.Fatalf("the existing running field changed for a stopped machine: %v", db)
	}
}

func TestListJSONNamesStateAndAddressInThePathListing(t *testing.T) {
	var payload struct {
		Listings []struct {
			Entries []map[string]any `json:"entries"`
		} `json:"listings"`
	}
	raw := runListJSON(t, ".")
	if err := json.Unmarshal(raw, &payload); err != nil || len(payload.Listings) != 1 {
		t.Fatalf("sc ls --json . %q: %v", raw, err)
	}
	machines := byName(t, payload.Listings[0].Entries)
	web, db := machines["web"], machines["db"]
	if web["state"] != "running" || web["privateIP"] != "10.0.0.5" {
		t.Fatalf("web = %v", web)
	}
	if db["state"] != "stopped" {
		t.Fatalf("db = %v", db)
	}
	if _, ok := db["privateIP"]; ok {
		t.Fatalf("a machine without an address reports one: %v", db)
	}
	if web["createdAt"] != "2026-12-19T10:15:00Z" {
		t.Fatalf("web createdAt = %v, want the RFC 3339 time", web["createdAt"])
	}
	if _, ok := db["createdAt"]; ok {
		t.Fatalf("a machine without a creation time reports one: %v", db)
	}
	fields := web["fields"].([]any)
	if len(fields) != 6 || fields[0] != "web" || fields[1] != "container" || fields[2] != "running" || fields[3] != "10.0.0.5" {
		t.Fatalf("positional fields changed: %v", fields)
	}
}

// machineResource is one Incus project holding at most one machine. It
// records what a command asked Incus for, so a test sees the flags arrive.
type machineResource struct {
	incusx.TenantResourceServer
	instance *api.Instance
	created  []api.InstancesPost
	address  string
	// onCloudInitRead runs when the dial asks whether cloud-init is still
	// running, and reports that it is.
	onCloudInitRead func()
}

func (r *machineResource) GetProfile(string) (*api.Profile, string, error) {
	return &api.Profile{Name: "default"}, "", nil
}

func (r *machineResource) GetInstance(string) (*api.Instance, string, error) {
	if r.instance == nil {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "not found")
	}
	return r.instance, "", nil
}

func (r *machineResource) CreateInstance(post api.InstancesPost) (incus.Operation, error) {
	r.created = append(r.created, post)
	r.instance = &api.Instance{Name: post.Name, StatusCode: api.Stopped, InstancePut: post.InstancePut, ExpandedDevices: map[string]map[string]string{"eth0": {"type": "nic"}}}
	return doneOperation{}, nil
}

func (r *machineResource) UpdateInstanceState(_ string, put api.InstanceStatePut, _ string) (incus.Operation, error) {
	if put.Action == "start" {
		r.instance.StatusCode = api.Running
	}
	return doneOperation{}, nil
}

func (r *machineResource) GetInstanceState(string) (*api.InstanceState, string, error) {
	return &api.InstanceState{Network: map[string]api.InstanceStateNetwork{
		"eth0": {Addresses: []api.InstanceStateNetworkAddress{{Family: "inet", Scope: "global", Address: r.address, Netmask: "24"}}},
	}}, "", nil
}

func (r *machineResource) GetInstanceFile(_ string, path string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	if path == "/var/lib/cloud" && r.onCloudInitRead != nil {
		r.onCloudInitRead()
		return io.NopCloser(strings.NewReader("")), &incus.InstanceFileResponse{}, nil
	}
	return nil, nil, api.StatusErrorf(http.StatusNotFound, "not found")
}

type doneOperation struct{ incus.Operation }

func (doneOperation) Wait() error { return nil }

type machineServer struct {
	incusx.TenantCreateServer
	resource *machineResource
}

func (s machineServer) UseProject(string) incusx.TenantResourceServer { return s.resource }

func stoppedMachine(bare bool) *api.Instance {
	config := map[string]string{}
	if bare {
		config[meta.KeyV2Bare] = "true"
	}
	return &api.Instance{
		Name:            "dev",
		StatusCode:      api.Stopped,
		InstancePut:     api.InstancePut{Config: config},
		ExpandedDevices: map[string]map[string]string{"eth0": {"type": "nic"}},
	}
}

func runSC(t *testing.T, ctx context.Context, resource *machineResource, args ...string) (string, string, error) {
	t.Helper()
	useLoginHomeForTest(t)
	var stdout, stderr bytes.Buffer
	root := NewRootCommand(commandConfig{
		stdout:        &stdout,
		stderr:        &stderr,
		adminConfig:   scconfig.Admin{Remote: "obelix", Tenant: "acme", Project: "default"},
		tenantStore:   tenant.MemoryStore{Projects: v2TenantProjects("acme", "10.61.0.0/24", "default")},
		tenantCreator: incusx.TenantCreator{Server: machineServer{resource: resource}},
	})
	root.SetArgs(args)
	err := root.ExecuteContext(ctx)
	return stdout.String(), stderr.String(), err
}

func TestCreateHostAccessFlagsReachTheCreateCall(t *testing.T) {
	resource := &machineResource{address: "10.61.0.9"}
	if _, stderr, err := runSC(t, context.Background(), resource, "create", "default:web", "--no-scratch", "--nesting", "--kvm", "--vsock"); err != nil {
		t.Fatalf("sc create: %v\n%s", err, stderr)
	}
	if len(resource.created) != 1 {
		t.Fatalf("created %d instances, want 1", len(resource.created))
	}
	post := resource.created[0]
	if post.Config["security.nesting"] != "true" {
		t.Fatalf("security.nesting = %q", post.Config["security.nesting"])
	}
	for _, device := range []string{"kvm", "vsock", "vhost-vsock", "vhost-net"} {
		if post.Devices[device]["source"] != "/dev/"+device {
			t.Fatalf("device %s = %v (devices %v)", device, post.Devices[device], post.Devices)
		}
	}

	plain := &machineResource{address: "10.61.0.9"}
	if _, stderr, err := runSC(t, context.Background(), plain, "create", "default:web", "--no-scratch"); err != nil {
		t.Fatalf("sc create: %v\n%s", err, stderr)
	}
	if _, set := plain.created[0].Config["security.nesting"]; set || len(plain.created[0].Devices) != 0 {
		t.Fatalf("a create without the flags asked for host access: config %v devices %v", plain.created[0].Config, plain.created[0].Devices)
	}
}

// The dial of a machine with sshd waits for cloud-init and then for port 22.
// The fake cancels the run once the wait is announced, and the address is the
// broadcast address, which no TCP dial reaches, so the dial ends right there.
func dialStoppedMachineWaitingForCloudInit(t *testing.T, args ...string) (string, string) {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	resource := &machineResource{instance: stoppedMachine(false), address: "255.255.255.255", onCloudInitRead: cancel}
	stdout, stderr, err := runSC(t, ctx, resource, args...)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("sc %v: want the dial to end at the cancelled wait, got %v", args, err)
	}
	return stdout, stderr
}

func TestConnectQuietKeepsTheCloudInitWaitOffStdout(t *testing.T) {
	stdout, stderr := dialStoppedMachineWaitingForCloudInit(t, "connect", "-q", "default:dev", "--", "true")
	if stdout != "" {
		t.Fatalf("quiet connect wrote %q to stdout", stdout)
	}
	if !strings.Contains(stderr, "started.") || !strings.Contains(stderr, "Waiting for cloud-init") {
		t.Fatalf("quiet connect lost its progress lines: stderr %q", stderr)
	}

	stdout, _ = dialStoppedMachineWaitingForCloudInit(t, "connect", "default:dev", "--", "true")
	if !strings.Contains(stdout, "Waiting for cloud-init") {
		t.Fatalf("the default connect no longer reports the cloud-init wait on stdout: %q", stdout)
	}
}

func TestKitchenFlagsAreOptIn(t *testing.T) {
	create := newCreateCommand(commandConfig{}, &rootOptions{}).Flags()
	connect := newConnectCommand(commandConfig{}, &rootOptions{}).Flags()
	for _, flag := range []struct {
		set  interface{ Lookup(string) *pflag.Flag }
		name string
	}{{create, "nesting"}, {create, "kvm"}, {create, "vsock"}, {connect, "quiet"}} {
		if got := flag.set.Lookup(flag.name); got == nil || got.DefValue != "false" {
			t.Fatalf("--%s = %+v, want an opt-in boolean", flag.name, got)
		}
	}
}
