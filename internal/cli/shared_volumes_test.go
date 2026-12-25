package cli

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type sharedVolumesServer struct {
	incusx.TenantCreateServer
	instance api.Instance
}

func (s sharedVolumesServer) UseProject(string) incusx.TenantResourceServer {
	return sharedVolumesResource{instance: s.instance}
}

// sharedVolumesResource only reads: any write panics on the nil interface.
type sharedVolumesResource struct {
	incusx.TenantResourceServer
	instance api.Instance
}

func (r sharedVolumesResource) GetInstance(string) (*api.Instance, string, error) {
	return &r.instance, "", nil
}

// The Kitchen parses this output: the field names are the contract.
func TestSharedVolumesJSON(t *testing.T) {
	instance := api.Instance{
		Name:        "link",
		InstancePut: api.InstancePut{Config: api.ConfigMap{meta.KeyV2NoSharedVolumes: "true"}},
		ExpandedDevices: map[string]map[string]string{
			"root":        {"type": "disk", "pool": "default", "path": "/"},
			"workspace":   {"type": "none"},
			"sc-platform": {"type": "disk", "pool": "default", "source": "sc-platform", "path": "/.sc/platform", "readonly": "true"},
			"cache":       {"type": "disk", "pool": "default", "source": "git-cache", "path": "/cache"},
		},
	}
	config := commandConfig{
		adminConfig:   testAdminConfig(),
		tenantStore:   tenant.MemoryStore{Projects: v2TenantProjects("acme", "10.123.0.0/24")},
		tenantCreator: incusx.TenantCreator{Server: sharedVolumesServer{instance: instance}},
	}
	config.adminConfig.Tenant = "acme"
	stdout, err := executeForTestWithConfig(t, config, "shared-volumes", "default:link", "--json")
	if err != nil {
		t.Fatalf("shared-volumes: %v", err)
	}
	var got, want any
	if err := json.Unmarshal([]byte(stdout), &got); err != nil {
		t.Fatalf("not JSON: %q", stdout)
	}
	_ = json.Unmarshal([]byte(`{"machine":"link","no_shared_volumes":true,"mounts":[
		{"device":"cache","source":"git-cache","pool":"default","path":"/cache","readonly":false,"own_scratch":false},
		{"device":"sc-platform","source":"sc-platform","pool":"default","path":"/.sc/platform","readonly":true,"own_scratch":false}]}`), &want)
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %s", stdout)
	}
}

// A name too long for "<machine>-scratch" gets a hashed volume name, which
// only Sandcastle knows.
func TestSharedVolumesMarksOwnScratch(t *testing.T) {
	name := "a" + strings.Repeat("b", 59)
	scratch := tenant.MachineScratch{Machine: name}.VolumeName()
	if scratch == name+"-scratch" {
		t.Fatalf("%q is not hashed; the test needs a longer name", scratch)
	}
	instance := api.Instance{
		Name: name,
		ExpandedDevices: map[string]map[string]string{
			"scratch": {"type": "disk", "pool": "default", "source": scratch, "path": "/scratch"},
			"other":   {"type": "disk", "pool": "default", "source": "other-scratch", "path": "/other"},
		},
	}
	config := commandConfig{
		adminConfig:   testAdminConfig(),
		tenantStore:   tenant.MemoryStore{Projects: v2TenantProjects("acme", "10.123.0.0/24")},
		tenantCreator: incusx.TenantCreator{Server: sharedVolumesServer{instance: instance}},
	}
	config.adminConfig.Tenant = "acme"
	stdout, err := executeForTestWithConfig(t, config, "shared-volumes", "default:"+name, "--json")
	if err != nil {
		t.Fatalf("shared-volumes: %v", err)
	}
	var got incusx.MachineSharedVolumes
	if err := json.Unmarshal([]byte(stdout), &got); err != nil {
		t.Fatalf("not JSON: %q", stdout)
	}
	own := map[string]bool{}
	for _, mount := range got.Mounts {
		own[mount.Device] = mount.OwnScratch
	}
	if want := map[string]bool{"other": false, "scratch": true}; !reflect.DeepEqual(own, want) {
		t.Fatalf("own_scratch = %v, want %v", own, want)
	}
}
