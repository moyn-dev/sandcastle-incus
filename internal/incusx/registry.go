package incusx

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"sort"
	"strings"

	"github.com/lxc/incus/v6/shared/api"
	"golang.org/x/crypto/bcrypt"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
)

// The install's OCI registry (ADR-0041) is zot on an ordinary Machine of a
// Shared Tenant's services project, like the Kitchen. The tenant sidecar ends
// TLS for its hostname and passes requests to zot on the Machine's loopback.
const (
	RegistryDefaultServicesProject = KitchenDefaultServicesProject
	RegistryDefaultMachine         = "registry"
	RegistryDefaultMachineImage    = KitchenDefaultMachineImage

	// RegistryPort is where zot listens, on the Machine's loopback only. The
	// Machine's forwarder takes the sidecar's requests to it.
	RegistryPort = 5000
	// RegistryPushUser is the one account that may push. Its password stays
	// with the operator; the Machine holds only its bcrypt hash.
	RegistryPushUser = "sandcastle-push"

	RegistryBinaryPath   = "/usr/local/bin/zot"
	RegistryConfigDir    = "/etc/sandcastle-registry"
	RegistryConfigPath   = RegistryConfigDir + "/config.json"
	RegistryHtpasswdPath = RegistryConfigDir + "/htpasswd"
	// RegistryDataDir is where the data volume is mounted. zot's storage
	// lives under it, so a new Machine on the same volume serves the same
	// images.
	RegistryDataDir    = "/var/lib/sandcastle-registry"
	RegistryStorageDir = RegistryDataDir + "/zot"
	RegistryUnit       = "sandcastle-registry.service"
	// RegistryDataDevice is the disk device that attaches the data volume.
	RegistryDataDevice = "registry-data"
	RegistryUser       = "zot"

	registryRestartPendingPath = RegistryConfigDir + "/restart-pending"
)

// RegistryRecord is what makes a Machine the install's registry. Like the
// Kitchen record it lives on the tenant's infra project, which no restricted
// certificate can edit.
type RegistryRecord struct {
	Project  string `json:"project"`
	Machine  string `json:"machine"`
	Hostname string `json:"hostname"`
	// Volume is the custom volume of the services project that holds the
	// images. It outlives the Machine.
	Volume string `json:"volume"`
	Pool   string `json:"pool"`
}

// RegistryVolumeName is the data volume of a registry Machine.
func RegistryVolumeName(machine string) string { return "sandcastle-registry-" + machine }

func registryRecordFromConfig(config map[string]string) (*RegistryRecord, error) {
	raw := strings.TrimSpace(config[meta.KeyV2Registry])
	if raw == "" {
		return nil, nil
	}
	var record RegistryRecord
	if err := json.Unmarshal([]byte(raw), &record); err != nil {
		return nil, fmt.Errorf("the registry record %s is not readable: %w", meta.KeyV2Registry, err)
	}
	if record.Project == "" || record.Machine == "" || record.Volume == "" {
		return nil, fmt.Errorf("the registry record %s names no project, machine or volume", meta.KeyV2Registry)
	}
	return &record, nil
}

// RegistryRef is the registry of one tenant, resolved from its record.
type RegistryRef struct {
	Prefix       string         `json:"prefix"`
	Tenant       string         `json:"tenant"`
	InfraProject string         `json:"infraProject"`
	IncusProject string         `json:"incusProject"`
	Record       RegistryRecord `json:"record"`
}

// registryRefs lists every registry record of this Incus remote, sorted by
// install and tenant. An unreadable record fails the listing: it may be the
// install's registry, and a deploy must not make a second one beside it.
func registryRefs(server TenantCreateServer) ([]RegistryRef, error) {
	lister, ok := server.(kitchenProjectLister)
	if !ok {
		return nil, nil
	}
	projects, err := lister.GetProjects()
	if err != nil {
		return nil, fmt.Errorf("list projects: %w", err)
	}
	var refs []RegistryRef
	for _, project := range projects {
		if !meta.IsManaged(project.Config) || project.Config[meta.KeyKind] != meta.KindInfra {
			continue
		}
		record, err := registryRecordFromConfig(project.Config)
		if err != nil {
			return nil, fmt.Errorf("project %s: %w", project.Name, err)
		}
		if record == nil {
			continue
		}
		tenantName := project.Config[meta.KeyTenant]
		prefix := firstNonEmpty(project.Config[keyV2Prefix], strings.TrimSuffix(project.Name, "-"+tenantName))
		incusProject, err := naming.V2ProjectName(prefix, tenantName, record.Project)
		if err != nil {
			return nil, err
		}
		refs = append(refs, RegistryRef{Prefix: prefix, Tenant: tenantName, InfraProject: project.Name, IncusProject: incusProject, Record: *record})
	}
	sort.Slice(refs, func(i, j int) bool {
		if refs[i].Prefix != refs[j].Prefix {
			return refs[i].Prefix < refs[j].Prefix
		}
		return refs[i].Tenant < refs[j].Tenant
	})
	return refs, nil
}

// ListRegistries lists the registries of this Incus remote, one per install
// at most.
func (c TenantCreator) ListRegistries() ([]RegistryRef, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	return registryRefs(server)
}

// RegistryDeployRequest is what `sc-adm registry deploy` asks for.
type RegistryDeployRequest struct {
	InstallPrefix   string
	Tenant          string
	ServicesProject string
	Machine         string
	MachineImage    string
	Hostname        string
	// PushPassword is the operator's push credential. Only its bcrypt hash
	// reaches the Machine.
	PushPassword string
	// Zot answers zot's binary for the Machine's architecture. It is asked
	// once the Machine exists. ZotVersion names its release.
	Zot        func(arch string) ([]byte, error)
	ZotVersion string
}

type RegistryDeployResult struct {
	Tenant       string `json:"tenant"`
	Project      string `json:"project"`
	IncusProject string `json:"incusProject"`
	Machine      string `json:"machine"`
	Hostname     string `json:"hostname"`
	// Address is what an image reference starts with:
	// <address>/sandcastle/kitchen-base:<version>.
	Address      string   `json:"address"`
	Volume       string   `json:"volume"`
	Architecture string   `json:"architecture"`
	ZotVersion   string   `json:"zotVersion"`
	Changed      []string `json:"changed,omitempty"`
}

// registryPlan is everything a deploy derives before it touches Incus.
type registryPlan struct {
	Prefix               string
	Tenant               string
	InfraProject         string
	ServicesProject      string
	ServicesIncusProject string
	Machine              string
	MachineImage         string
	Hostname             string
	Volume               string
	Existing             *RegistryRecord
}

// planRegistry checks the request against the install: a tenant holds the
// registry, the install has at most one, and a converge keeps its Machine.
func planRegistry(server TenantCreateServer, req RegistryDeployRequest) (registryPlan, error) {
	plan := registryPlan{
		Prefix:          normalizeInstallPrefix(req.InstallPrefix),
		Tenant:          strings.ToLower(strings.TrimSpace(req.Tenant)),
		ServicesProject: orDefaultStr(strings.TrimSpace(req.ServicesProject), RegistryDefaultServicesProject),
		Machine:         orDefaultStr(strings.TrimSpace(req.Machine), RegistryDefaultMachine),
		MachineImage:    orDefaultStr(strings.TrimSpace(req.MachineImage), RegistryDefaultMachineImage),
		Hostname:        strings.ToLower(strings.TrimSuffix(strings.TrimSpace(req.Hostname), ".")),
	}
	if plan.Tenant == "" {
		return registryPlan{}, fmt.Errorf("the Shared Tenant is required")
	}
	if !isValidDNSName(plan.Hostname) || !strings.Contains(plan.Hostname, ".") {
		return registryPlan{}, fmt.Errorf("the registry's hostname %q is not a DNS name", req.Hostname)
	}
	if err := naming.ValidateMachineName(plan.Machine); err != nil {
		return registryPlan{}, err
	}
	if err := naming.ValidateNewProjectName(plan.ServicesProject); err != nil {
		return registryPlan{}, err
	}
	if strings.TrimSpace(req.PushPassword) == "" {
		return registryPlan{}, fmt.Errorf("the push credential is required")
	}
	infraProject, infra, _, err := tenantV2Infra(server, plan.Prefix, plan.Tenant)
	if err != nil {
		return registryPlan{}, fmt.Errorf("Shared Tenant %q: %w", plan.Tenant, err)
	}
	plan.InfraProject = infraProject
	if prefix := strings.TrimSpace(infra.Config[keyV2Prefix]); prefix != "" {
		plan.Prefix = prefix
	}
	if plan.Existing, err = registryRecordFromConfig(infra.Config); err != nil {
		return registryPlan{}, fmt.Errorf("Shared Tenant %q: %w", plan.Tenant, err)
	}
	if existing := plan.Existing; existing != nil && (existing.Project != plan.ServicesProject || existing.Machine != plan.Machine) {
		return registryPlan{}, fmt.Errorf("tenant %s already runs the install's registry on %s/%s; deploy it there again, or run `sc-adm registry destroy` first",
			plan.Tenant, existing.Project, existing.Machine)
	}
	refs, err := registryRefs(server)
	if err != nil {
		return registryPlan{}, err
	}
	for _, ref := range refs {
		if ref.Prefix == plan.Prefix && ref.Tenant != plan.Tenant {
			return registryPlan{}, fmt.Errorf("this install has its registry already, in tenant %s (%s/%s); an install has one registry",
				ref.Tenant, ref.IncusProject, ref.Record.Machine)
		}
	}
	if plan.ServicesIncusProject, err = naming.V2ProjectName(plan.Prefix, plan.Tenant, plan.ServicesProject); err != nil {
		return registryPlan{}, err
	}
	plan.Volume = RegistryVolumeName(plan.Machine)
	return plan, nil
}

// registryZotConfig is zot's configuration. Anonymous clients may read every
// repository: only the tailnet and the tenant's Machines reach the registry.
// The push account may read and create. It may not update, so a tag that
// names a manifest is never moved to another, and it may not delete. Docker
// v2 schema 2 manifests are accepted beside OCI ones.
func registryZotConfig() string {
	config := map[string]any{
		"distSpecVersion": "1.1.1",
		"storage": map[string]any{
			"rootDirectory": RegistryStorageDir,
			"dedupe":        true,
			"gc":            true,
		},
		"http": map[string]any{
			"address": "127.0.0.1",
			"port":    fmt.Sprint(RegistryPort),
			"realm":   "sandcastle",
			// Docker's classic image store pushes Docker v2 schema 2
			// manifests, which zot refuses as MANIFEST_INVALID without this.
			"compat": []string{"docker2s2"},
			"auth": map[string]any{
				"htpasswd":  map[string]any{"path": RegistryHtpasswdPath},
				"failDelay": 1,
			},
			"accessControl": map[string]any{
				"repositories": map[string]any{
					"**": map[string]any{
						"anonymousPolicy": []string{"read"},
						"policies": []map[string]any{
							{"users": []string{RegistryPushUser}, "actions": []string{"read", "create"}},
						},
						"defaultPolicy": []string{},
					},
				},
			},
		},
		"log": map[string]any{"level": "info"},
	}
	encoded, _ := json.MarshalIndent(config, "", "  ")
	return string(encoded) + "\n"
}

// registryHtpasswd is the htpasswd file for password. A file on the Machine
// whose hash still matches is kept as it is, so a converge writes nothing.
func registryHtpasswd(current, password string) (string, error) {
	for _, line := range strings.Split(current, "\n") {
		user, hash, ok := strings.Cut(strings.TrimSpace(line), ":")
		if ok && user == RegistryPushUser && bcrypt.CompareHashAndPassword([]byte(hash), []byte(password)) == nil {
			return RegistryPushUser + ":" + hash + "\n", nil
		}
	}
	hash, err := bcrypt.GenerateFromPassword([]byte(password), bcrypt.DefaultCost)
	if err != nil {
		return "", err
	}
	return RegistryPushUser + ":" + string(hash) + "\n", nil
}

func registryUnit() string {
	return "[Unit]\n" +
		"Description=Sandcastle OCI registry (zot)\n" +
		"After=network-online.target\n" +
		"Wants=network-online.target\n" +
		"RequiresMountsFor=" + RegistryDataDir + "\n\n" +
		"[Service]\n" +
		"User=" + RegistryUser + "\n" +
		"Group=" + RegistryUser + "\n" +
		"ExecStart=" + RegistryBinaryPath + " serve " + RegistryConfigPath + "\n" +
		"Restart=always\n" +
		"RestartSec=2\n" +
		"NoNewPrivileges=true\n" +
		"ProtectSystem=strict\n" +
		"ReadWritePaths=" + RegistryStorageDir + "\n" +
		"LimitNOFILE=65536\n\n" +
		"[Install]\n" +
		"WantedBy=multi-user.target\n"
}

func registrySetupScript() string {
	return strings.Join([]string{
		"set -eu",
		`i=0; while [ $i -lt 120 ]; do case "$(systemctl is-system-running 2>/dev/null)" in running|degraded) break;; esac; i=$((i+1)); sleep 1; done`,
		"if command -v cloud-init >/dev/null 2>&1; then cloud-init status --wait >/dev/null 2>&1 || true; fi",
		"id " + RegistryUser + " >/dev/null 2>&1 || useradd --system --no-create-home --home-dir " + RegistryDataDir + " --shell /usr/sbin/nologin " + RegistryUser,
		"install -d -m 0755 " + RegistryConfigDir,
		"install -d -m 0750 -o " + RegistryUser + " -g " + RegistryUser + " " + RegistryStorageDir,
	}, "\n")
}

func registryFiles(zot []byte, htpasswd string) []kitchenFile {
	return []kitchenFile{
		{applianceFile{RegistryBinaryPath, zot, 0o755}, true},
		{applianceFile{RegistryConfigPath, []byte(registryZotConfig()), 0o644}, true},
		{applianceFile{RegistryHtpasswdPath, []byte(htpasswd), 0o640}, true},
		{applianceFile{"/etc/systemd/system/" + RegistryUnit, []byte(registryUnit()), 0o644}, true},
	}
}

// registryHealthScript asks zot's /v2/ on the loopback listener, which an
// anonymous reader may, and prints the status code.
func registryHealthScript(attempts int) string {
	probe := fmt.Sprintf(`exec 3<>/dev/tcp/127.0.0.1/%d && printf "GET /v2/ HTTP/1.0\r\nHost: localhost\r\n\r\n" >&3 && head -n 1 <&3`, RegistryPort)
	return strings.Join([]string{
		"i=0",
		fmt.Sprintf("while [ $i -lt %d ]; do", attempts),
		"  out=$(bash -c '" + probe + "' 2>/dev/null || true)",
		`  case "$out" in *' 200 '*) echo "zot answers /v2/"; exit 0;; esac`,
		"  i=$((i+1)); sleep 1",
		"done",
		`echo "zot did not answer /v2/ on 127.0.0.1:` + fmt.Sprint(RegistryPort) + `" >&2`,
		"exit 1",
	}, "\n")
}

// registryCatalogScript prints the body of zot's /v2/_catalog, which an
// anonymous reader may list: the last line of an HTTP/1.0 answer.
func registryCatalogScript() string {
	probe := fmt.Sprintf(`exec 3<>/dev/tcp/127.0.0.1/%d && printf "GET /v2/_catalog HTTP/1.0\r\nHost: localhost\r\n\r\n" >&3 && tail -n 1 <&3`, RegistryPort)
	return "bash -c '" + probe + "' 2>/dev/null || true"
}

// ensureRegistryVolume creates the data volume, or adopts the one an earlier
// registry of this tenant left. A volume of that name without the tenant's
// marker is someone else's data and is refused.
func ensureRegistryVolume(server TenantResourceServer, pool string, plan registryPlan) (created bool, err error) {
	existing, err := getOrCreateV2Volume(server, pool, plan.Volume, "Sandcastle OCI registry storage (ADR-0041)",
		map[string]string{meta.KeyRegistryData: plan.InfraProject})
	if err != nil {
		return false, fmt.Errorf("create the registry's volume %s: %w", plan.Volume, err)
	}
	if existing == nil {
		return true, nil
	}
	if existing.Config[meta.KeyRegistryData] != plan.InfraProject {
		return false, fmt.Errorf("custom volume %s in %s is not the registry storage of tenant %s (no %s=%s): rename it, or deploy with another --machine",
			plan.Volume, plan.ServicesIncusProject, plan.Tenant, meta.KeyRegistryData, plan.InfraProject)
	}
	return false, nil
}

// attachRegistryVolume adds the data volume to the Machine at RegistryDataDir
// and reports whether it had to.
func attachRegistryVolume(server TenantResourceServer, machine, pool, volume string) (bool, error) {
	want := map[string]string{"type": "disk", "pool": pool, "source": volume, "path": RegistryDataDir}
	inst, etag, err := server.GetInstance(machine)
	if err != nil {
		return false, fmt.Errorf("read machine %s: %w", machine, err)
	}
	if device, ok := inst.Devices[RegistryDataDevice]; ok {
		if device["pool"] == pool && device["source"] == volume && device["path"] == RegistryDataDir {
			return false, nil
		}
		return false, fmt.Errorf("machine %s has a device %s that is not the registry's volume %s", machine, RegistryDataDevice, volume)
	}
	put := inst.Writable()
	if put.Devices == nil {
		put.Devices = map[string]map[string]string{}
	}
	put.Devices[RegistryDataDevice] = want
	op, err := server.UpdateInstance(machine, put, etag)
	if err != nil {
		return false, fmt.Errorf("attach the registry's volume to %s: %w", machine, err)
	}
	if err := op.Wait(); err != nil {
		return false, fmt.Errorf("attach the registry's volume to %s: %w", machine, err)
	}
	return true, nil
}

func (c TenantCreator) storeRegistryRecord(server TenantCreateServer, prefix, tenantName string, record *RegistryRecord) error {
	infraProject, infra, etag, err := tenantV2Infra(server, prefix, tenantName)
	if err != nil {
		return err
	}
	config := map[string]string{}
	for key, value := range infra.Config {
		config[key] = value
	}
	if record == nil {
		delete(config, meta.KeyV2Registry)
	} else {
		encoded, err := json.Marshal(record)
		if err != nil {
			return err
		}
		config[meta.KeyV2Registry] = string(encoded)
	}
	if config[meta.KeyV2Registry] == infra.Config[meta.KeyV2Registry] {
		return nil
	}
	c.log("update " + meta.KeyV2Registry + " on " + infraProject)
	if err := server.UpdateProject(infraProject, api.ProjectPut{Config: config, Description: infra.Description}, etag); err != nil {
		return fmt.Errorf("store the registry record on %s: %w", infraProject, err)
	}
	return nil
}

// DeployRegistry creates the install's registry, or converges it. It never
// touches the hostname's DNS or the sidecar: the CLI claims the hostname
// through the Auth App afterwards, as for the Kitchen.
func (c TenantCreator) DeployRegistry(ctx context.Context, req RegistryDeployRequest) (RegistryDeployResult, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return RegistryDeployResult{}, err
	}
	if req.Zot == nil {
		return RegistryDeployResult{}, fmt.Errorf("zot's binary is required")
	}
	plan, err := planRegistry(server, req)
	if err != nil {
		return RegistryDeployResult{}, err
	}
	result := RegistryDeployResult{
		Tenant:       plan.Tenant,
		Project:      plan.ServicesProject,
		IncusProject: plan.ServicesIncusProject,
		Machine:      plan.Machine,
		Hostname:     plan.Hostname,
		Address:      plan.Hostname,
		Volume:       plan.Volume,
	}
	changed := func(what string) { result.Changed = append(result.Changed, what) }

	if _, _, err := server.GetProject(plan.ServicesIncusProject); err != nil {
		if !api.StatusErrorCheck(err, http.StatusNotFound) {
			return result, fmt.Errorf("get project %s: %w", plan.ServicesIncusProject, err)
		}
		c.log("create project " + plan.ServicesProject + " of tenant " + plan.Tenant)
		if _, err := c.CreateProjectV2(ctx, plan.Prefix, plan.Tenant, plan.ServicesProject); err != nil {
			return result, fmt.Errorf("create project %s: %w", plan.ServicesProject, err)
		}
		changed("project " + plan.ServicesProject)
	}
	psrv := server.UseProject(plan.ServicesIncusProject)
	profile, _, err := psrv.GetProfile("default")
	if err != nil {
		return result, fmt.Errorf("read the default profile of %s: %w", plan.ServicesIncusProject, err)
	}
	pool := v2ProfileStoragePool(profile)
	if pool == "" {
		return result, fmt.Errorf("project %s: cannot determine the storage pool for the registry's volume from the default profile", plan.ServicesIncusProject)
	}

	// The record goes first, so a deploy that fails later finds its Machine
	// and volume again, and a second tenant is refused meanwhile.
	record := RegistryRecord{Project: plan.ServicesProject, Machine: plan.Machine, Hostname: plan.Hostname, Volume: plan.Volume, Pool: pool}
	if plan.Existing == nil || *plan.Existing != record {
		if err := c.storeRegistryRecord(server, plan.Prefix, plan.Tenant, &record); err != nil {
			return result, err
		}
		changed("registry record")
	}
	created, err := ensureRegistryVolume(psrv, pool, plan)
	if err != nil {
		return result, err
	}
	if created {
		changed("volume " + plan.Volume)
	}

	ensured, err := c.EnsureMachineV2(ctx, CreateMachineV2Request{
		IncusProject: plan.ServicesIncusProject,
		Name:         plan.Machine,
		Image:        plan.MachineImage,
		DefaultPort:  RegistryPort,
		NoScratch:    true,
	})
	if err != nil {
		return result, err
	}
	if ensured.Created {
		changed("machine " + plan.Machine)
	} else if ensured.Started {
		changed("machine " + plan.Machine + " started")
	}
	attached, err := attachRegistryVolume(psrv, plan.Machine, pool, plan.Volume)
	if err != nil {
		return result, err
	}
	if attached {
		changed("volume " + plan.Volume + " attached")
	}
	instance, _, err := psrv.GetInstance(plan.Machine)
	if err != nil {
		return result, fmt.Errorf("get machine %s: %w", plan.Machine, err)
	}
	result.Architecture = downloadArch(instance.Architecture)
	if result.Architecture == "" {
		return result, fmt.Errorf("machine %s reports the architecture %q, for which zot has no build", plan.Machine, instance.Architecture)
	}

	c.log("prepare the registry's user and directories on " + plan.Machine)
	if err := execSidecar(psrv, plan.Machine, registrySetupScript()); err != nil {
		return result, fmt.Errorf("prepare the registry's machine: %w", err)
	}
	current, err := execSidecarCapture(psrv, plan.Machine, "cat "+RegistryHtpasswdPath+" 2>/dev/null || true")
	if err != nil {
		return result, fmt.Errorf("read the registry's htpasswd: %w", err)
	}
	htpasswd, err := registryHtpasswd(current, req.PushPassword)
	if err != nil {
		return result, err
	}
	zot, err := req.Zot(result.Architecture)
	if err != nil {
		return result, err
	}
	result.ZotVersion = req.ZotVersion
	written, restart, err := syncApplianceFiles(psrv, plan.Machine, registryRestartPendingPath, registryFiles(zot, htpasswd), nil)
	if err != nil {
		return result, err
	}
	result.Changed = append(result.Changed, written...)
	if err := execSidecar(psrv, plan.Machine, "set -e\nchgrp "+RegistryUser+" "+RegistryHtpasswdPath+"\nchown "+RegistryUser+":"+RegistryUser+" "+RegistryStorageDir); err != nil {
		return result, fmt.Errorf("set the registry's file ownership: %w", err)
	}
	if restart {
		c.log("restart " + RegistryUnit)
		if err := execSidecar(psrv, plan.Machine, applianceStartScript(nil, RegistryUnit)+"\nrm -f "+registryRestartPendingPath); err != nil {
			return result, fmt.Errorf("start the registry: %w", err)
		}
		changed("restart of " + RegistryUnit)
	} else if err := execSidecar(psrv, plan.Machine, "set -e\nsystemctl enable --now "+RegistryUnit+" >/dev/null 2>&1\nsystemctl is-active "+RegistryUnit+" >/dev/null"); err != nil {
		return result, fmt.Errorf("the registry is not running: %w", err)
	}
	if _, err := setKitchenInstanceConfig(psrv, plan.Machine, map[string]string{meta.KeyBinaryVersion: "zot " + req.ZotVersion}); err != nil {
		return result, err
	}
	c.log("wait for zot's /v2/ on " + plan.Machine)
	if _, err := execSidecarCapture(psrv, plan.Machine, registryHealthScript(60)); err != nil {
		return result, err
	}
	return result, nil
}

// OpenRegistryPort opens zot's port to the Machine's forwarder, so the
// sidecar can route the hostname to it.
func (c TenantCreator) OpenRegistryPort(ctx context.Context, project, instance string) (bool, error) {
	return c.OpenKitchenPort(ctx, project, instance, RegistryPort)
}

// RegistryStatus is what `sc-adm registry status` reports.
type RegistryStatus struct {
	Prefix       string `json:"prefix"`
	Tenant       string `json:"tenant"`
	IncusProject string `json:"incusProject"`
	Machine      string `json:"machine"`
	State        string `json:"state"`
	Hostname     string `json:"hostname"`
	Address      string `json:"address"`
	Volume       string `json:"volume"`
	// VolumePresent is false when the data volume is gone.
	VolumePresent bool   `json:"volumePresent"`
	Version       string `json:"version,omitempty"`
	Unit          string `json:"unit,omitempty"`
	Health        string `json:"health,omitempty"`
	HealthError   string `json:"healthError,omitempty"`
	// Repositories are the repositories zot lists in its catalog.
	Repositories []string `json:"repositories,omitempty"`
}

func registryOfTenant(server TenantCreateServer, installPrefix, tenantName string) (RegistryRef, error) {
	infraProject, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return RegistryRef{}, err
	}
	prefix := firstNonEmpty(infra.Config[keyV2Prefix], normalizeInstallPrefix(installPrefix))
	record, err := registryRecordFromConfig(infra.Config)
	if err != nil {
		return RegistryRef{}, fmt.Errorf("tenant %q: %w", tenantName, err)
	}
	if record == nil {
		return RegistryRef{}, fmt.Errorf("tenant %s has no registry", tenantName)
	}
	incusProject, err := naming.V2ProjectName(prefix, tenantName, record.Project)
	if err != nil {
		return RegistryRef{}, err
	}
	return RegistryRef{Prefix: prefix, Tenant: tenantName, InfraProject: infraProject, IncusProject: incusProject, Record: *record}, nil
}

// RegistryStatus reads a tenant's registry without changing it.
func (c TenantCreator) RegistryStatus(ctx context.Context, installPrefix, tenantName string) (RegistryStatus, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return RegistryStatus{}, err
	}
	ref, err := registryOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return RegistryStatus{}, err
	}
	status := RegistryStatus{
		Prefix:       ref.Prefix,
		Tenant:       ref.Tenant,
		IncusProject: ref.IncusProject,
		Machine:      ref.Record.Machine,
		State:        "missing",
		Hostname:     ref.Record.Hostname,
		Address:      ref.Record.Hostname,
		Volume:       ref.Record.Volume,
	}
	psrv := server.UseProject(ref.IncusProject)
	if _, _, err := psrv.GetStoragePoolVolume(ref.Record.Pool, "custom", ref.Record.Volume); err == nil {
		status.VolumePresent = true
	} else if !api.StatusErrorCheck(err, http.StatusNotFound) {
		return status, fmt.Errorf("read volume %s: %w", ref.Record.Volume, err)
	}
	inst, _, err := psrv.GetInstance(ref.Record.Machine)
	if api.StatusErrorCheck(err, http.StatusNotFound) {
		return status, nil
	}
	if err != nil {
		return status, fmt.Errorf("registry %s/%s: %w", ref.IncusProject, ref.Record.Machine, err)
	}
	status.State = inst.Status
	status.Version = inst.Config[meta.KeyBinaryVersion]
	if inst.StatusCode != api.Running {
		return status, nil
	}
	out, err := execSidecarCapture(psrv, ref.Record.Machine, "systemctl is-active "+RegistryUnit+" 2>/dev/null || true")
	if err != nil {
		return status, fmt.Errorf("read the registry's unit: %w", err)
	}
	status.Unit = strings.TrimSpace(out)
	if status.Health, err = execSidecarCapture(psrv, ref.Record.Machine, registryHealthScript(3)); err != nil {
		status.HealthError = err.Error()
	}
	status.Health = strings.TrimSpace(status.Health)
	if body, err := execSidecarCapture(psrv, ref.Record.Machine, registryCatalogScript()); err == nil {
		var listed struct {
			Repositories []string `json:"repositories"`
		}
		if json.Unmarshal([]byte(strings.TrimSpace(body)), &listed) == nil {
			status.Repositories = listed.Repositories
		}
	}
	return status, nil
}

// DestroyRegistry deletes the registry's Machine and then its record. The
// data volume stays unless deleteData is set, so a deploy afterwards serves
// the same images. A destroy that stopped midway is finished by running it
// again.
func (c TenantCreator) DestroyRegistry(ctx context.Context, installPrefix, tenantName string, deleteData bool) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	ref, err := registryOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return err
	}
	psrv := server.UseProject(ref.IncusProject)
	if _, _, err := psrv.GetInstance(ref.Record.Machine); err == nil {
		c.log("delete machine " + ref.Record.Machine)
		if err := c.MachineLifecycleV2(ctx, ref.IncusProject, ref.Record.Machine, "delete"); err != nil {
			return err
		}
	} else if !api.StatusErrorCheck(err, http.StatusNotFound) {
		return fmt.Errorf("registry %s/%s: %w", ref.IncusProject, ref.Record.Machine, err)
	}
	if deleteData {
		volume, _, err := psrv.GetStoragePoolVolume(ref.Record.Pool, "custom", ref.Record.Volume)
		switch {
		case api.StatusErrorCheck(err, http.StatusNotFound):
		case err != nil:
			return fmt.Errorf("read volume %s: %w", ref.Record.Volume, err)
		case volume.Config[meta.KeyRegistryData] != ref.InfraProject:
			return fmt.Errorf("volume %s does not carry %s=%s; it was left in place", ref.Record.Volume, meta.KeyRegistryData, ref.InfraProject)
		default:
			c.log("delete volume " + ref.Record.Volume)
			if err := ignoreNotFound(psrv.DeleteStoragePoolVolume(ref.Record.Pool, "custom", ref.Record.Volume)); err != nil {
				return fmt.Errorf("delete volume %s: %w", ref.Record.Volume, err)
			}
		}
	}
	c.log("remove the registry record from tenant " + tenantName)
	return c.storeRegistryRecord(server, ref.Prefix, tenantName, nil)
}
