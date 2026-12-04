package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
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

func TestListJSONNamesAMachinesStateAndAddress(t *testing.T) {
	entries := machineEntriesOf([]meta.Machine{
		{Name: "web", Type: "container", Running: true, PrivateIP: "10.0.0.5"},
		{Name: "db", Type: "container"},
	})
	raw, err := json.Marshal(entries)
	if err != nil {
		t.Fatal(err)
	}
	var got []map[string]any
	if err := json.Unmarshal(raw, &got); err != nil {
		t.Fatal(err)
	}
	db, web := got[0], got[1]
	if web["state"] != "running" || web["privateIP"] != "10.0.0.5" {
		t.Fatalf("web = %v", web)
	}
	if db["state"] != "stopped" {
		t.Fatalf("db = %v", db)
	}
	if _, ok := db["privateIP"]; ok {
		t.Fatalf("a machine without an address reports one: %v", db)
	}
	fields := web["fields"].([]any)
	if len(fields) != 6 || fields[0] != "web" || fields[1] != "container" || fields[2] != "running" || fields[3] != "10.0.0.5" {
		t.Fatalf("positional fields changed: %v", fields)
	}
}

type startedBareResource struct {
	incusx.TenantResourceServer
	started bool
}

func (r *startedBareResource) GetProfile(string) (*api.Profile, string, error) {
	return &api.Profile{Name: "default"}, "", nil
}

func (r *startedBareResource) GetInstance(string) (*api.Instance, string, error) {
	status := api.Stopped
	if r.started {
		status = api.Running
	}
	return &api.Instance{
		Name:            "dev",
		StatusCode:      status,
		InstancePut:     api.InstancePut{Config: map[string]string{meta.KeyV2Bare: "true"}},
		ExpandedDevices: map[string]map[string]string{"eth0": {"type": "nic"}},
	}, "", nil
}

func (r *startedBareResource) UpdateInstanceState(string, api.InstanceStatePut, string) (incus.Operation, error) {
	r.started = true
	return doneOperation{}, nil
}

func (r *startedBareResource) GetInstanceState(string) (*api.InstanceState, string, error) {
	return &api.InstanceState{Network: map[string]api.InstanceStateNetwork{
		"eth0": {Addresses: []api.InstanceStateNetworkAddress{{Family: "inet", Scope: "global", Address: "10.0.0.7", Netmask: "24"}}},
	}}, "", nil
}

type doneOperation struct{ incus.Operation }

func (doneOperation) Wait() error { return nil }

type startedBareServer struct {
	incusx.TenantCreateServer
	resource *startedBareResource
}

func (s startedBareServer) UseProject(string) incusx.TenantResourceServer { return s.resource }

func dialStoppedBareMachine(t *testing.T, launch launchV2Options) (string, string) {
	t.Helper()
	useLoginHomeForTest(t)
	var stdout, stderr bytes.Buffer
	config := commandConfig{
		stdout:        &stdout,
		stderr:        &stderr,
		adminConfig:   scconfig.Admin{Tenant: "acme", Project: "default"},
		tenantCreator: incusx.TenantCreator{Server: startedBareServer{resource: &startedBareResource{}}},
	}
	summary := tenant.Summary{Tenant: "acme", DNSSuffix: "acme", Projects: []meta.Project{{Name: "default"}}}
	dialed, err := dialV2Machine(context.Background(), config, summary, "default:dev", launch)
	if err != nil {
		t.Fatal(err)
	}
	if !dialed.bare {
		t.Fatalf("dialed = %+v, want the bare machine", dialed)
	}
	return stdout.String(), stderr.String()
}

func TestConnectQuietKeepsProgressOffStdout(t *testing.T) {
	stdout, stderr := dialStoppedBareMachine(t, launchV2Options{Quiet: true})
	if stdout != "" {
		t.Fatalf("quiet dial wrote %q to stdout", stdout)
	}
	if !strings.Contains(stderr, "started.") {
		t.Fatalf("quiet dial lost its progress line: stderr %q", stderr)
	}

	stdout, _ = dialStoppedBareMachine(t, launchV2Options{})
	if !strings.Contains(stdout, "started.") {
		t.Fatalf("the default dial no longer reports the start on stdout: %q", stdout)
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
