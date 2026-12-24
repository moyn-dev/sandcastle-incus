package cli

import (
	"encoding/json"
	"io"
	"net/http"
	"net/netip"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// recordHost serves appliance env files ("<project>/<instance>:<path>").
type recordHost struct {
	incusx.TenantCreateServer
	files map[string]string
}

func (h recordHost) UseProject(name string) incusx.TenantResourceServer {
	return recordProject{files: h.files, project: name}
}

type recordProject struct {
	incusx.TenantResourceServer
	files   map[string]string
	project string
}

func (p recordProject) GetInstanceFile(instance, path string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	content, ok := p.files[p.project+"/"+instance+":"+path]
	if !ok {
		return nil, nil, api.StatusErrorf(http.StatusNotFound, "not found")
	}
	return io.NopCloser(strings.NewReader(content)), &incus.InstanceFileResponse{}, nil
}

func poolTestInfra(prefix, tenantName, cidr, pool string) tenant.IncusProject {
	return tenant.IncusProject{Name: prefix + "-" + tenantName, Config: map[string]string{
		meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: tenantName,
		meta.KeyV2Prefix: prefix, meta.KeyV2CIDR: cidr, meta.KeyV2Pool: pool,
	}}
}

type poolTestPlan struct {
	PrivateCIDR string `json:"privateCIDR"`
	StoragePool string `json:"storagePool"`
}

// createPlanForPoolTest runs `sc-adm tenant create <tenant> --dry-run` on a
// host carrying install "sc2" (tenant alice) and the targeted install "sh".
func createPlanForPoolTest(t *testing.T, shProjects []tenant.IncusProject, files map[string]string, adjust func(*commandConfig), args ...string) (poolTestPlan, string, error) {
	t.Helper()
	config := commandConfig{
		tenantStore:   tenant.MemoryStore{Projects: append([]tenant.IncusProject{poolTestInfra("sc2", "alice", "10.248.1.0/24", "default")}, shProjects...)},
		tenantCreator: incusx.TenantCreator{Server: recordHost{files: files}},
	}
	config.adminConfig = testAdminConfig()
	config.adminConfig.IncusProjectPrefix = "sh"
	config.adminConfig.StoragePool, config.adminConfig.StoragePoolSet = "default", false
	config.adminConfig.CIDRPool, config.adminConfig.CIDRPoolSet = "10.248.0.0/16", false
	if adjust != nil {
		adjust(&config)
	}
	stdout, stderr, err := executeAdminForTestWithConfigAndStderr(t, config, append([]string{"--output", "json", "tenant", "create"}, append(args, "--ssh-key", "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOjhuzppHPlAkHZVTQuvc12y08BCuwm2UMb/o3EE3vdO x", "--dry-run")...)...)
	if err != nil {
		return poolTestPlan{}, stderr, err
	}
	var plan poolTestPlan
	if jerr := json.Unmarshal([]byte(stdout), &plan); jerr != nil {
		t.Fatalf("decode plan: %v\n%s", jerr, stdout)
	}
	return plan, stderr, nil
}

func inPool(t *testing.T, cidr, pool string) bool {
	t.Helper()
	c, err := netip.ParsePrefix(cidr)
	if err != nil {
		t.Fatalf("parse %q: %v", cidr, err)
	}
	return netip.MustParsePrefix(pool).Contains(c.Addr())
}

// #316: the first tenant of a second install takes that install's pools from
// its record (the Auth App's environment), never the first install's.
func TestFirstTenantOfASecondInstallTakesItsOwnPools(t *testing.T) {
	files := map[string]string{"sh-infra/sh-auth-app:" + incusx.AuthAppEnvPath: "SANDCASTLE_STORAGE_POOL='tank'\nSANDCASTLE_CIDR_POOL='10.77.0.0/16'\n"}
	plan, stderr, err := createPlanForPoolTest(t, nil, files, nil, "bob")
	if err != nil {
		t.Fatal(err)
	}
	if !inPool(t, plan.PrivateCIDR, "10.77.0.0/16") || plan.StoragePool != "tank" {
		t.Fatalf("plan = %+v", plan)
	}
	if !strings.Contains(stderr, "CIDR pool: 10.77.0.0/16 (from sh-auth-app:") || !strings.Contains(stderr, "Storage pool: tank (from sh-auth-app:") {
		t.Fatalf("stderr = %q", stderr)
	}
}

// Without a record, the install's own tenants suggest the pools; the other
// install's networks stay occupied and never suggest one.
func TestSecondInstallWithoutRecordFollowsItsTenants(t *testing.T) {
	sh := []tenant.IncusProject{poolTestInfra("sh", "carol", "10.77.1.0/24", "tank")}
	plan, _, err := createPlanForPoolTest(t, sh, nil, nil, "bob")
	if err != nil {
		t.Fatal(err)
	}
	if !inPool(t, plan.PrivateCIDR, "10.77.0.0/16") || plan.PrivateCIDR == "10.77.1.0/24" || plan.StoragePool != "tank" {
		t.Fatalf("plan = %+v", plan)
	}
}

// No /24 of another install is handed out, even when the pools overlap.
func TestNoSubnetOfAnotherInstallIsAllocated(t *testing.T) {
	plan, _, err := createPlanForPoolTest(t, nil, nil, nil, "bob", "--cidr-pool", "10.248.1.0/23")
	if err != nil {
		t.Fatal(err)
	}
	if plan.PrivateCIDR == "10.248.1.0/24" {
		t.Fatalf("allocated the other install's /24: %+v", plan)
	}
}

// A flag or the environment still wins over the install's record.
func TestStoragePoolFlagAndEnvironmentWinOverTheRecord(t *testing.T) {
	files := map[string]string{"sh-infra/sh-auth-app:" + incusx.AuthAppEnvPath: "SANDCASTLE_STORAGE_POOL='tank'\n"}
	plan, _, err := createPlanForPoolTest(t, nil, files, nil, "bob", "--storage-pool", "fast")
	if err != nil || plan.StoragePool != "fast" {
		t.Fatalf("flag: %+v, %v", plan, err)
	}
	plan, _, err = createPlanForPoolTest(t, nil, files, func(c *commandConfig) {
		c.adminConfig.StoragePool, c.adminConfig.StoragePoolSet = "ssd", true
	}, "bob")
	if err != nil || plan.StoragePool != "ssd" {
		t.Fatalf("environment: %+v, %v", plan, err)
	}
}

// #227: a repeated create of an existing tenant keeps its recorded pool, and
// a different explicit pool is refused before anything is planned.
func TestRepeatedCreateKeepsTheTenantsPool(t *testing.T) {
	sh := []tenant.IncusProject{poolTestInfra("sh", "thies", "10.77.4.0/24", "local")}
	plan, stderr, err := createPlanForPoolTest(t, sh, nil, nil, "thies")
	if err != nil || plan.StoragePool != "local" || plan.PrivateCIDR != "10.77.4.0/24" {
		t.Fatalf("plan = %+v, err = %v", plan, err)
	}
	if !strings.Contains(stderr, "Storage pool: local (from tenant thies)") {
		t.Fatalf("stderr = %q", stderr)
	}
	_, _, err = createPlanForPoolTest(t, sh, nil, nil, "thies", "--storage-pool", "default")
	if err == nil || !strings.Contains(err.Error(), `"local"`) || !strings.Contains(err.Error(), `"default"`) {
		t.Fatalf("err = %v", err)
	}
}

// An existing tenant outside the range its install records still converges:
// installs set up without --cidr-pool record 10.248.0.0/16 while this command
// used to give admin-created tenants 10.249.0.0/16.
func TestRepeatedCreateKeepsATenantOutsideTheRecordedRange(t *testing.T) {
	files := map[string]string{"sh-infra/sh-auth-app:" + incusx.AuthAppEnvPath: "SANDCASTLE_CIDR_POOL='10.248.0.0/16'\n"}
	sh := []tenant.IncusProject{poolTestInfra("sh", "thies", "10.249.4.0/24", "local")}
	plan, stderr, err := createPlanForPoolTest(t, sh, files, nil, "thies")
	if err != nil || plan.PrivateCIDR != "10.249.4.0/24" {
		t.Fatalf("plan = %+v, err = %v", plan, err)
	}
	if !strings.Contains(stderr, "CIDR pool: 10.249.0.0/16 (from tenant thies)") {
		t.Fatalf("stderr = %q", stderr)
	}
	// A pool the operator names is still enforced.
	if _, _, err := createPlanForPoolTest(t, sh, files, nil, "thies", "--cidr-pool", "10.248.0.0/16"); err == nil || !strings.Contains(err.Error(), "outside the tenant CIDR pool") {
		t.Fatalf("explicit pool: err = %v", err)
	}
}
