package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// keysMigrateServer is a keysSyncServer whose every app project has two
// Machines: the running container "dev", in the given state, and the stopped
// VM "parked".
type keysMigrateServer struct {
	keysSyncServer
	state   map[string]tenant.MachineKeyState
	applies *int
}

func (s keysMigrateServer) UseProject(name string) incusx.TenantResourceServer {
	return keysMigrateResource{keysSyncResource: s.keysSyncServer.UseProject(name).(keysSyncResource), state: s.state, project: name, applies: s.applies}
}

type keysMigrateResource struct {
	keysSyncResource
	state   map[string]tenant.MachineKeyState
	project string
	applies *int
}

func (r keysMigrateResource) GetInstances(api.InstanceType) ([]api.Instance, error) {
	return []api.Instance{
		{Name: "dev", Type: "container", StatusCode: api.Running, Status: "Running"},
		{Name: "parked", Type: "virtual-machine", StatusCode: api.Stopped, Status: "Stopped"},
	}, nil
}

type keysMigrateOperation struct{ incus.Operation }

func (keysMigrateOperation) WaitContext(context.Context) error { return nil }
func (keysMigrateOperation) Get() api.Operation                { return api.Operation{} }

func (r keysMigrateResource) ExecInstance(_ string, post api.InstanceExecPost, args *incus.InstanceExecArgs) (incus.Operation, error) {
	setup, _ := tenant.NewSSHDKeysSetup(tenant.DefaultV2UnixUser)
	if post.Command[2] == setup.ApplyScript() {
		*r.applies++
		r.state[r.project] = tenant.MachineKeysEffective
	}
	fmt.Fprintln(args.Stdout, "authorized-keys: "+string(r.state[r.project])+" (why)")
	close(args.DataDone)
	return keysMigrateOperation{}, nil
}

func keysMigrateConfig(state map[string]tenant.MachineKeyState, applies *int) commandConfig {
	writes := 0
	config := keysSyncConfig(map[string]bool{"obelix-thieso2-default": true, "obelix-thieso2-web": true}, &writes)
	config.tenantCreator.Server = keysMigrateServer{keysSyncServer: config.tenantCreator.Server.(keysSyncServer), state: state, applies: applies}
	return config
}

func TestKeysMigrateCheckExitsZeroWhenEveryRunningMachineIsEffective(t *testing.T) {
	applies := 0
	config := keysMigrateConfig(map[string]tenant.MachineKeyState{
		"obelix-thieso2-default": tenant.MachineKeysEffective, "obelix-thieso2-web": tenant.MachineKeysEffective,
	}, &applies)
	stdout, _, err := executeAdminForTestWithConfigAndStderr(t, config, "tenant", "keys-migrate", "thieso2", "--check")
	if err != nil {
		t.Fatalf("a stopped Machine or an effective one failed keys-migrate --check: %v\n%s", err, stdout)
	}
	for _, want := range []string{
		"  obelix-thieso2-default: current\n",
		"obelix-thieso2-default/dev (container): effective: why\n",
		"obelix-thieso2-default/parked (virtual-machine): stopped: stopped\n",
		"obelix-thieso2-web/dev (container): effective: why\n",
	} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("output lacks %q:\n%s", want, stdout)
		}
	}
}

func TestKeysMigrateCheckExitsNonZeroAndInstallsNothing(t *testing.T) {
	applies := 0
	config := keysMigrateConfig(map[string]tenant.MachineKeyState{
		"obelix-thieso2-default": tenant.MachineKeysEffective, "obelix-thieso2-web": tenant.MachineKeysNotInstalled,
	}, &applies)
	stdout, _, err := executeAdminForTestWithConfigAndStderr(t, config, "tenant", "keys-migrate", "thieso2", "--check")
	if err == nil || !strings.Contains(err.Error(), "1 Machine(s) do not read the Tenant Authorized Keys") {
		t.Fatalf("err = %v, want the Machine that is not effective\n%s", err, stdout)
	}
	if !strings.Contains(stdout, "obelix-thieso2-web/dev (container): NOT-INSTALLED: why\n") {
		t.Fatalf("output:\n%s", stdout)
	}
	if applies != 0 {
		t.Fatalf("--check ran the apply %d times", applies)
	}
}

func TestKeysMigrateSetsUpTheMachineThatIsNotInstalled(t *testing.T) {
	applies := 0
	config := keysMigrateConfig(map[string]tenant.MachineKeyState{
		"obelix-thieso2-default": tenant.MachineKeysEffective, "obelix-thieso2-web": tenant.MachineKeysNotInstalled,
	}, &applies)
	stdout, _, err := executeAdminForTestWithConfigAndStderr(t, config, "tenant", "keys-migrate", "thieso2")
	if err != nil {
		t.Fatalf("keys-migrate: %v\n%s", err, stdout)
	}
	if applies != 1 || !strings.Contains(stdout, "obelix-thieso2-web/dev (container): effective (was not-installed): why\n") {
		t.Fatalf("applies = %d, output:\n%s", applies, stdout)
	}
}

func TestKeysMigrateJSONCarriesEveryMachineState(t *testing.T) {
	applies := 0
	config := keysMigrateConfig(map[string]tenant.MachineKeyState{
		"obelix-thieso2-default": tenant.MachineKeysEffective, "obelix-thieso2-web": tenant.MachineKeysFileRefused,
	}, &applies)
	stdout, _, _ := executeAdminForTestWithConfigAndStderr(t, config, "--json", "tenant", "keys-migrate", "thieso2", "--check")
	var payload keysMigratePayload
	if err := json.Unmarshal([]byte(stdout), &payload); err != nil {
		t.Fatalf("output is not JSON: %v\n%s", err, stdout)
	}
	states := map[string]tenant.MachineKeyState{}
	for _, machine := range payload.Machines {
		states[machine.IncusProject+"/"+machine.Machine] = machine.State
	}
	if !payload.Check || len(payload.Tenants) != 1 || len(states) != 4 ||
		states["obelix-thieso2-web/dev"] != tenant.MachineKeysFileRefused || states["obelix-thieso2-web/parked"] != tenant.MachineKeysStopped {
		t.Fatalf("payload = %+v", payload)
	}
}
