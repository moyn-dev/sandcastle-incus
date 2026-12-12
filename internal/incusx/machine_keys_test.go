package incusx

import (
	"context"
	"errors"
	"fmt"
	"io"
	"slices"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// fakeKeyFleet plays the Machines of a fake keys server. A Machine answers
// the check with its state, and the apply moves it out of not-installed and
// installed-not-effective, as the real script does.
type fakeKeyFleet struct {
	*fakeMembersServer
	instances map[string][]api.Instance
	state     map[string]tenant.MachineKeyState
	execErr   map[string]error
	// events lists every sshd exec as "<check|apply> <project>/<machine> as
	// <login user>, key file <published|absent>".
	events []string
	// authorized is the key lines of each Machine's ~/.ssh/authorized_keys.
	// A Machine without an entry has an empty file.
	authorized map[string][]string
	stripErr   map[string]error
	// stripExit is the exit code of a Machine's strip script, 0 when unset.
	stripExit map[string]int
	// strips lists every strip exec as "<count|remove> <project>/<machine>:
	// <the keys on its strip list, by comment-free material>".
	strips []string
	// afterStrip runs when a Machine's strip exec has ended.
	afterStrip func(id string)
	// hung makes every exec of a Machine wait for its context, and
	// cancelled records that it was then cancelled.
	hung      map[string]bool
	cancelled bool
}

// strip plays tenant.KeyStrip's scripts on one Machine's key lines: a line
// stays when its key is on the keep side of the input, is revoked when on the
// strip side, and is unmanaged otherwise.
func (f *fakeKeyFleet) strip(id string, script string, input string) (string, bool) {
	remove := strings.Contains(script, "MODE=remove")
	if !strings.Contains(script, tenant.RevokedKeysName+":") || (!remove && !strings.Contains(script, "MODE=check")) {
		return "", false
	}
	keep, strip := map[string]bool{}, map[string]bool{}
	var listed []string
	for _, line := range strings.Split(input, "\n") {
		switch fields := strings.Fields(line); {
		case len(fields) == 3 && fields[0] == "keep":
			keep[fields[1]+" "+fields[2]] = true
		case len(fields) == 4 && fields[0] == "strip":
			strip[fields[2]+" "+fields[3]] = true
			listed = append(listed, fields[3])
		}
	}
	kind := "count"
	if remove {
		kind = "remove"
	}
	f.strips = append(f.strips, kind+" "+id+": "+strings.Join(listed, ","))
	var left []string
	present, removed, unmanaged := 0, 0, 0
	for _, line := range f.authorized[id] {
		material := tenant.SSHKeyMaterial(line)
		switch {
		case keep[material]:
		case strip[material] && remove:
			removed++
			continue
		case strip[material]:
			present++
		default:
			unmanaged++
		}
		left = append(left, line)
	}
	f.authorized[id] = left
	return fmt.Sprintf("%s: present=%d removed=%d unmanaged=%d", tenant.RevokedKeysName, present, removed, unmanaged), true
}

func (f *fakeKeyFleet) UseProject(name string) TenantResourceServer {
	return &fakeKeyFleetProject{fakeDomainResources: f.fakeMembersServer.UseProject(name).(*fakeDomainResources), fleet: f, project: name}
}

type fakeKeyFleetProject struct {
	*fakeDomainResources
	fleet   *fakeKeyFleet
	project string
}

func (p *fakeKeyFleetProject) GetInstances(api.InstanceType) ([]api.Instance, error) {
	return p.fleet.instances[p.project], nil
}

func (p *fakeKeyFleetProject) ExecInstance(name string, post api.InstanceExecPost, args *incus.InstanceExecArgs) (incus.Operation, error) {
	id := p.project + "/" + name
	if err := p.fleet.execErr[id]; err != nil {
		return nil, err
	}
	if p.fleet.hung[id] {
		return hungOperation{cancelled: &p.fleet.cancelled}, nil
	}
	if args.Stdin != nil {
		input, _ := io.ReadAll(args.Stdin)
		if report, ok := p.fleet.strip(id, post.Command[len(post.Command)-1], string(input)); ok {
			if err := p.fleet.stripErr[id]; err != nil {
				return nil, err
			}
			fmt.Fprintln(args.Stdout, report)
			close(args.DataDone)
			if p.fleet.afterStrip != nil {
				p.fleet.afterStrip(id)
			}
			return exitedOperation{code: p.fleet.stripExit[id]}, nil
		}
	}
	kind, user := "", ""
	for _, candidate := range []string{"dev", "eu"} {
		setup, _ := tenant.NewSSHDKeysSetup(candidate)
		switch post.Command[2] {
		case setup.CheckScript():
			kind, user = "check", candidate
		case setup.ApplyScript():
			kind, user = "apply", candidate
		}
	}
	if kind == "" || !slices.Equal(post.Command[:2], []string{"/bin/sh", "-c"}) {
		return nil, fmt.Errorf("unexpected exec in %s: %q", id, post.Command[:2])
	}
	published := "absent"
	if _, ok := p.storage.files["sc-keys/"+user]; ok {
		published = "published"
	}
	p.fleet.events = append(p.fleet.events, fmt.Sprintf("%s %s as %s, key file %s", kind, id, user, published))
	state := p.fleet.state[id]
	if kind == "apply" && (state == tenant.MachineKeysNotInstalled || state == tenant.MachineKeysNotEffective) {
		state = tenant.MachineKeysEffective
		p.fleet.state[id] = state
	}
	if state == "" {
		fmt.Fprintln(args.Stdout, "login user "+user+" does not exist on this Machine")
	} else {
		fmt.Fprintln(args.Stdout, "authorized-keys: "+string(state)+" (detail of "+name+")")
	}
	close(args.DataDone)
	return fakeOperation{}, nil
}

func keyMachine(name string, kind string, status api.StatusCode, config map[string]string) api.Instance {
	return api.Instance{Name: name, Type: kind, StatusCode: status, Status: status.String(), InstancePut: api.InstancePut{Config: config}}
}

func newFakeKeyFleet() *fakeKeyFleet {
	return &fakeKeyFleet{
		fakeMembersServer: newFakeKeysServer(),
		instances: map[string][]api.Instance{
			"sc2-acme-zp": {
				keyMachine("old", "container", api.Running, map[string]string{meta.KeyKind: meta.KindMachine}),
				keyMachine("broken", "container", api.Running, nil),
				keyMachine("off", "virtual-machine", api.Stopped, nil),
				keyMachine("bare", "container", api.Running, map[string]string{meta.KeyV2Bare: "true"}),
				keyMachine("sidecar", "container", api.Running, map[string]string{meta.KeyKind: "sidecar"}),
			},
			"sc2-acme-web": {
				keyMachine("new", "virtual-machine", api.Running, nil),
				keyMachine("half", "container", api.Running, nil),
			},
		},
		state: map[string]tenant.MachineKeyState{
			"sc2-acme-zp/old":   tenant.MachineKeysNotInstalled,
			"sc2-acme-web/new":  tenant.MachineKeysEffective,
			"sc2-acme-web/half": tenant.MachineKeysNotEffective,
		},
		execErr:    map[string]error{"sc2-acme-zp/broken": errors.New("agent not running")},
		authorized: map[string][]string{},
		stripErr:   map[string]error{},
		stripExit:  map[string]int{},
	}
}

func keyRows(statuses []tenant.MachineKeyStatus) []string {
	var rows []string
	for _, status := range statuses {
		row := status.IncusProject + "/" + status.Machine + " " + string(status.State)
		if status.Before != "" {
			row += " was " + string(status.Before)
		}
		rows = append(rows, row)
	}
	return rows
}

func TestMigrateMachineKeysPublishesThenSetsUpEveryRunningMachine(t *testing.T) {
	fleet := newFakeKeyFleet()
	publications, statuses, err := (TenantCreator{Server: fleet}).MigrateMachineKeys(context.Background(), "sc2", []string{"acme"}, false)
	if len(publications) != 1 || !publications[0].Current() {
		t.Fatalf("publications = %+v", publications)
	}
	wantRows := []string{
		"sc2-acme-web/new effective",
		"sc2-acme-web/half effective was installed-not-effective",
		"sc2-acme-zp/old effective was not-installed",
		"sc2-acme-zp/broken unknown",
		"sc2-acme-zp/off stopped",
		"sc2-acme-zp/bare bare",
	}
	if got := keyRows(statuses); !slices.Equal(got, wantRows) {
		t.Fatalf("rows:\n%s\nwant:\n%s", strings.Join(got, "\n"), strings.Join(wantRows, "\n"))
	}
	// The key file is on the volume before any Machine is asked: the setup
	// is only installed where the volume is mounted. Stopped and bare
	// Machines and the sidecar are never entered, an effective Machine is
	// only checked, and the Machine that failed did not stop the others.
	wantEvents := []string{
		"check sc2-acme-web/new as dev, key file published",
		"check sc2-acme-web/half as dev, key file published",
		"apply sc2-acme-web/half as dev, key file published",
		"check sc2-acme-zp/old as dev, key file published",
		"apply sc2-acme-zp/old as dev, key file published",
	}
	if !slices.Equal(fleet.events, wantEvents) {
		t.Fatalf("events:\n%s\nwant:\n%s", strings.Join(fleet.events, "\n"), strings.Join(wantEvents, "\n"))
	}
	if err == nil || !strings.Contains(err.Error(), "1 Machine(s) do not read") {
		t.Fatalf("err = %v, want the one unknown Machine and nothing about the stopped or bare one", err)
	}
	for _, status := range statuses {
		if status.Machine == "broken" && !strings.Contains(status.Detail, "agent not running") {
			t.Fatalf("broken: %+v", status)
		}
		if status.Tenant != "acme" {
			t.Fatalf("row without its tenant: %+v", status)
		}
	}

	delete(fleet.execErr, "sc2-acme-zp/broken")
	fleet.state["sc2-acme-zp/broken"] = tenant.MachineKeysEffective
	fleet.events = nil
	if _, _, err := (TenantCreator{Server: fleet}).MigrateMachineKeys(context.Background(), "sc2", []string{"acme"}, false); err != nil {
		t.Fatalf("a fleet of effective, stopped and bare Machines failed the run: %v", err)
	}
	for _, event := range fleet.events {
		if strings.HasPrefix(event, "apply") {
			t.Fatalf("a second run applied again: %v", fleet.events)
		}
	}
}

func TestMigrateMachineKeysCheckChangesNothing(t *testing.T) {
	fleet := newFakeKeyFleet()
	_, statuses, err := (TenantCreator{Server: fleet}).MigrateMachineKeys(context.Background(), "sc2", []string{"acme"}, true)
	wantRows := []string{
		"sc2-acme-web/new effective",
		"sc2-acme-web/half installed-not-effective",
		"sc2-acme-zp/old not-installed",
		"sc2-acme-zp/broken unknown",
		"sc2-acme-zp/off stopped",
		"sc2-acme-zp/bare bare",
	}
	if got := keyRows(statuses); !slices.Equal(got, wantRows) {
		t.Fatalf("rows:\n%s\nwant:\n%s", strings.Join(got, "\n"), strings.Join(wantRows, "\n"))
	}
	for _, event := range fleet.events {
		if !strings.HasPrefix(event, "check") || !strings.HasSuffix(event, "key file absent") {
			t.Fatalf("--check published or applied: %v", fleet.events)
		}
	}
	if err == nil || !strings.Contains(err.Error(), "3 Machine(s) do not read") {
		t.Fatalf("err = %v, want three Machines that are not effective", err)
	}
}

func TestMigrateMachineKeysLeavesAMachineWithoutTheMountAlone(t *testing.T) {
	fleet := newFakeKeyFleet()
	for id, state := range map[string]tenant.MachineKeyState{
		"sc2-acme-zp/old":    tenant.MachineKeysMountMissing,
		"sc2-acme-web/half":  tenant.MachineKeysFileRefused,
		"sc2-acme-zp/broken": tenant.MachineKeysFileMissing,
	} {
		fleet.state[id] = state
	}
	delete(fleet.execErr, "sc2-acme-zp/broken")
	_, statuses, err := (TenantCreator{Server: fleet}).MigrateMachineKeys(context.Background(), "sc2", []string{"acme"}, false)
	for _, event := range fleet.events {
		if strings.HasPrefix(event, "apply") {
			t.Fatalf("applied on a Machine whose state the apply cannot change: %v", fleet.events)
		}
	}
	if err == nil || !strings.Contains(err.Error(), "3 Machine(s)") {
		t.Fatalf("err = %v", err)
	}
	for _, status := range statuses {
		if status.Machine == "old" && (status.State != tenant.MachineKeysMountMissing || status.Detail != "detail of old") {
			t.Fatalf("old: %+v", status)
		}
	}
}

func TestMigrateMachineKeysWithoutTenantsCoversTheInstallWithEachLoginUser(t *testing.T) {
	fleet := newFakeKeyFleet()
	fleet.projects["sc2-acme-eu"].Config[keyV2User] = "eu"
	fleet.instances["sc2-acme-eu-default"] = []api.Instance{keyMachine("m", "container", api.Running, nil)}
	fleet.state["sc2-acme-eu-default/m"] = tenant.MachineKeysNotInstalled
	_, statuses, _ := (TenantCreator{Server: fleet}).MigrateMachineKeys(context.Background(), "sc2", nil, false)
	if !slices.Contains(fleet.events, "apply sc2-acme-eu-default/m as eu, key file published") {
		t.Fatalf("tenant acme-eu was not set up with its own login user: %v", fleet.events)
	}
	if !slices.Contains(keyRows(statuses), "sc2-acme-eu-default/m effective was not-installed") {
		t.Fatalf("rows = %v", keyRows(statuses))
	}
}

func TestRunMachineKeyScriptDoesNotInventAState(t *testing.T) {
	fleet := newFakeKeyFleet()
	// "nouser" answers without a state line, as the script does when the
	// login user is missing.
	_, err := runMachineKeyScript(context.Background(), fleet.UseProject("sc2-acme-zp"), "nouser", "dev", false)
	if err == nil || !strings.Contains(err.Error(), "does not exist on this Machine") {
		t.Fatalf("err = %v, want the Machine's own words", err)
	}
	fleet.events = nil
	if _, err := runMachineKeyScript(context.Background(), fleet.UseProject("sc2-acme-zp"), "old", "dev*", false); err == nil || !strings.Contains(err.Error(), "not a plain unix user name") {
		t.Fatalf("err = %v, want the refusal of a login user no Match block can carry", err)
	}
}
