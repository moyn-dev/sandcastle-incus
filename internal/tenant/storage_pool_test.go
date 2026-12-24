package tenant

import (
	"context"
	"slices"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

// #227: a repeated create keeps the pool the tenant records, whatever the
// admin's pool says, and refuses a different explicit one.
func TestPlanCreateV2KeepsTheRecordedStoragePool(t *testing.T) {
	admin := v2TestAdmin() // StoragePool "default"
	plan, err := PlanCreateV2(admin, CreateRequest{Reference: "thies", SSHPublicKey: "ssh-ed25519 AAAA x", ExistingStoragePool: "local"})
	if err != nil || plan.StoragePool != "local" {
		t.Fatalf("plan.StoragePool = %q, err = %v; want the recorded local", plan.StoragePool, err)
	}
	plan, err = PlanCreateV2(admin, CreateRequest{Reference: "thies", SSHPublicKey: "ssh-ed25519 AAAA x", ExistingStoragePool: "local", StoragePool: "local", StoragePoolSource: "--storage-pool"})
	if err != nil || plan.StoragePool != "local" {
		t.Fatalf("the same explicit pool: %q, %v", plan.StoragePool, err)
	}
	_, err = PlanCreateV2(admin, CreateRequest{Reference: "thies", SSHPublicKey: "ssh-ed25519 AAAA x", ExistingStoragePool: "local", StoragePool: "fast", StoragePoolSource: "SANDCASTLE_STORAGE_POOL"})
	if err == nil || !strings.Contains(err.Error(), `"local"`) || !strings.Contains(err.Error(), `"fast"`) || !strings.Contains(err.Error(), "SANDCASTLE_STORAGE_POOL") {
		t.Fatalf("a different explicit pool must be refused naming both: %v", err)
	}
	plan, err = PlanCreateV2(admin, CreateRequest{Reference: "fresh", SSHPublicKey: "ssh-ed25519 AAAA x", StoragePool: "fast"})
	if err != nil || plan.StoragePool != "fast" {
		t.Fatalf("a new tenant takes the requested pool: %q, %v", plan.StoragePool, err)
	}
	plan, err = PlanCreateV2(admin, CreateRequest{Reference: "fresh", SSHPublicKey: "ssh-ed25519 AAAA x"})
	if err != nil || plan.StoragePool != "default" {
		t.Fatalf("a new tenant without a request takes the admin's pool: %q, %v", plan.StoragePool, err)
	}
}

// #316: the reuse inputs say what this install's tenants use, apart from
// other installs on the host; every install's networks stay occupied.
func TestProvisionReuseInputsSeparatesThisInstall(t *testing.T) {
	infra := func(prefix, tenantName, cidr, pool string) IncusProject {
		return IncusProject{Name: prefix + "-" + tenantName, Config: map[string]string{
			meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: tenantName,
			meta.KeyV2Prefix: prefix, meta.KeyV2CIDR: cidr, meta.KeyV2Pool: pool,
		}}
	}
	store := MemoryStore{Projects: []IncusProject{
		infra("sc2", "alice", "10.248.1.0/24", "default"),
		infra("sh", "bob", "10.77.1.0/24", "tank"),
		infra("sh", "carol", "10.77.2.0/24", "tank"),
	}}
	reuse, err := ProvisionReuseInputs(context.Background(), store, "sh", "bob")
	if err != nil {
		t.Fatal(err)
	}
	if reuse.StoragePool != "tank" {
		t.Fatalf("StoragePool = %q", reuse.StoragePool)
	}
	slices.Sort(reuse.InstallCIDRs)
	if !slices.Equal(reuse.InstallCIDRs, []string{"10.77.1.0/24", "10.77.2.0/24"}) || !slices.Equal(reuse.InstallStoragePools, []string{"tank", "tank"}) {
		t.Fatalf("install CIDRs = %v pools = %v", reuse.InstallCIDRs, reuse.InstallStoragePools)
	}
	if !slices.Contains(reuse.OccupiedCIDRs, "10.248.1.0/24") {
		t.Fatalf("another install's /24 must stay occupied: %v", reuse.OccupiedCIDRs)
	}
}
