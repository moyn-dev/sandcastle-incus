package incusx

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"sort"
	"strings"
	"time"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	localtls "github.com/lxc/incus/v6/shared/tls"

	ibapi "github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/client"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/controller"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
)

// The image build service of a Shared Tenant (#472, ADR-0042): a controller Machine in the services project, a
// restricted build project for its workers, a bridge whose ACL lets workers reach the internet and nothing
// private, and the worker image. Opt-in: nothing here runs unless an operator runs `sc-adm image-build deploy`.
const (
	ImageBuildDefaultMachine      = "image-build"
	ImageBuildDefaultMachineImage = KitchenDefaultMachineImage
	ImageBuildDefaultWorkerSource = "images:debian/13"
	ImageBuildWorkerImage         = "image-build-worker"
	ImageBuildUnit                = "sandcastle-image-build.service"
	ImageBuildUser                = "imagebuild"
	ImageBuildDataDir             = "/var/lib/sandcastle-image-build"
	ImageBuildConfigPath          = "/etc/sandcastle-image-build/config.json"
	ImageBuildBinaryPath          = "/usr/local/bin/sc-adm"
	imageBuildIncusDir            = ImageBuildDataDir + "/incus"
	imageBuildRemote              = "host"
	imageBuildRestartPending      = ImageBuildDataDir + "/.restart-pending"
	imageBuildCertificateName     = "image-build-"
	// KitchenImageBuildDir is the Kitchen's service directory: its own key pair and service.json.
	KitchenImageBuildDir = kitchenSandcastleDir + "/image-build"
	// KitchenImageBuildEnv is the Kitchen's setting that selects the build service.
	KitchenImageBuildEnv     = "KITCHEN_IMAGE_BUILD_SERVICE"
	kitchenImageBuildDropIn  = "image-build.conf"
	keyV2ImageBuild          = "user.sandcastle.v2.image-build"
	imageBuildMaxWorkers     = 2
	imageBuildWorkerPrepName = "ibw-prepare"
)

// ImageBuildDenied is what a worker never reaches: private, shared, loopback, link-local and special-use
// ranges, which hold the tenant networks, the sidecar, the Auth App, the Incus API and the tailnet
// (100.64.0.0/10, fd7a:115c:a1e0::/48 inside fc00::/7).
var ImageBuildDenied = []string{
	"0.0.0.0/8", "10.0.0.0/8", "100.64.0.0/10", "127.0.0.0/8", "169.254.0.0/16", "172.16.0.0/12", "192.0.0.0/24",
	"192.168.0.0/16", "198.18.0.0/15", "224.0.0.0/4", "240.0.0.0/4",
	"::1/128", "fc00::/7", "fe80::/10", "ff00::/8",
}

// ImageBuildRecord is kept on the tenant's infra project: where the service runs and what it trusts.
type ImageBuildRecord struct {
	Project      string `json:"project"`
	Machine      string `json:"machine"`
	BuildProject string `json:"buildProject"`
	Network      string `json:"network"`
	ACL          string `json:"acl"`
	Address      string `json:"address,omitempty"`
	// ServerFingerprint pins the controller's own TLS certificate.
	ServerFingerprint string `json:"serverFingerprint,omitempty"`
	// Certificate is the fingerprint of the controller's restricted Incus certificate.
	Certificate string `json:"certificate,omitempty"`
}

// ImageBuildNames are the install-level names of a tenant's build project, network and ACL. The project's name
// does not start with the install prefix, so nothing that enumerates a tenant's projects by name reaches it.
func ImageBuildNames(prefix, tenant string) (project, network, acl string) {
	sum := sha256.Sum256([]byte(prefix + "/" + tenant))
	short := hex.EncodeToString(sum[:])[:8]
	project = "imagebuild-" + prefix + "-" + tenant
	if len(project) > 63 {
		project = "imagebuild-" + short
	}
	network = "ibn-" + short
	return project, network, network + "-egress"
}

// ImageBuildProjectConfig restricts the build project: its own images and profiles, only the build network,
// unprivileged containers with nesting, no host paths, devices, low-level keys or snapshots, and a cap on its
// instances.
func ImageBuildProjectConfig(network string) map[string]string {
	return map[string]string{
		"features.images":                      "true",
		"features.profiles":                    "true",
		"features.storage.volumes":             "true",
		"features.networks":                    "false",
		"limits.instances":                     fmt.Sprint(imageBuildMaxWorkers + 1),
		"restricted":                           "true",
		"restricted.networks.access":           network,
		"restricted.networks.uplinks":          "",
		"restricted.containers.nesting":        "allow",
		"restricted.containers.privilege":      "unprivileged",
		"restricted.containers.lowlevel":       "block",
		"restricted.containers.interception":   "allow",
		"restricted.virtual-machines.lowlevel": "block",
		"restricted.devices.disk":              "managed",
		"restricted.devices.nic":               "managed",
		"restricted.devices.gpu":               "block",
		"restricted.devices.usb":               "block",
		"restricted.devices.pci":               "block",
		"restricted.devices.proxy":             "block",
		"restricted.devices.infiniband":        "block",
		"restricted.devices.unix-char":         "block",
		"restricted.devices.unix-block":        "block",
		"restricted.devices.unix-hotplug":      "block",
		"restricted.snapshots":                 "block",
		"restricted.cluster.target":            "block",
	}
}

// ImageBuildNetworkConfig is the build bridge: NAT to the uplink, no IPv6, the egress ACL, everything not
// rejected by it allowed out and nothing in.
func ImageBuildNetworkConfig(acl, subnet string) map[string]string {
	if subnet == "" {
		subnet = "auto"
	}
	return map[string]string{
		"ipv4.address":                         subnet,
		"ipv4.nat":                             "true",
		"ipv6.address":                         "none",
		"security.acls":                        acl,
		"security.acls.default.egress.action":  "allow",
		"security.acls.default.ingress.action": "reject",
	}
}

// ImageBuildACLRules rejects every egress to ImageBuildDenied and the operator's extra ranges. IPv4 and IPv6
// ranges are separate rules.
func ImageBuildACLRules(extra []string) ([]api.NetworkACLRule, error) {
	var v4, v6 []string
	for _, cidr := range append(append([]string{}, ImageBuildDenied...), extra...) {
		_, ipnet, err := net.ParseCIDR(strings.TrimSpace(cidr))
		if err != nil {
			return nil, fmt.Errorf("--deny %q is not a CIDR", cidr)
		}
		if ipnet.IP.To4() != nil {
			v4 = append(v4, ipnet.String())
		} else {
			v6 = append(v6, ipnet.String())
		}
	}
	rules := []api.NetworkACLRule{}
	for _, set := range [][]string{v4, v6} {
		if len(set) > 0 {
			sort.Strings(set)
			rules = append(rules, api.NetworkACLRule{Action: "reject", Destination: strings.Join(set, ","), State: "enabled",
				Description: "image build workers reach no private, tenant, tailnet or host address"})
		}
	}
	return rules, nil
}

// ImageBuildDeployRequest deploys or converges a tenant's image build service.
type ImageBuildDeployRequest struct {
	InstallPrefix   string
	Tenant          string
	ServicesProject string
	Machine         string
	MachineImage    string
	// WorkerSource is the image the worker image is made from; Docker is installed on it.
	WorkerSource       string
	RefreshWorkerImage bool
	WorkerType         string
	CPUs               int
	MemoryMiB          int
	DiskGiB            int
	Processes          int
	BuildMinutes       int
	Deny               []string
	// Subnet is the build bridge's gateway address and prefix, or empty for one Incus picks.
	Subnet string
	// Binary is the linux build of this program for the controller Machine's architecture, given its
	// architecture (amd64 or arm64).
	Binary       func(arch string) ([]byte, error)
	IncusAddress string
}

// ImageBuildDeployResult is what a deploy did.
type ImageBuildDeployResult struct {
	Tenant            string   `json:"tenant"`
	Project           string   `json:"project"`
	Machine           string   `json:"machine"`
	BuildProject      string   `json:"buildProject"`
	Network           string   `json:"network"`
	Address           string   `json:"address"`
	ServerFingerprint string   `json:"serverFingerprint"`
	Architecture      string   `json:"architecture"`
	WorkerType        string   `json:"workerType"`
	Changed           []string `json:"changed,omitempty"`
}

func (c TenantCreator) rawServer() (incus.InstanceServer, TenantCreateServer, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, nil, err
	}
	sdk, ok := server.(sdkTenantCreateServer)
	if !ok {
		return nil, nil, fmt.Errorf("the image build service needs a direct Incus connection")
	}
	return sdk.inner, server, nil
}

func imageBuildRecordFromConfig(config map[string]string) (*ImageBuildRecord, error) {
	raw := strings.TrimSpace(config[keyV2ImageBuild])
	if raw == "" {
		return nil, nil
	}
	var r ImageBuildRecord
	if err := json.Unmarshal([]byte(raw), &r); err != nil {
		return nil, fmt.Errorf("%s is unreadable: %w", keyV2ImageBuild, err)
	}
	return &r, nil
}

func (c TenantCreator) storeImageBuildRecord(server TenantCreateServer, prefix, tenant string, record *ImageBuildRecord) error {
	infraProject, infra, etag, err := tenantV2Infra(server, prefix, tenant)
	if err != nil {
		return err
	}
	config := map[string]string{}
	for k, v := range infra.Config {
		config[k] = v
	}
	if record == nil {
		delete(config, keyV2ImageBuild)
	} else {
		encoded, err := json.Marshal(record)
		if err != nil {
			return err
		}
		config[keyV2ImageBuild] = string(encoded)
	}
	if config[keyV2ImageBuild] == infra.Config[keyV2ImageBuild] {
		return nil
	}
	if err := server.UpdateProject(infraProject, api.ProjectPut{Config: config, Description: infra.Description}, etag); err != nil {
		return fmt.Errorf("store the image build record on %s: %w", infraProject, err)
	}
	return nil
}

// imageBuildOfTenant reads the tenant's record and prefix.
func imageBuildOfTenant(server TenantCreateServer, installPrefix, tenant string) (prefix string, record *ImageBuildRecord, err error) {
	_, infra, _, err := tenantV2Infra(server, installPrefix, tenant)
	if err != nil {
		return "", nil, fmt.Errorf("Shared Tenant %q: %w", tenant, err)
	}
	prefix = firstNonEmpty(infra.Config[keyV2Prefix], normalizeInstallPrefix(installPrefix))
	record, err = imageBuildRecordFromConfig(infra.Config)
	return prefix, record, err
}

func imageBuildUnit() string {
	return `[Unit]
Description=Sandcastle image build controller (#472)
After=network-online.target
Wants=network-online.target

[Service]
User=` + ImageBuildUser + `
Group=` + ImageBuildUser + `
ExecStart=` + ImageBuildBinaryPath + ` image-build serve --config ` + ImageBuildConfigPath + `
Restart=always
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=` + ImageBuildDataDir + `
UMask=0077

[Install]
WantedBy=multi-user.target
`
}

func imageBuildSetupScript() string {
	return strings.Join([]string{
		"set -eu",
		`i=0; while [ $i -lt 120 ]; do case "$(systemctl is-system-running 2>/dev/null)" in running|degraded) break;; esac; i=$((i+1)); sleep 1; done`,
		"id " + ImageBuildUser + " >/dev/null 2>&1 || useradd --system --home-dir " + ImageBuildDataDir + " --shell /usr/sbin/nologin " + ImageBuildUser,
		"install -d -m 0755 /etc/sandcastle-image-build",
		"install -d -m 0700 -o " + ImageBuildUser + " -g " + ImageBuildUser + " " + ImageBuildDataDir + " " + imageBuildIncusDir + " " + imageBuildIncusDir + "/servercerts",
	}, "\n")
}

func imageBuildIncusConfig(address string) string {
	return "default-remote: " + imageBuildRemote + "\nremotes:\n  " + imageBuildRemote + ":\n    addr: " + address +
		"\n    auth_type: tls\n    protocol: incus\n    public: false\n"
}

// imageBuildWorkerPrepareScript installs Docker on the worker image's source. It runs on the build network, so
// it reaches the package mirrors and nothing private.
const imageBuildWorkerPrepareScript = `set -eu
i=0; while [ $i -lt 120 ]; do case "$(systemctl is-system-running 2>/dev/null)" in running|degraded) break;; esac; i=$((i+1)); sleep 1; done
export DEBIAN_FRONTEND=noninteractive
i=0; until apt-get update -q >/dev/null; do i=$((i+1)); [ $i -lt 30 ] || exit 1; sleep 2; done
apt-get install -y -q --no-install-recommends docker.io docker-cli ca-certificates tar >/dev/null
systemctl enable docker.service >/dev/null 2>&1
apt-get clean
rm -rf /var/lib/apt/lists/*
truncate -s 0 /etc/machine-id
docker --version`

func (c TenantCreator) ensureImageBuildNetwork(raw incus.InstanceServer, network, acl, subnet string, deny []string) ([]string, error) {
	var changed []string
	rules, err := ImageBuildACLRules(deny)
	if err != nil {
		return nil, err
	}
	def := raw.UseProject("default")
	put := api.NetworkACLPut{Description: "Sandcastle image build workers: egress to the internet only (ADR-0042)", Egress: rules, Ingress: []api.NetworkACLRule{}}
	if current, etag, err := def.GetNetworkACL(acl); err != nil {
		if !api.StatusErrorCheck(err, http.StatusNotFound) {
			return nil, fmt.Errorf("read the ACL %s: %w", acl, err)
		}
		if err := def.CreateNetworkACL(api.NetworkACLsPost{NetworkACLPost: api.NetworkACLPost{Name: acl}, NetworkACLPut: put}); err != nil {
			return nil, fmt.Errorf("create the ACL %s: %w", acl, err)
		}
		changed = append(changed, "acl "+acl)
	} else if fmt.Sprint(current.Egress) != fmt.Sprint(rules) || len(current.Ingress) != 0 {
		if err := def.UpdateNetworkACL(acl, put, etag); err != nil {
			return nil, fmt.Errorf("update the ACL %s: %w", acl, err)
		}
		changed = append(changed, "acl "+acl+" rules")
	}
	want := ImageBuildNetworkConfig(acl, subnet)
	if current, etag, err := def.GetNetwork(network); err != nil {
		if !api.StatusErrorCheck(err, http.StatusNotFound) {
			return nil, fmt.Errorf("read the network %s: %w", network, err)
		}
		if err := def.CreateNetwork(api.NetworksPost{Name: network, Type: "bridge",
			NetworkPut: api.NetworkPut{Description: "Sandcastle image build workers (ADR-0042)", Config: want}}); err != nil {
			return nil, fmt.Errorf("create the network %s (name a free range with --subnet, such as 10.249.0.1/24): %w", network, err)
		}
		changed = append(changed, "network "+network)
	} else {
		config, dirty := map[string]string{}, false
		for k, v := range current.Config {
			config[k] = v
		}
		for k, v := range want {
			if k == "ipv4.address" && config[k] != "" && v == "auto" {
				continue
			}
			if config[k] != v {
				config[k], dirty = v, true
			}
		}
		if dirty {
			if err := def.UpdateNetwork(network, api.NetworkPut{Description: current.Description, Config: config}, etag); err != nil {
				return nil, fmt.Errorf("update the network %s: %w", network, err)
			}
			changed = append(changed, "network "+network+" config")
		}
	}
	return changed, nil
}

func (c TenantCreator) ensureImageBuildProject(raw incus.InstanceServer, project, network, pool string, diskGiB int) ([]string, error) {
	var changed []string
	want := ImageBuildProjectConfig(network)
	if current, etag, err := raw.GetProject(project); err != nil {
		if !api.StatusErrorCheck(err, http.StatusNotFound) {
			return nil, fmt.Errorf("read the project %s: %w", project, err)
		}
		if err := raw.CreateProject(api.ProjectsPost{Name: project, ProjectPut: api.ProjectPut{
			Description: "Sandcastle image build workers (ADR-0042)", Config: want}}); err != nil {
			return nil, fmt.Errorf("create the project %s: %w", project, err)
		}
		changed = append(changed, "project "+project)
	} else {
		config, dirty := map[string]string{}, false
		for k, v := range current.Config {
			config[k] = v
		}
		for k, v := range want {
			if config[k] != v {
				config[k], dirty = v, true
			}
		}
		if dirty {
			if err := raw.UpdateProject(project, api.ProjectPut{Description: current.Description, Config: config}, etag); err != nil {
				return nil, fmt.Errorf("update the project %s: %w", project, err)
			}
			changed = append(changed, "project "+project+" restrictions")
		}
	}
	psrv := raw.UseProject(project)
	devices := map[string]map[string]string{
		"root": {"type": "disk", "path": "/", "pool": pool, "size": fmt.Sprintf("%dGiB", diskGiB)},
		"eth0": {"type": "nic", "network": network, "name": "eth0"},
	}
	profile, etag, err := psrv.GetProfile("default")
	if err != nil {
		return nil, fmt.Errorf("read the default profile of %s: %w", project, err)
	}
	if fmt.Sprint(profile.Devices) != fmt.Sprint(devices) || len(profile.Config) != 0 {
		if err := psrv.UpdateProfile("default", api.ProfilePut{Description: "Image build worker: root and the build network only",
			Config: map[string]string{}, Devices: devices}, etag); err != nil {
			return nil, fmt.Errorf("set the default profile of %s: %w", project, err)
		}
		changed = append(changed, "profile "+project+"/default")
	}
	return changed, nil
}

// ensureImageBuildWorkerImage makes the worker image once: the source image with Docker, published privately in
// the build project. refresh makes it again.
func (c TenantCreator) ensureImageBuildWorkerImage(ctx context.Context, raw incus.InstanceServer, project, source, kind string, refresh bool) (bool, error) {
	psrv := raw.UseProject(project)
	if _, _, err := psrv.GetImageAlias(ImageBuildWorkerImage); err == nil && !refresh {
		return false, nil
	}
	workers := &ImageBuildWorkers{server: psrv}
	_ = workers.Delete(ctx, imageBuildWorkerPrepName)
	c.log("make the worker image " + ImageBuildWorkerImage + " in " + project + " from " + source)
	instanceType := api.InstanceTypeContainer
	config := map[string]string{"security.nesting": "true"}
	if kind == string(api.InstanceTypeVM) {
		instanceType, config = api.InstanceTypeVM, map[string]string{"security.secureboot": "false"}
	}
	op, err := psrv.CreateInstance(api.InstancesPost{Name: imageBuildWorkerPrepName, Type: instanceType, Source: imageInstanceSource(source), Start: true,
		InstancePut: api.InstancePut{Profiles: []string{"default"}, Config: config}})
	if err != nil {
		return false, fmt.Errorf("create %s: %w", imageBuildWorkerPrepName, err)
	}
	if err := op.Wait(); err != nil {
		return false, fmt.Errorf("create %s: %w", imageBuildWorkerPrepName, err)
	}
	defer workers.Delete(context.Background(), imageBuildWorkerPrepName)
	if kind == string(api.InstanceTypeVM) {
		// A VM's agent comes up after boot; exec fails until then.
		for i := 0; i < 60; i++ {
			if _, err := execSidecarCapture(psrv, imageBuildWorkerPrepName, "true"); err == nil {
				break
			}
			time.Sleep(2 * time.Second)
		}
	}
	out, err := execSidecarCapture(psrv, imageBuildWorkerPrepName, imageBuildWorkerPrepareScript)
	if err != nil {
		return false, fmt.Errorf("install Docker on the worker image: %w", err)
	}
	c.log(strings.TrimSpace(out))
	op, err = psrv.UpdateInstanceState(imageBuildWorkerPrepName, api.InstanceStatePut{Action: "stop", Timeout: 60}, "")
	if err == nil {
		err = op.Wait()
	}
	if err != nil {
		return false, fmt.Errorf("stop %s: %w", imageBuildWorkerPrepName, err)
	}
	if alias, _, err := psrv.GetImageAlias(ImageBuildWorkerImage); err == nil {
		_ = psrv.DeleteImageAlias(ImageBuildWorkerImage)
		if op, err := psrv.DeleteImage(alias.Target); err == nil {
			_ = op.Wait()
		}
	}
	op, err = psrv.CreateImage(api.ImagesPost{Source: &api.ImagesPostSource{Type: "instance", Name: imageBuildWorkerPrepName},
		Aliases: []api.ImageAlias{{Name: ImageBuildWorkerImage}}, ImagePut: api.ImagePut{Properties: map[string]string{"description": "Sandcastle image build worker"}}}, nil)
	if err == nil {
		err = op.Wait()
	}
	if err != nil {
		return false, fmt.Errorf("publish the worker image: %w", err)
	}
	return true, nil
}

// DeployImageBuild creates a tenant's image build service, or converges it.
func (c TenantCreator) DeployImageBuild(ctx context.Context, req ImageBuildDeployRequest) (ImageBuildDeployResult, error) {
	raw, server, err := c.rawServer()
	if err != nil {
		return ImageBuildDeployResult{}, err
	}
	tenantName := strings.ToLower(strings.TrimSpace(req.Tenant))
	if tenantName == "" {
		return ImageBuildDeployResult{}, fmt.Errorf("the Shared Tenant is required")
	}
	servicesProject := orDefaultStr(strings.TrimSpace(req.ServicesProject), KitchenDefaultServicesProject)
	machine := orDefaultStr(strings.TrimSpace(req.Machine), ImageBuildDefaultMachine)
	if err := naming.ValidateMachineName(machine); err != nil {
		return ImageBuildDeployResult{}, err
	}
	workerConfig := controller.WorkerConfig{IncusDir: imageBuildIncusDir, Remote: imageBuildRemote, Image: ImageBuildWorkerImage,
		Type: orDefaultStr(req.WorkerType, "container"), CPUs: req.CPUs, MemoryMiB: req.MemoryMiB, DiskGiB: req.DiskGiB,
		Processes: req.Processes, BuildMinutes: req.BuildMinutes}
	prefix, existing, err := imageBuildOfTenant(server, req.InstallPrefix, tenantName)
	if err != nil {
		return ImageBuildDeployResult{}, err
	}
	if existing != nil && (existing.Project != servicesProject || existing.Machine != machine) {
		return ImageBuildDeployResult{}, fmt.Errorf("tenant %s runs its image build service on %s/%s already; deploy it there, or run `sc-adm image-build destroy` first",
			tenantName, existing.Project, existing.Machine)
	}
	buildProject, network, acl := ImageBuildNames(prefix, tenantName)
	workerConfig.Project, workerConfig.Network = buildProject, network
	if err := workerConfig.Validate(); err != nil {
		return ImageBuildDeployResult{}, err
	}
	servicesIncus, err := naming.V2ProjectName(prefix, tenantName, servicesProject)
	if err != nil {
		return ImageBuildDeployResult{}, err
	}
	result := ImageBuildDeployResult{Tenant: tenantName, Project: servicesProject, Machine: machine, BuildProject: buildProject, Network: network, WorkerType: workerConfig.Type}
	changed := func(what ...string) { result.Changed = append(result.Changed, what...) }

	if _, _, err := server.GetProject(servicesIncus); err != nil {
		if !api.StatusErrorCheck(err, http.StatusNotFound) {
			return result, err
		}
		if _, err := c.CreateProjectV2(ctx, prefix, tenantName, servicesProject); err != nil {
			return result, fmt.Errorf("create project %s: %w", servicesProject, err)
		}
		changed("project " + servicesProject)
	}
	psrv := server.UseProject(servicesIncus)
	profile, _, err := psrv.GetProfile("default")
	if err != nil {
		return result, fmt.Errorf("read the default profile of %s: %w", servicesIncus, err)
	}
	pool := v2ProfileStoragePool(profile)
	if pool == "" {
		return result, fmt.Errorf("project %s: no storage pool in its default profile", servicesIncus)
	}

	record := ImageBuildRecord{Project: servicesProject, Machine: machine, BuildProject: buildProject, Network: network, ACL: acl}
	if existing != nil {
		record.Address, record.ServerFingerprint, record.Certificate = existing.Address, existing.ServerFingerprint, existing.Certificate
	}
	if err := c.storeImageBuildRecord(server, prefix, tenantName, &record); err != nil {
		return result, err
	}
	what, err := c.ensureImageBuildNetwork(raw, network, acl, req.Subnet, req.Deny)
	if err != nil {
		return result, err
	}
	changed(what...)
	what, err = c.ensureImageBuildProject(raw, buildProject, network, pool, workerConfig.DiskGiB)
	if err != nil {
		return result, err
	}
	changed(what...)
	made, err := c.ensureImageBuildWorkerImage(ctx, raw, buildProject, orDefaultStr(req.WorkerSource, ImageBuildDefaultWorkerSource), workerConfig.Type, req.RefreshWorkerImage)
	if err != nil {
		return result, err
	}
	if made {
		changed("worker image " + ImageBuildWorkerImage)
	}

	ensured, err := c.EnsureMachineV2(ctx, CreateMachineV2Request{IncusProject: servicesIncus, Name: machine,
		Image: orDefaultStr(req.MachineImage, ImageBuildDefaultMachineImage), NoScratch: true})
	if err != nil {
		return result, err
	}
	if ensured.Created {
		changed("machine " + machine)
	}
	instance, _, err := psrv.GetInstance(machine)
	if err != nil {
		return result, fmt.Errorf("get machine %s: %w", machine, err)
	}
	result.Architecture = downloadArch(instance.Architecture)
	if result.Architecture == "" {
		return result, fmt.Errorf("machine %s reports the architecture %q, for which there is no build", machine, instance.Architecture)
	}
	if err := execSidecar(psrv, machine, imageBuildSetupScript()); err != nil {
		return result, fmt.Errorf("prepare the controller's machine: %w", err)
	}

	// The controller's Incus certificate reaches the build project alone.
	address := strings.TrimSpace(req.IncusAddress)
	_, infra, _, err := tenantV2Infra(server, prefix, tenantName)
	if err != nil {
		return result, err
	}
	if address == "" {
		gateway, err := gatewayIPFromCIDR(infra.Config[keyV2CIDR])
		if err != nil {
			return result, fmt.Errorf("tenant %q has no private network to reach Incus over (pass --incus-address): %w", tenantName, err)
		}
		address = "https://" + net.JoinHostPort(gateway, hostIncusPort(server))
	}
	onMachine, err := execSidecarCapture(psrv, machine, "cat "+imageBuildIncusDir+"/client.crt 2>/dev/null || true")
	if err != nil {
		return result, err
	}
	certificatePEM := ""
	if fp, err := certificatePEMFingerprint(onMachine); err == nil && record.Certificate != "" && strings.EqualFold(fp, record.Certificate) {
		certificatePEM = onMachine
	} else {
		if record.Certificate != "" {
			_, _ = c.kitchenTrust().RemoveKitchenCertificate(ctx, record.Certificate, "")
		}
		cert, key, err := localtls.GenerateMemCert(true, false)
		if err != nil {
			return result, err
		}
		certificatePEM = string(cert)
		if record.Certificate, err = certificatePEMFingerprint(certificatePEM); err != nil {
			return result, err
		}
		if err := c.storeImageBuildRecord(server, prefix, tenantName, &record); err != nil {
			return result, err
		}
		for _, f := range []applianceFile{{imageBuildIncusDir + "/client.key", key, 0o600}, {imageBuildIncusDir + "/client.crt", cert, 0o644}} {
			if err := writeApplianceFile(psrv, machine, f); err != nil {
				return result, err
			}
		}
		changed("controller Incus certificate")
	}
	if _, err := c.kitchenTrust().EnsureScopedCertificate(ctx, certificatePEM, imageBuildCertificateName+prefix+"-"+tenantName,
		"Sandcastle image build controller of "+tenantName+": the build project only", []string{buildProject}); err != nil {
		return result, err
	}
	serverCert := ""
	if reader, ok := server.(serverConfigReader); ok {
		if info, _, err := reader.GetServer(); err == nil && info != nil {
			serverCert = info.Environment.Certificate
		}
	}

	cfg := controller.Config{Schema: controller.ConfigSchema, Install: prefix, Tenant: tenantName, Listen: fmt.Sprintf(":%d", ibapi.DefaultPort),
		DataDir: ImageBuildDataDir, Execution: ibapi.ExecutionIsolated, Architecture: result.Architecture, Worker: &workerConfig}
	if err := cfg.Validate(); err != nil {
		return result, err
	}
	configJSON, _ := json.MarshalIndent(cfg, "", "  ")
	binary, err := req.Binary(result.Architecture)
	if err != nil {
		return result, err
	}
	files := []kitchenFile{
		{applianceFile{ImageBuildBinaryPath, binary, 0o755}, true},
		{applianceFile{ImageBuildConfigPath, append(configJSON, '\n'), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + ImageBuildUnit, []byte(imageBuildUnit()), 0o644}, true},
		{applianceFile{imageBuildIncusDir + "/config.yml", []byte(imageBuildIncusConfig(address)), 0o600}, true},
	}
	if serverCert != "" {
		files = append(files, kitchenFile{applianceFile{imageBuildIncusDir + "/servercerts/" + imageBuildRemote + ".crt", []byte(serverCert), 0o644}, true})
	}
	written, restart, err := syncApplianceFiles(psrv, machine, imageBuildRestartPending, files, nil)
	if err != nil {
		return result, err
	}
	changed(written...)
	if err := execSidecar(psrv, machine, "set -e\nchown -R "+ImageBuildUser+":"+ImageBuildUser+" "+ImageBuildDataDir); err != nil {
		return result, err
	}
	if restart || ensured.Created {
		if err := execSidecar(psrv, machine, applianceStartScript(nil, ImageBuildUnit)+"\nrm -f "+imageBuildRestartPending); err != nil {
			return result, fmt.Errorf("start the controller: %w", err)
		}
		changed("restart of " + ImageBuildUnit)
	} else if err := execSidecar(psrv, machine, "set -e\nsystemctl enable --now "+ImageBuildUnit+" >/dev/null 2>&1\nsystemctl is-active "+ImageBuildUnit+" >/dev/null"); err != nil {
		return result, fmt.Errorf("the controller is not running: %w", err)
	}

	// The controller makes its own server key on first start; the deploy pins its certificate.
	certPEM, err := execSidecarCapture(psrv, machine, `i=0; while [ ! -s `+ImageBuildDataDir+`/identity/certificate.pem ] && [ $i -lt 60 ]; do i=$((i+1)); sleep 1; done; cat `+ImageBuildDataDir+`/identity/certificate.pem`)
	if err != nil {
		return result, fmt.Errorf("read the controller's certificate: %w", err)
	}
	if record.ServerFingerprint, err = certificatePEMFingerprint(certPEM); err != nil {
		return result, fmt.Errorf("the controller wrote no certificate: %w", err)
	}
	record.ServerFingerprint = strings.ToLower(record.ServerFingerprint)
	if record.Address, err = instanceIPv4(psrv, machine); err != nil {
		return result, err
	}
	record.Address = net.JoinHostPort(record.Address, fmt.Sprint(ibapi.DefaultPort))
	if err := c.storeImageBuildRecord(server, prefix, tenantName, &record); err != nil {
		return result, err
	}
	result.Address, result.ServerFingerprint = record.Address, record.ServerFingerprint
	return result, nil
}

// instanceIPv4 is the Machine's address on its tenant network.
func instanceIPv4(psrv TenantResourceServer, machine string) (string, error) {
	for i := 0; i < 30; i++ {
		state, _, err := psrv.GetInstanceState(machine)
		if err == nil {
			for name, n := range state.Network {
				if name == "lo" {
					continue
				}
				for _, a := range n.Addresses {
					if a.Family == "inet" && a.Scope == "global" {
						return a.Address, nil
					}
				}
			}
		}
		time.Sleep(time.Second)
	}
	return "", fmt.Errorf("machine %s has no IPv4 address", machine)
}

// ImageBuildEnrollRequest admits the tenant's Kitchen to its image build service.
type ImageBuildEnrollRequest struct {
	InstallPrefix string
	Tenant        string
	GitHubHost    string
	Days          int
	// Restart restarts the Kitchen's services so the setting takes effect, as a deploy does.
	Restart bool
}

// ImageBuildEnrollResult is the enrollment.
type ImageBuildEnrollResult struct {
	LaunchProject     string    `json:"launchProject"`
	Kitchen           string    `json:"kitchen"`
	ClientFingerprint string    `json:"clientFingerprint"`
	NotAfter          time.Time `json:"notAfter"`
	Address           string    `json:"address"`
	ServiceDir        string    `json:"serviceDir"`
}

// EnrollImageBuild makes the Kitchen's key pair on its Machine (the key never leaves it), admits the
// certificate for the Kitchen's Launch Project on the controller, writes the Kitchen's service.json and turns
// the setting on.
func (c TenantCreator) EnrollImageBuild(ctx context.Context, req ImageBuildEnrollRequest) (ImageBuildEnrollResult, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return ImageBuildEnrollResult{}, err
	}
	tenantName := strings.ToLower(strings.TrimSpace(req.Tenant))
	prefix, record, err := imageBuildOfTenant(server, req.InstallPrefix, tenantName)
	if err != nil {
		return ImageBuildEnrollResult{}, err
	}
	if record == nil || record.ServerFingerprint == "" || record.Address == "" {
		return ImageBuildEnrollResult{}, fmt.Errorf("tenant %s has no image build service; run `sc-adm image-build deploy` first", tenantName)
	}
	_, kitchenIncus, kitchen, err := kitchenOfTenant(server, prefix, tenantName)
	if err != nil {
		return ImageBuildEnrollResult{}, err
	}
	launchProject := orDefaultStr(kitchen.LaunchProject, KitchenDefaultLaunchProject)
	ksrv := server.UseProject(kitchenIncus)
	days := req.Days
	if days <= 0 {
		days = 365
	}
	out, err := execSidecarCapture(ksrv, kitchen.Machine, fmt.Sprintf("cd "+KitchenHome+" && runuser -u %s -- %s image build service identity --dir %s --days %d --output json",
		KitchenUser, KitchenSCPath, KitchenImageBuildDir, days))
	if err != nil {
		return ImageBuildEnrollResult{}, fmt.Errorf("make the Kitchen's image build identity (its sc must know `image build service`; update the Kitchen first): %w", err)
	}
	var identity struct {
		Fingerprint string    `json:"fingerprint"`
		NotAfter    time.Time `json:"not_after"`
	}
	if err := json.Unmarshal([]byte(out), &identity); err != nil || len(identity.Fingerprint) != 64 {
		return ImageBuildEnrollResult{}, fmt.Errorf("the Kitchen's identity answer is unreadable")
	}

	cserv, err := naming.V2ProjectName(prefix, tenantName, record.Project)
	if err != nil {
		return ImageBuildEnrollResult{}, err
	}
	csrv := server.UseProject(cserv)
	cfg := controller.Config{DataDir: ImageBuildDataDir}
	current, err := execSidecarCapture(csrv, record.Machine, "cat "+cfg.EnrollmentsPath()+" 2>/dev/null || true")
	if err != nil {
		return ImageBuildEnrollResult{}, err
	}
	file := controller.EnrollmentFile{Schema: controller.EnrollmentsSchema}
	if strings.TrimSpace(current) != "" {
		if err := json.Unmarshal([]byte(current), &file); err != nil {
			return ImageBuildEnrollResult{}, fmt.Errorf("the controller's enrollments are unreadable: %w", err)
		}
	}
	now := time.Now().UTC()
	file = file.Put(controller.Enrollment{Fingerprint: identity.Fingerprint, LaunchProject: launchProject,
		GitHubHost: orDefaultStr(req.GitHubHost, "github.com"), Label: "kitchen " + kitchen.Project + "/" + kitchen.Machine,
		NotAfter: identity.NotAfter, EnrolledAt: now})
	if err := file.Validate(); err != nil {
		return ImageBuildEnrollResult{}, err
	}
	data, _ := json.MarshalIndent(file, "", "  ")
	if err := writeApplianceFile(csrv, record.Machine, applianceFile{cfg.EnrollmentsPath(), append(data, '\n'), 0o600}); err != nil {
		return ImageBuildEnrollResult{}, err
	}
	if err := execSidecar(csrv, record.Machine, "chown "+ImageBuildUser+":"+ImageBuildUser+" "+cfg.EnrollmentsPath()); err != nil {
		return ImageBuildEnrollResult{}, err
	}

	svc, _ := json.MarshalIndent(client.ServiceFile{Schema: client.ServiceSchema, Address: record.Address,
		ServerFingerprint: record.ServerFingerprint, Project: launchProject}, "", "  ")
	if err := writeApplianceFile(ksrv, kitchen.Machine, applianceFile{KitchenImageBuildDir + "/" + client.ServiceFileName, append(svc, '\n'), 0o644}); err != nil {
		return ImageBuildEnrollResult{}, err
	}
	script := []string{"set -e", "chown -R " + KitchenUser + ":" + KitchenUser + " " + KitchenImageBuildDir}
	for _, unit := range kitchenImageBuildUnits() {
		dir := "/etc/systemd/system/" + unit + ".d"
		script = append(script, "install -d -m 0755 "+dir,
			fmt.Sprintf("printf '[Service]\\nEnvironment=%s=%s\\n' > %s/%s", KitchenImageBuildEnv, KitchenImageBuildDir, dir, kitchenImageBuildDropIn))
	}
	script = append(script, "systemctl daemon-reload")
	if req.Restart {
		script = append(script, "systemctl try-restart "+strings.Join(kitchenImageBuildUnits(), " "))
	}
	if err := execSidecar(ksrv, kitchen.Machine, strings.Join(script, "\n")); err != nil {
		return ImageBuildEnrollResult{}, fmt.Errorf("turn the Kitchen's setting on: %w", err)
	}
	// The Kitchen's own client must reach the controller before the enrollment counts.
	if _, err := execSidecarCapture(ksrv, kitchen.Machine, fmt.Sprintf("cd "+KitchenHome+" && runuser -u %s -- %s image build service info --service %s",
		KitchenUser, KitchenSCPath, KitchenImageBuildDir)); err != nil {
		return ImageBuildEnrollResult{}, fmt.Errorf("the Kitchen does not reach the image build service at %s: %w", record.Address, err)
	}
	return ImageBuildEnrollResult{LaunchProject: launchProject, Kitchen: kitchen.Project + "/" + kitchen.Machine, ClientFingerprint: identity.Fingerprint,
		NotAfter: identity.NotAfter, Address: record.Address, ServiceDir: KitchenImageBuildDir}, nil
}

func kitchenImageBuildUnits() []string {
	return []string{KitchenWebUnit, KitchenQueueUnit, KitchenBakeUnit, KitchenSchedulerUnit}
}

// UnenrollImageBuild turns the Kitchen's setting off, so it builds in its own builder Box again, and revokes its
// enrollment. The Kitchen keeps its key pair.
func (c TenantCreator) UnenrollImageBuild(ctx context.Context, installPrefix, tenantName string, restart bool) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	tenantName = strings.ToLower(strings.TrimSpace(tenantName))
	prefix, record, err := imageBuildOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return err
	}
	if _, kitchenIncus, kitchen, err := kitchenOfTenant(server, prefix, tenantName); err == nil {
		script := []string{"set -e"}
		for _, unit := range kitchenImageBuildUnits() {
			script = append(script, "rm -f /etc/systemd/system/"+unit+".d/"+kitchenImageBuildDropIn)
		}
		script = append(script, "rm -f "+KitchenImageBuildDir+"/"+client.ServiceFileName, "systemctl daemon-reload")
		if restart {
			script = append(script, "systemctl try-restart "+strings.Join(kitchenImageBuildUnits(), " "))
		}
		if err := execSidecar(server.UseProject(kitchenIncus), kitchen.Machine, strings.Join(script, "\n")); err != nil {
			return fmt.Errorf("turn the Kitchen's setting off: %w", err)
		}
		if record != nil {
			cserv, err := naming.V2ProjectName(prefix, tenantName, record.Project)
			if err != nil {
				return err
			}
			cfg := controller.Config{DataDir: ImageBuildDataDir}
			launchProject := orDefaultStr(kitchen.LaunchProject, KitchenDefaultLaunchProject)
			csrv := server.UseProject(cserv)
			current, err := execSidecarCapture(csrv, record.Machine, "cat "+cfg.EnrollmentsPath()+" 2>/dev/null || true")
			if err != nil {
				return err
			}
			var file controller.EnrollmentFile
			if json.Unmarshal([]byte(current), &file) == nil && file.Schema == controller.EnrollmentsSchema {
				file, _ = file.Remove(launchProject, "")
				data, _ := json.MarshalIndent(file, "", "  ")
				if err := writeApplianceFile(csrv, record.Machine, applianceFile{cfg.EnrollmentsPath(), append(data, '\n'), 0o600}); err != nil {
					return err
				}
				return execSidecar(csrv, record.Machine, "chown "+ImageBuildUser+":"+ImageBuildUser+" "+cfg.EnrollmentsPath())
			}
		}
		return nil
	}
	return nil
}

// ImageBuildStatus is the service as the record and Incus see it.
type ImageBuildStatus struct {
	Record      *ImageBuildRecord       `json:"record"`
	State       string                  `json:"state"`
	Workers     []string                `json:"workers"`
	Enrollments []controller.Enrollment `json:"enrollments"`
	Network     map[string]string       `json:"network,omitempty"`
	Egress      []api.NetworkACLRule    `json:"egress,omitempty"`
}

// ImageBuildStatus reads a tenant's image build service without changing it.
func (c TenantCreator) ImageBuildStatus(ctx context.Context, installPrefix, tenantName string) (ImageBuildStatus, error) {
	raw, server, err := c.rawServer()
	if err != nil {
		return ImageBuildStatus{}, err
	}
	tenantName = strings.ToLower(strings.TrimSpace(tenantName))
	prefix, record, err := imageBuildOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return ImageBuildStatus{}, err
	}
	if record == nil {
		return ImageBuildStatus{}, fmt.Errorf("tenant %s has no image build service", tenantName)
	}
	st := ImageBuildStatus{Record: record, Workers: []string{}, Enrollments: []controller.Enrollment{}}
	cserv, err := naming.V2ProjectName(prefix, tenantName, record.Project)
	if err != nil {
		return st, err
	}
	csrv := server.UseProject(cserv)
	if state, _, err := csrv.GetInstanceState(record.Machine); err == nil {
		st.State = state.Status
		if out, err := execSidecarCapture(csrv, record.Machine, "cat "+(controller.Config{DataDir: ImageBuildDataDir}).EnrollmentsPath()+" 2>/dev/null || true"); err == nil {
			var file controller.EnrollmentFile
			if json.Unmarshal([]byte(out), &file) == nil {
				st.Enrollments = append(st.Enrollments, file.Enrollments...)
			}
		}
	} else {
		st.State = "missing"
	}
	if names, err := raw.UseProject(record.BuildProject).GetInstanceNames(api.InstanceTypeAny); err == nil {
		st.Workers = append(st.Workers, names...)
	}
	if n, _, err := raw.UseProject("default").GetNetwork(record.Network); err == nil {
		st.Network = n.Config
	}
	if a, _, err := raw.UseProject("default").GetNetworkACL(record.ACL); err == nil {
		st.Egress = a.Egress
	}
	return st, nil
}

// DestroyImageBuild removes the controller Machine, every worker and the worker image, the build project, the
// network, the ACL, the controller's certificate and the record. The Kitchen's setting goes first.
func (c TenantCreator) DestroyImageBuild(ctx context.Context, installPrefix, tenantName string) error {
	raw, server, err := c.rawServer()
	if err != nil {
		return err
	}
	tenantName = strings.ToLower(strings.TrimSpace(tenantName))
	prefix, record, err := imageBuildOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return err
	}
	if record == nil {
		return fmt.Errorf("tenant %s has no image build service", tenantName)
	}
	if err := c.UnenrollImageBuild(ctx, prefix, tenantName, true); err != nil {
		return err
	}
	cserv, err := naming.V2ProjectName(prefix, tenantName, record.Project)
	if err != nil {
		return err
	}
	controllerSrv := &ImageBuildWorkers{server: raw.UseProject(cserv)}
	if err := controllerSrv.Delete(ctx, record.Machine); err != nil {
		return fmt.Errorf("delete %s: %w", record.Machine, err)
	}
	bsrv := raw.UseProject(record.BuildProject)
	workers := &ImageBuildWorkers{server: bsrv}
	if names, err := bsrv.GetInstanceNames(api.InstanceTypeAny); err == nil {
		for _, name := range names {
			if err := workers.Delete(ctx, name); err != nil {
				return err
			}
		}
	}
	if fps, err := bsrv.GetImageFingerprints(); err == nil {
		for _, fp := range fps {
			if op, err := bsrv.DeleteImage(fp); err == nil {
				_ = op.Wait()
			}
		}
	}
	if err := raw.DeleteProject(record.BuildProject); err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return fmt.Errorf("delete the project %s: %w", record.BuildProject, err)
	}
	def := raw.UseProject("default")
	if err := def.DeleteNetwork(record.Network); err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return fmt.Errorf("delete the network %s: %w", record.Network, err)
	}
	if err := def.DeleteNetworkACL(record.ACL); err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return fmt.Errorf("delete the ACL %s: %w", record.ACL, err)
	}
	if record.Certificate != "" {
		if _, err := c.kitchenTrust().RemoveKitchenCertificate(ctx, record.Certificate, ""); err != nil {
			return err
		}
	}
	return c.storeImageBuildRecord(server, prefix, tenantName, nil)
}
