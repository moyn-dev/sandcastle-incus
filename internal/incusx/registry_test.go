package incusx

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"
	"golang.org/x/crypto/bcrypt"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

func registryTestRequest() RegistryDeployRequest {
	return RegistryDeployRequest{InstallPrefix: "sc2", Tenant: "acme", Hostname: "Registry.Example.COM.", PushPassword: "s3cret"}
}

func TestPlanRegistryDefaultsToTheServicesProject(t *testing.T) {
	plan, err := planRegistry(newFakeKitchenHost(), registryTestRequest())
	if err != nil {
		t.Fatal(err)
	}
	if plan.ServicesIncusProject != "sc2-acme-services" || plan.Machine != "registry" || plan.Hostname != "registry.example.com" ||
		plan.Volume != "sandcastle-registry-registry" || plan.InfraProject != "sc2-acme" || plan.Existing != nil {
		t.Fatalf("plan = %+v", plan)
	}
}

func TestPlanRegistryRefusesBadInput(t *testing.T) {
	for name, change := range map[string]func(*RegistryDeployRequest){
		"no tenant":        func(r *RegistryDeployRequest) { r.Tenant = "" },
		"no hostname":      func(r *RegistryDeployRequest) { r.Hostname = "" },
		"single label":     func(r *RegistryDeployRequest) { r.Hostname = "registry" },
		"injected":         func(r *RegistryDeployRequest) { r.Hostname = "registry.example.com\n" + `"x": 1` },
		"bad machine":      func(r *RegistryDeployRequest) { r.Machine = "Bad_Name" },
		"no push password": func(r *RegistryDeployRequest) { r.PushPassword = " " },
	} {
		req := registryTestRequest()
		change(&req)
		if _, err := planRegistry(newFakeKitchenHost(), req); err == nil {
			t.Errorf("%s: the deploy must be refused", name)
		}
	}
}

// An install has one registry: a second tenant of the same install is
// refused, a tenant of another install on the same remote is not, and the
// tenant that has it may converge it but not move it.
func TestPlanRegistryKeepsOneRegistryPerInstall(t *testing.T) {
	host := newFakeKitchenHost()
	other := map[string]string{meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "beta", keyV2Prefix: "sc2",
		meta.KeyV2Registry: `{"project":"services","machine":"registry","hostname":"r.example.com","volume":"sandcastle-registry-registry","pool":"default"}`}
	host.projects["sc2-beta"] = &api.Project{Name: "sc2-beta", ProjectPut: api.ProjectPut{Config: other}}
	_, err := planRegistry(host, registryTestRequest())
	if err == nil || !strings.Contains(err.Error(), "in tenant beta") {
		t.Fatalf("a second registry on the install must be refused, got %v", err)
	}

	other[keyV2Prefix] = "sc3"
	if _, err := planRegistry(host, registryTestRequest()); err != nil {
		t.Fatalf("another install's registry must not count: %v", err)
	}

	host.projects["sc2-acme"].Config[meta.KeyV2Registry] = `{"project":"services","machine":"registry","hostname":"registry.example.com","volume":"sandcastle-registry-registry","pool":"default"}`
	plan, err := planRegistry(host, registryTestRequest())
	if err != nil || plan.Existing == nil {
		t.Fatalf("the tenant's own registry converges: %+v, %v", plan, err)
	}
	moved := registryTestRequest()
	moved.Machine = "registry2"
	if _, err := planRegistry(host, moved); err == nil || !strings.Contains(err.Error(), "already runs") {
		t.Fatalf("moving the registry to another Machine must be refused, got %v", err)
	}
}

func TestRegistryRecordRoundTrips(t *testing.T) {
	host := newFakeKitchenHost()
	creator := TenantCreator{Server: host}
	record := RegistryRecord{Project: "services", Machine: "registry", Hostname: "registry.example.com", Volume: "sandcastle-registry-registry", Pool: "default"}
	if err := creator.storeRegistryRecord(host, "sc2", "acme", &record); err != nil {
		t.Fatal(err)
	}
	if host.projects["sc2-acme"].Config[meta.KeyV2Kitchen] == "" {
		t.Fatal("storing the registry record dropped the Kitchen record")
	}
	refs, err := registryRefs(host)
	if err != nil || len(refs) != 1 || refs[0].Record != record || refs[0].IncusProject != "sc2-acme-services" || refs[0].Prefix != "sc2" {
		t.Fatalf("refs = %+v, %v", refs, err)
	}
	if err := creator.storeRegistryRecord(host, "sc2", "acme", nil); err != nil {
		t.Fatal(err)
	}
	if _, ok := host.projects["sc2-acme"].Config[meta.KeyV2Registry]; ok {
		t.Fatal("the record was not removed")
	}
	host.projects["sc2-acme"].Config[meta.KeyV2Registry] = `{"project":"services"}`
	if _, err := registryRefs(host); err == nil {
		t.Fatal("an unusable record must fail the listing, so no second registry is made beside it")
	}
}

// zot lets anyone who reaches it read, lets the push account read and
// create, and nothing may update or delete: a pushed tag stays on its
// manifest.
func TestRegistryZotConfigGrantsAnonymousReadAndPushWithoutUpdate(t *testing.T) {
	var config struct {
		Storage struct {
			RootDirectory string `json:"rootDirectory"`
		} `json:"storage"`
		HTTP struct {
			Address       string   `json:"address"`
			Port          string   `json:"port"`
			Compat        []string `json:"compat"`
			AccessControl struct {
				Repositories map[string]struct {
					AnonymousPolicy []string `json:"anonymousPolicy"`
					DefaultPolicy   []string `json:"defaultPolicy"`
					Policies        []struct {
						Users   []string `json:"users"`
						Actions []string `json:"actions"`
					} `json:"policies"`
				} `json:"repositories"`
			} `json:"accessControl"`
		} `json:"http"`
	}
	if err := json.Unmarshal([]byte(registryZotConfig()), &config); err != nil {
		t.Fatal(err)
	}
	if config.HTTP.Address != "127.0.0.1" || config.HTTP.Port != "5000" {
		t.Fatalf("zot must listen on the loopback only, got %s:%s", config.HTTP.Address, config.HTTP.Port)
	}
	if strings.Join(config.HTTP.Compat, ",") != "docker2s2" {
		t.Fatalf("zot must accept Docker v2 schema 2 manifests, compat = %v", config.HTTP.Compat)
	}
	if !strings.HasPrefix(config.Storage.RootDirectory, RegistryDataDir+"/") {
		t.Fatalf("zot's storage %s is not on the data volume", config.Storage.RootDirectory)
	}
	all, ok := config.HTTP.AccessControl.Repositories["**"]
	if !ok || len(config.HTTP.AccessControl.Repositories) != 1 {
		t.Fatalf("repositories = %+v", config.HTTP.AccessControl.Repositories)
	}
	if strings.Join(all.AnonymousPolicy, ",") != "read" || len(all.DefaultPolicy) != 0 {
		t.Fatalf("anonymous %v, default %v", all.AnonymousPolicy, all.DefaultPolicy)
	}
	if len(all.Policies) != 1 || strings.Join(all.Policies[0].Users, ",") != RegistryPushUser || strings.Join(all.Policies[0].Actions, ",") != "read,create" {
		t.Fatalf("policies = %+v", all.Policies)
	}
}

func TestRegistryHtpasswdKeepsAMatchingHash(t *testing.T) {
	first, err := registryHtpasswd("", "s3cret")
	if err != nil {
		t.Fatal(err)
	}
	user, hash, _ := strings.Cut(strings.TrimSpace(first), ":")
	if user != RegistryPushUser || bcrypt.CompareHashAndPassword([]byte(hash), []byte("s3cret")) != nil || strings.Contains(first, "s3cret") {
		t.Fatalf("htpasswd = %q", first)
	}
	if again, _ := registryHtpasswd(first, "s3cret"); again != first {
		t.Fatal("a converge must keep the hash that matches, so it writes nothing")
	}
	if rotated, _ := registryHtpasswd(first, "other"); rotated == first {
		t.Fatal("a new password must get a new hash")
	}
}

func TestEnsureRegistryVolumeAdoptsOnlyItsOwn(t *testing.T) {
	host := newFakeKitchenHost()
	plan, err := planRegistry(host, registryTestRequest())
	if err != nil {
		t.Fatal(err)
	}
	created, err := ensureRegistryVolume(host.machine, "default", plan)
	if err != nil || !created {
		t.Fatalf("created = %v, %v", created, err)
	}
	volume, _, _ := host.machine.GetStoragePoolVolume("default", "custom", plan.Volume)
	if volume.Config[meta.KeyRegistryData] != "sc2-acme" {
		t.Fatalf("the volume is not marked: %+v", volume.Config)
	}
	if created, err = ensureRegistryVolume(host.machine, "default", plan); err != nil || created {
		t.Fatalf("a deploy after a destroy adopts the volume it left: %v, %v", created, err)
	}
	foreign := plan
	foreign.InfraProject = "sc2-other"
	if _, err := ensureRegistryVolume(host.machine, "default", foreign); err == nil {
		t.Fatal("a volume another tenant's registry marked must be refused")
	}
}

func TestRegistryUnitRunsZotUnprivileged(t *testing.T) {
	unit := registryUnit()
	for _, want := range []string{"User=zot\n", "ExecStart=/usr/local/bin/zot serve /etc/sandcastle-registry/config.json\n", "ReadWritePaths=/var/lib/sandcastle-registry/zot\n", "RequiresMountsFor=/var/lib/sandcastle-registry\n"} {
		if !strings.Contains(unit, want) {
			t.Errorf("unit lacks %q:\n%s", want, unit)
		}
	}
}

// The probes run as `bash -c '<probe>'`, so a single quote inside one ends
// the argument early and the probe prints nothing.
func TestRegistryProbesQuoteForBash(t *testing.T) {
	for name, script := range map[string]string{"health": registryHealthScript(1), "catalog": registryCatalogScript()} {
		_, rest, ok := strings.Cut(script, "bash -c '")
		if !ok {
			t.Fatalf("%s: no bash -c: %s", name, script)
		}
		probe, _, ok := strings.Cut(rest, "'")
		if !ok || !strings.Contains(probe, "/dev/tcp/127.0.0.1/5000") || !strings.HasSuffix(probe, "<&3") {
			t.Errorf("%s: the probe is cut short by a quote: %q", name, probe)
		}
	}
}
