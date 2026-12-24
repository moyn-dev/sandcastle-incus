package incusx

import (
	"context"
	"io"
	"net/http"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/projectbroker"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// poolHostFake is a host with some storage pools and appliance files; every
// other call panics through the nil embedded interfaces, so a test fails on
// any write it did not expect.
type poolHostFake struct {
	TenantCreateServer
	pools  map[string]bool
	files  map[string]string // "<project>/<instance>:<path>" -> content
	writes []string
}

func (f *poolHostFake) GetStoragePool(name string) (*api.StoragePool, string, error) {
	if !f.pools[name] {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "Storage pool not found")
	}
	return &api.StoragePool{Name: name}, "", nil
}

func (f *poolHostFake) CreateProject(project api.ProjectsPost) error {
	f.writes = append(f.writes, "create "+project.Name)
	return nil
}

func (f *poolHostFake) UpdateProject(name string, _ api.ProjectPut, _ string) error {
	f.writes = append(f.writes, "update "+name)
	return nil
}

func (f *poolHostFake) UseProject(name string) TenantResourceServer {
	return poolProjectFake{host: f, project: name}
}

type poolProjectFake struct {
	TenantResourceServer
	host    *poolHostFake
	project string
}

func (p poolProjectFake) GetInstanceFile(instance, path string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	content, ok := p.host.files[p.project+"/"+instance+":"+path]
	if !ok {
		return nil, nil, api.StatusErrorf(http.StatusNotFound, "not found")
	}
	return io.NopCloser(strings.NewReader(content)), &incus.InstanceFileResponse{}, nil
}

// #227: a pool missing on the host fails the create before anything is
// written, so no project records a pool the host does not have.
func TestCreateTenantV2ChecksTheStoragePoolBeforeAnyWrite(t *testing.T) {
	host := &poolHostFake{pools: map[string]bool{"local": true}}
	err := TenantCreator{Server: host}.CreateTenantV2(context.Background(), tenant.CreatePlanV2{Tenant: "thies", InfraProject: "miraculix-thies", StoragePool: "default"}, CreateV2Options{})
	if err == nil || !strings.Contains(err.Error(), `storage pool "default" not found`) {
		t.Fatalf("err = %v", err)
	}
	if len(host.writes) != 0 {
		t.Fatalf("writes = %v, want none", host.writes)
	}
}

// #316: an install records its pools in its Auth App's environment, else its
// broker's. The built-in storage pool name says nothing and counts as unset;
// a CIDR pool is kept as written.
func TestInstallPoolsReadTheInstallsRecord(t *testing.T) {
	authEnv := "SANDCASTLE_AUTH_GITHUB_CLIENT_SECRET='s3cret'\nSANDCASTLE_STORAGE_POOL='tank'\nSANDCASTLE_CIDR_POOL='10.77.0.0/16'\n"
	host := &poolHostFake{files: map[string]string{
		"sh-infra/sh-auth-app:" + AuthAppEnvPath: authEnv,
		"bk-broker/bk-broker:" + BrokerEnvPath:   "SANDCASTLE_STORAGE_POOL=fast\nSANDCASTLE_CIDR_POOL=10.88.0.0/16\n",
		"df-infra/df-auth-app:" + AuthAppEnvPath: "SANDCASTLE_STORAGE_POOL='default'\nSANDCASTLE_CIDR_POOL='10.248.0.0/16'\n",
	}}
	creator := TenantCreator{Server: host}
	var warnings []string
	warn := func(w string) { warnings = append(warnings, w) }
	if got := creator.InstallPools(context.Background(), "sh", warn); got.StoragePool != "tank" || got.CIDRPool != "10.77.0.0/16" || strings.Contains(got.Source, "s3cret") {
		t.Fatalf("auth-app record = %+v", got)
	}
	if got := creator.InstallPools(context.Background(), "bk", warn); got.StoragePool != "fast" || got.CIDRPool != "10.88.0.0/16" {
		t.Fatalf("broker record = %+v", got)
	}
	if got := creator.InstallPools(context.Background(), "df", warn); got.StoragePool != "" || got.CIDRPool != "10.248.0.0/16" {
		t.Fatalf("default record = %+v", got)
	}
	if got := creator.InstallPools(context.Background(), "none", warn); got != (InstallPools{}) {
		t.Fatalf("no appliance = %+v", got)
	}
	if len(warnings) != 0 {
		t.Fatalf("warnings = %v", warnings)
	}
}

// #227 through the broker: a repeated create keeps the pool the tenant
// records, not the broker's configured one. The host lacks that pool here,
// so the create stops at the check, naming the pool the plan carried.
func TestBrokerCreateKeepsTheRecordedStoragePool(t *testing.T) {
	host := &poolHostFake{pools: map[string]bool{"default": true}}
	admin := config.AdminDefaults()
	admin.IncusProjectPrefix = "sc2"
	adapter := TenantProvisionerAdapter{
		Creator: TenantCreator{Server: host},
		Admin:   admin,
		Tenants: tenant.MemoryStore{Projects: []tenant.IncusProject{{Name: "sc2-thies", Config: map[string]string{
			meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "thies", meta.KeyV2Prefix: "sc2",
			meta.KeyV2CIDR: "10.248.4.0/24", meta.KeyV2Pool: "local",
		}}}},
	}
	_, err := adapter.CreateTenant(context.Background(), projectbroker.TenantRequest{Tenant: "thies", SSHPublicKey: "ssh-ed25519 AAAA x"})
	if err == nil || !strings.Contains(err.Error(), `storage pool "local" not found`) {
		t.Fatalf("err = %v, want the recorded pool local", err)
	}
	if len(host.writes) != 0 {
		t.Fatalf("writes = %v", host.writes)
	}
}
