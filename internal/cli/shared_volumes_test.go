package cli

import (
	"encoding/json"
	"reflect"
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
		{"device":"cache","source":"git-cache","pool":"default","path":"/cache","readonly":false},
		{"device":"sc-platform","source":"sc-platform","pool":"default","path":"/.sc/platform","readonly":true}]}`), &want)
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %s", stdout)
	}
}
