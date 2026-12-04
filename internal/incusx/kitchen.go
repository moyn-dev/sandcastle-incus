package incusx

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"net"
	"net/http"
	"sort"
	"strings"

	"github.com/lxc/incus/v6/shared/api"
	localtls "github.com/lxc/incus/v6/shared/tls"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

// The Kitchen (kitchen/CONTEXT.md) runs as an ordinary Machine in a project of
// a Shared Tenant, not in the infra project: that is what lets a Machine
// Tunnel, the project profile and `sc` apply to it unchanged.
const (
	KitchenDefaultServicesProject = "services"
	KitchenDefaultMachine         = "kitchen"
	KitchenDefaultLaunchProject   = "boxes"
	KitchenDefaultMachineImage    = "images:debian/13/cloud"
	KitchenDefaultBoxImage        = "kitchen-box-latest"

	// KitchenPort is where the web server listens inside its Machine. It
	// binds loopback only: the Machine Tunnel's connector runs beside it.
	KitchenPort = 8080

	KitchenUser       = "kitchen"
	KitchenHome       = "/var/lib/kitchen"
	KitchenWorkDir    = KitchenHome + "/app"
	KitchenDataDir    = KitchenHome + "/data"
	KitchenBinaryPath = "/usr/local/bin/kitchen"
	// KitchenSandcastlePath is the fat binary; KitchenSCPath is its `sc` name,
	// which is what selects the user CLI.
	KitchenSandcastlePath = "/usr/local/bin/sandcastle"
	KitchenSCPath         = "/usr/local/bin/sc"
	KitchenEnvPath        = "/etc/kitchen/env"
	// KitchenAppKeyPath holds APP_KEY alone. It is generated on the Machine
	// once and never rewritten, so sessions and encrypted Repository secrets
	// survive every later deploy.
	KitchenAppKeyPath = "/etc/kitchen/app.key"

	KitchenWebUnit            = "kitchen-web.service"
	KitchenQueueUnit          = "kitchen-queue.service"
	KitchenSchedulerUnit      = "kitchen-scheduler.service"
	KitchenSchedulerTimerUnit = "kitchen-scheduler.timer"

	kitchenSSHKeyPath     = KitchenHome + "/.ssh/sandcastle_ed25519"
	kitchenSandcastleDir  = KitchenHome + "/.config/sandcastle"
	kitchenIncusDir       = kitchenSandcastleDir + "/incus"
	kitchenClientCertPath = kitchenIncusDir + "/client.crt"
	kitchenClientKeyPath  = kitchenIncusDir + "/client.key"
)

// KitchenSettings is what the operator tells the Kitchen at deploy. It lands
// in the Kitchen's environment file.
type KitchenSettings struct {
	GitHubOrg           string
	GitHubClientID      string
	GitHubClientSecret  string
	Admins              []string
	SimulateGitHubToken string
	BoxImage            string
}

// KitchenBinaries is the pair a Kitchen Machine runs, for one architecture.
type KitchenBinaries struct {
	Kitchen []byte
	SC      []byte
	// Version is the release tag the pair came from; "" for local files.
	Version string
}

type KitchenDeployRequest struct {
	InstallPrefix   string
	Tenant          string
	ServicesProject string
	Machine         string
	MachineImage    string
	LaunchProject   string
	// Hostname is the Kitchen's public hostname; AuthHostname is the
	// install's, from which `sc` on the Machine derives the Install Name.
	Hostname     string
	AuthHostname string
	// IncusAddress overrides where `sc` on the Machine reaches the host's
	// Incus API. Empty means the tenant gateway and the host's listener port.
	IncusAddress string
	Settings     KitchenSettings
	// Binaries is asked once the Machine exists, because only then is its
	// architecture known.
	Binaries func(arch string) (KitchenBinaries, error)
}

type KitchenDeployResult struct {
	Tenant             string   `json:"tenant"`
	Project            string   `json:"project"`
	IncusProject       string   `json:"incusProject"`
	Machine            string   `json:"machine"`
	LaunchProject      string   `json:"launchProject"`
	LaunchIncusProject string   `json:"launchIncusProject"`
	LaunchPath         string   `json:"launchPath"`
	Hostname           string   `json:"hostname"`
	Architecture       string   `json:"architecture"`
	Fingerprint        string   `json:"certificateFingerprint"`
	CreatedProjects    []string `json:"createdProjects,omitempty"`
	// Changed names what this run changed. It is empty when the deploy had
	// already converged.
	Changed []string `json:"changed,omitempty"`
	// TunnelHostnames are the Machine Tunnel hostnames the Machine records,
	// pending ones included.
	TunnelHostnames        []string `json:"tunnelHostnames,omitempty"`
	TunnelPendingHostnames []string `json:"tunnelPendingHostnames,omitempty"`
	Health                 string   `json:"health"`
}

// kitchenPlan is everything a deploy derives before it touches the Machine.
type kitchenPlan struct {
	Prefix               string
	Tenant               string
	ServicesProject      string
	ServicesIncusProject string
	LaunchProject        string
	LaunchIncusProject   string
	Machine              string
	MachineImage         string
	Hostname             string
	AuthURL              string
	// Remote is the Incus remote `sc` on the Machine uses, named after the
	// Tenant DNS Suffix as `sc login` names it.
	Remote       string
	LaunchPath   string
	IncusAddress string
	// ServerCertificate is the host's Incus certificate, pinned on the
	// Machine because the gateway address carries no public certificate.
	ServerCertificate string
	CertificateName   string
}

func planKitchen(server TenantCreateServer, req KitchenDeployRequest) (kitchenPlan, error) {
	plan := kitchenPlan{
		Prefix:          normalizeInstallPrefix(req.InstallPrefix),
		Tenant:          strings.ToLower(strings.TrimSpace(req.Tenant)),
		ServicesProject: orDefaultStr(strings.TrimSpace(req.ServicesProject), KitchenDefaultServicesProject),
		LaunchProject:   orDefaultStr(strings.TrimSpace(req.LaunchProject), KitchenDefaultLaunchProject),
		Machine:         orDefaultStr(strings.TrimSpace(req.Machine), KitchenDefaultMachine),
		MachineImage:    orDefaultStr(strings.TrimSpace(req.MachineImage), KitchenDefaultMachineImage),
		Hostname:        strings.ToLower(strings.TrimSuffix(strings.TrimSpace(req.Hostname), ".")),
	}
	if plan.Tenant == "" {
		return kitchenPlan{}, fmt.Errorf("the Shared Tenant is required")
	}
	if !isValidDNSName(plan.Hostname) {
		return kitchenPlan{}, fmt.Errorf("the Kitchen's hostname %q is not a DNS name", req.Hostname)
	}
	if plan.ServicesProject == plan.LaunchProject {
		return kitchenPlan{}, fmt.Errorf("the Kitchen's Machine cannot live in the Launch Project %q: its credential could then change its own Machine", plan.LaunchProject)
	}
	if err := naming.ValidateMachineName(plan.Machine); err != nil {
		return kitchenPlan{}, err
	}
	for _, project := range []string{plan.ServicesProject, plan.LaunchProject} {
		if err := naming.ValidateNewProjectName(project); err != nil {
			return kitchenPlan{}, err
		}
	}
	authHost := kitchenHostOnly(req.AuthHostname)
	if authHost == "" {
		return kitchenPlan{}, fmt.Errorf("the install's Auth Hostname is required: `sc` on the Kitchen's Machine names the Launch Project by it")
	}
	plan.AuthURL = "https://" + authHost
	_, infra, _, err := tenantV2Infra(server, plan.Prefix, plan.Tenant)
	if err != nil {
		return kitchenPlan{}, fmt.Errorf("Shared Tenant %q: %w", plan.Tenant, err)
	}
	if prefix := strings.TrimSpace(infra.Config[keyV2Prefix]); prefix != "" {
		plan.Prefix = prefix
	}
	if plan.ServicesIncusProject, err = naming.V2ProjectName(plan.Prefix, plan.Tenant, plan.ServicesProject); err != nil {
		return kitchenPlan{}, err
	}
	if plan.LaunchIncusProject, err = naming.V2ProjectName(plan.Prefix, plan.Tenant, plan.LaunchProject); err != nil {
		return kitchenPlan{}, err
	}
	plan.Remote = usertrust.RemoteNameForSuffix(orDefaultStr(strings.TrimSpace(infra.Config[keyV2Suffix]), plan.Tenant))
	installName := usertrust.InstallLabelFromAuthHostname(strings.SplitN(authHost, ".", 2)[0])
	plan.LaunchPath = "/" + installName + "/" + plan.Tenant + "/" + plan.LaunchProject
	plan.CertificateName = KitchenCertificateName(plan.Prefix, plan.Tenant)

	plan.IncusAddress = strings.TrimSpace(req.IncusAddress)
	if plan.IncusAddress == "" {
		gateway, err := gatewayIPFromCIDR(infra.Config[keyV2CIDR])
		if err != nil {
			return kitchenPlan{}, fmt.Errorf("tenant %q has no private network to reach Incus over (pass the Incus address): %w", plan.Tenant, err)
		}
		plan.IncusAddress = "https://" + net.JoinHostPort(gateway, hostIncusPort(server))
	}
	if reader, ok := server.(serverConfigReader); ok {
		if info, _, err := reader.GetServer(); err == nil && info != nil {
			plan.ServerCertificate = info.Environment.Certificate
		}
	}
	return plan, nil
}

// KitchenCertificateName is the trust entry of a Kitchen's credential. It
// deliberately lacks the `sandcastle-` prefix of a user's certificate, so no
// name-based user grant ever widens it.
func KitchenCertificateName(prefix, tenant string) string {
	return "kitchen-" + normalizeInstallPrefix(prefix) + "-" + tenant
}

func kitchenHostOnly(raw string) string {
	host := strings.ToLower(strings.TrimSpace(raw))
	host = strings.TrimPrefix(strings.TrimPrefix(host, "https://"), "http://")
	if idx := strings.IndexAny(host, "/:"); idx >= 0 {
		host = host[:idx]
	}
	return strings.TrimSuffix(host, ".")
}

// kitchenEnvValue quotes a value for a systemd EnvironmentFile. Inside double
// quotes systemd reads backslash escapes, so those two characters are escaped
// and a line break, which would end the assignment, is dropped.
func kitchenEnvValue(value string) string {
	value = strings.NewReplacer("\n", "", "\r", "", `\`, `\\`, `"`, `\"`).Replace(value)
	return `"` + value + `"`
}

// kitchenEnv renders the Kitchen's environment file. APP_KEY is not in it: it
// lives in KitchenAppKeyPath, which a deploy never rewrites.
func kitchenEnv(plan kitchenPlan, settings KitchenSettings) string {
	admins := make([]string, 0, len(settings.Admins))
	for _, admin := range settings.Admins {
		if admin = strings.TrimSpace(admin); admin != "" {
			admins = append(admins, admin)
		}
	}
	lines := []struct{ key, value string }{
		{"APP_NAME", "Kitchen"},
		{"APP_ENV", "production"},
		{"APP_DEBUG", "false"},
		{"APP_URL", "https://" + plan.Hostname},
		{"SERVER_HOST", "127.0.0.1"},
		{"SERVER_PORT", fmt.Sprint(KitchenPort)},
		{"LOG_CHANNEL", "stderr"},
		{"LOG_LEVEL", "info"},
		{"DB_CONNECTION", "sqlite"},
		{"DATABASE_URL", "sqlite://" + KitchenDataDir + "/kitchen.sqlite?mode=rwc"},
		{"SESSION_DRIVER", "database"},
		{"CACHE_STORE", "database"},
		{"QUEUE_CONNECTION", "database"},
		{"INERTIA_SSR", "false"},
		{"KITCHEN_SC_BIN", KitchenSCPath},
		{"KITCHEN_LAUNCH_PROJECT", plan.LaunchPath},
		{"KITCHEN_GITHUB_ORG", strings.TrimSpace(settings.GitHubOrg)},
		{"KITCHEN_GITHUB_CLIENT_ID", strings.TrimSpace(settings.GitHubClientID)},
		{"KITCHEN_GITHUB_CLIENT_SECRET", strings.TrimSpace(settings.GitHubClientSecret)},
		{"KITCHEN_ADMINS", strings.Join(admins, ",")},
		{"KITCHEN_SIMULATE_GITHUB_TOKEN", strings.TrimSpace(settings.SimulateGitHubToken)},
		{"KITCHEN_BOX_IMAGE", orDefaultStr(strings.TrimSpace(settings.BoxImage), KitchenDefaultBoxImage)},
	}
	var b strings.Builder
	for _, line := range lines {
		b.WriteString(line.key + "=" + kitchenEnvValue(line.value) + "\n")
	}
	return b.String()
}

func kitchenServiceUnit(description, command string) string {
	return "[Unit]\n" +
		"Description=" + description + "\n" +
		"After=network-online.target\n" +
		"Wants=network-online.target\n\n" +
		"[Service]\n" +
		"User=" + KitchenUser + "\n" +
		"Group=" + KitchenUser + "\n" +
		"WorkingDirectory=" + KitchenWorkDir + "\n" +
		"EnvironmentFile=" + KitchenEnvPath + "\n" +
		"EnvironmentFile=" + KitchenAppKeyPath + "\n" +
		"ExecStart=" + command + "\n" +
		"Restart=always\n" +
		"RestartSec=2\n" +
		"TimeoutStopSec=30\n\n" +
		"[Install]\n" +
		"WantedBy=multi-user.target\n"
}

func kitchenWebUnit() string {
	return kitchenServiceUnit("Sandcastle Kitchen (web server)", KitchenBinaryPath)
}

func kitchenQueueUnit() string {
	return kitchenServiceUnit("Sandcastle Kitchen (queue worker)", KitchenBinaryPath+" queue:work")
}

// The framework's scheduler is `schedule:run` once a minute; a timer stands in
// for the cron entry its deployment guide names.
func kitchenSchedulerUnit() string {
	return "[Unit]\n" +
		"Description=Sandcastle Kitchen (scheduled tasks)\n\n" +
		"[Service]\n" +
		"Type=oneshot\n" +
		"User=" + KitchenUser + "\n" +
		"Group=" + KitchenUser + "\n" +
		"WorkingDirectory=" + KitchenWorkDir + "\n" +
		"EnvironmentFile=" + KitchenEnvPath + "\n" +
		"EnvironmentFile=" + KitchenAppKeyPath + "\n" +
		"ExecStart=" + KitchenBinaryPath + " schedule:run\n"
}

func kitchenSchedulerTimerUnit() string {
	return "[Unit]\n" +
		"Description=Sandcastle Kitchen (scheduler, every minute)\n\n" +
		"[Timer]\n" +
		"OnCalendar=minutely\n" +
		"AccuracySec=1s\n\n" +
		"[Install]\n" +
		"WantedBy=timers.target\n"
}

// kitchenSandcastleConfig is the user config of `sc` for the service user: it
// names the Launch Project as the current project, and records the install so
// that the Launch Project's Sandcastle Path resolves. It holds no auth token:
// the certificate is the credential.
func kitchenSandcastleConfig(plan kitchenPlan) string {
	return "tenant: " + plan.Tenant + "\n" +
		"project: " + plan.LaunchProject + "\n" +
		"remote: " + plan.Remote + "\n" +
		"installs:\n  " + plan.Remote + ": " + plan.AuthURL + "\n" +
		"remote_tenants:\n  " + plan.Remote + ": " + plan.Tenant + "\n" +
		"skill_reminder: \"off\"\n"
}

func kitchenIncusConfig(plan kitchenPlan) string {
	return "default-remote: " + plan.Remote + "\n" +
		"remotes:\n" +
		"  " + plan.Remote + ":\n" +
		"    addr: " + plan.IncusAddress + "\n" +
		"    auth_type: tls\n" +
		"    project: " + plan.LaunchIncusProject + "\n" +
		"    protocol: incus\n" +
		"    public: false\n"
}

// kitchenSetupScript makes the service user, its directories and its SSH key.
// The SSH private key is made on the Machine and never leaves it.
func kitchenSetupScript(machine string) string {
	return strings.Join([]string{
		"set -eu",
		`i=0; while [ $i -lt 120 ]; do case "$(systemctl is-system-running 2>/dev/null)" in running|degraded) break;; esac; i=$((i+1)); sleep 1; done`,
		// A new Machine runs cloud-init first; it makes the login user and sshd.
		"if command -v cloud-init >/dev/null 2>&1; then cloud-init status --wait >/dev/null 2>&1 || true; fi",
		"id " + KitchenUser + " >/dev/null 2>&1 || useradd --system --create-home --home-dir " + KitchenHome + " --shell /bin/bash " + KitchenUser,
		"install -d -m 0755 /etc/kitchen",
		"install -d -m 0750 -o " + KitchenUser + " -g " + KitchenUser + " " + KitchenHome + " " + KitchenWorkDir + " " + KitchenDataDir,
		"install -d -m 0700 -o " + KitchenUser + " -g " + KitchenUser + " " + KitchenHome + "/.ssh " + KitchenHome + "/.config " + kitchenSandcastleDir + " " + kitchenIncusDir + " " + kitchenIncusDir + "/servercerts",
		"[ -f " + kitchenSSHKeyPath + " ] || runuser -u " + KitchenUser + " -- ssh-keygen -q -t ed25519 -N '' -C " + KitchenUser + "@" + machine + " -f " + kitchenSSHKeyPath,
	}, "\n")
}

func kitchenOwnershipScript() string {
	return strings.Join([]string{
		"set -eu",
		"ln -sfn " + KitchenSandcastlePath + " " + KitchenSCPath,
		"chown -R " + KitchenUser + ":" + KitchenUser + " " + KitchenHome + "/.config " + KitchenHome + "/.ssh",
	}, "\n")
}

// kitchenAppKeyScript generates APP_KEY once. It prints "generated" when it
// did, and nothing on every later run.
func kitchenAppKeyScript(hostname string) string {
	return strings.Join([]string{
		"set -eu",
		"[ -s " + KitchenAppKeyPath + " ] && exit 0",
		"umask 077",
		"key=$(cd " + KitchenWorkDir + " && runuser -u " + KitchenUser + " -- env -i PATH=/usr/bin:/bin APP_ENV=production APP_URL=https://" + hostname + " " + KitchenBinaryPath + " key:generate --show)",
		`[ -n "$key" ] || { echo "kitchen key:generate printed no key" >&2; exit 1; }`,
		`printf 'APP_KEY="%s"\n' "$key" > ` + KitchenAppKeyPath + ".new",
		"mv -f " + KitchenAppKeyPath + ".new " + KitchenAppKeyPath,
		"echo generated",
	}, "\n")
}

// kitchenMigrateScript runs the migrations as a transient unit, so they read
// the same environment files, the same way, as the web server will.
func kitchenMigrateScript() string {
	return "systemd-run --quiet --wait --collect --pipe" +
		" -p User=" + KitchenUser + " -p Group=" + KitchenUser +
		" -p WorkingDirectory=" + KitchenWorkDir +
		" -p EnvironmentFile=" + KitchenEnvPath +
		" -p EnvironmentFile=" + KitchenAppKeyPath +
		" " + KitchenBinaryPath + " migrate --force"
}

// kitchenEnsureRunningScript starts what is not running and restarts nothing.
func kitchenEnsureRunningScript() string {
	units := []string{KitchenWebUnit, KitchenQueueUnit, KitchenSchedulerTimerUnit}
	lines := []string{"set -e", "systemctl enable --now " + strings.Join(units, " ") + " >/dev/null 2>&1"}
	for _, unit := range units {
		lines = append(lines, "systemctl is-active "+unit+" >/dev/null")
	}
	return strings.Join(lines, "\n")
}

// kitchenHealthScript asks /healthz on the loopback listener and prints the
// answer's body. With APP_ENV=production the Kitchen answers only its own
// host, so the probe sends it. bash's /dev/tcp keeps the probe free of curl,
// which a stock image may lack.
func kitchenHealthScript(hostname string, attempts int) string {
	probe := fmt.Sprintf(`exec 3<>/dev/tcp/127.0.0.1/%d && printf "GET /healthz HTTP/1.0\r\nHost: %s\r\n\r\n" >&3 && cat <&3`, KitchenPort, hostname)
	return strings.Join([]string{
		"i=0",
		fmt.Sprintf("while [ $i -lt %d ]; do", attempts),
		"  out=$(bash -c '" + probe + "' 2>/dev/null || true)",
		`  case "$out" in *'"status":"ok"'*) printf '%s\n' "$out" | tail -n 1; exit 0;; esac`,
		"  i=$((i+1)); sleep 1",
		"done",
		`echo "the Kitchen did not answer /healthz as ` + hostname + `" >&2`,
		"exit 1",
	}, "\n")
}

// kitchenFile is a file a deploy keeps identical on the Machine. restart says
// whether the units must restart when it changes.
type kitchenFile struct {
	applianceFile
	restart bool
}

func kitchenFiles(plan kitchenPlan, settings KitchenSettings, binaries KitchenBinaries) []kitchenFile {
	files := []kitchenFile{
		{applianceFile{KitchenBinaryPath, binaries.Kitchen, 0o755}, true},
		{applianceFile{KitchenSandcastlePath, binaries.SC, 0o755}, false},
		{applianceFile{KitchenEnvPath, []byte(kitchenEnv(plan, settings)), 0o600}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenWebUnit, []byte(kitchenWebUnit()), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenQueueUnit, []byte(kitchenQueueUnit()), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenSchedulerUnit, []byte(kitchenSchedulerUnit()), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenSchedulerTimerUnit, []byte(kitchenSchedulerTimerUnit()), 0o644}, true},
		{applianceFile{kitchenSandcastleDir + "/config.yml", []byte(kitchenSandcastleConfig(plan)), 0o600}, false},
		{applianceFile{kitchenIncusDir + "/config.yml", []byte(kitchenIncusConfig(plan)), 0o600}, false},
	}
	if strings.TrimSpace(plan.ServerCertificate) != "" {
		files = append(files, kitchenFile{applianceFile{kitchenIncusDir + "/servercerts/" + plan.Remote + ".crt", []byte(plan.ServerCertificate), 0o644}, false})
	}
	return files
}

// syncKitchenFiles writes the files whose content on the Machine differs and
// returns their paths. One exec reads every checksum.
func syncKitchenFiles(server applianceFileServer, instance string, files []kitchenFile) (changed []string, restart bool, err error) {
	paths := make([]string, 0, len(files))
	for _, f := range files {
		paths = append(paths, "'"+f.path+"'")
	}
	out, err := execSidecarCapture(server, instance, "sha256sum "+strings.Join(paths, " ")+" 2>/dev/null || true")
	if err != nil {
		return nil, false, fmt.Errorf("read the Kitchen's files: %w", err)
	}
	have := map[string]string{}
	for _, line := range strings.Split(out, "\n") {
		if fields := strings.Fields(line); len(fields) == 2 {
			have[strings.TrimPrefix(fields[1], "*")] = fields[0]
		}
	}
	for _, f := range files {
		sum := sha256.Sum256(f.content)
		if have[f.path] == hex.EncodeToString(sum[:]) {
			continue
		}
		if err := writeApplianceFile(server, instance, f.applianceFile); err != nil {
			return nil, false, fmt.Errorf("write %s: %w", f.path, err)
		}
		changed = append(changed, f.path)
		restart = restart || f.restart
	}
	return changed, restart, nil
}

// setKitchenInstanceConfig sets the given instance config keys and reports whether
// any of them changed.
func setKitchenInstanceConfig(server instanceConfigServer, instance string, values map[string]string) (bool, error) {
	inst, etag, err := server.GetInstance(instance)
	if err != nil {
		return false, fmt.Errorf("read instance %s: %w", instance, err)
	}
	put := inst.Writable()
	if put.Config == nil {
		put.Config = map[string]string{}
	}
	changed := false
	for key, value := range values {
		if put.Config[key] != value {
			put.Config[key] = value
			changed = true
		}
	}
	if !changed {
		return false, nil
	}
	op, err := server.UpdateInstance(instance, put, etag)
	if err != nil {
		return false, fmt.Errorf("update instance %s: %w", instance, err)
	}
	if err := op.Wait(); err != nil {
		return false, fmt.Errorf("wait for instance %s update: %w", instance, err)
	}
	return true, nil
}

// kitchenTrust returns a trust manager on the same Incus connection.
func (c TenantCreator) kitchenTrust() TrustManager {
	switch server := c.Server.(type) {
	case sdkTenantCreateServer:
		return TrustManager{Server: server.inner}
	case TrustServer:
		return TrustManager{Server: server}
	}
	return TrustManager{Remote: c.Remote, ConfigPath: c.ConfigPath}
}

// DeployKitchen brings a Kitchen up, or converges an existing one: the Launch
// Project and the services project, the Machine, both binaries, the
// environment and the units, and the Kitchen's own credential. Every step
// checks before it writes, so a second run changes nothing.
func (c TenantCreator) DeployKitchen(ctx context.Context, req KitchenDeployRequest) (KitchenDeployResult, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return KitchenDeployResult{}, err
	}
	if req.Binaries == nil {
		return KitchenDeployResult{}, fmt.Errorf("the Kitchen's binaries are required")
	}
	plan, err := planKitchen(server, req)
	if err != nil {
		return KitchenDeployResult{}, err
	}
	result := KitchenDeployResult{
		Tenant:             plan.Tenant,
		Project:            plan.ServicesProject,
		IncusProject:       plan.ServicesIncusProject,
		Machine:            plan.Machine,
		LaunchProject:      plan.LaunchProject,
		LaunchIncusProject: plan.LaunchIncusProject,
		LaunchPath:         plan.LaunchPath,
		Hostname:           plan.Hostname,
	}
	changed := func(what string) { result.Changed = append(result.Changed, what) }

	for _, project := range []struct{ short, incus string }{
		{plan.LaunchProject, plan.LaunchIncusProject},
		{plan.ServicesProject, plan.ServicesIncusProject},
	} {
		if _, _, err := server.GetProject(project.incus); err == nil {
			continue
		} else if !api.StatusErrorCheck(err, http.StatusNotFound) {
			return result, fmt.Errorf("get project %s: %w", project.incus, err)
		}
		c.log("create project " + project.short + " of tenant " + plan.Tenant)
		if _, err := c.CreateProjectV2(ctx, plan.Prefix, plan.Tenant, project.short); err != nil {
			return result, fmt.Errorf("create project %s: %w", project.short, err)
		}
		result.CreatedProjects = append(result.CreatedProjects, project.short)
		changed("project " + project.short)
	}

	ensured, err := c.EnsureMachineV2(ctx, CreateMachineV2Request{
		IncusProject: plan.ServicesIncusProject,
		Name:         plan.Machine,
		Image:        plan.MachineImage,
	})
	if err != nil {
		return result, err
	}
	psrv := server.UseProject(plan.ServicesIncusProject)
	if ensured.Created {
		changed("machine " + plan.Machine)
		// The kind is stamped at once, so a deploy that fails later is
		// still recognised as this Kitchen by the next run.
		if _, err := setKitchenInstanceConfig(psrv, plan.Machine, map[string]string{meta.KeyKind: meta.KindKitchen, meta.KeyTenant: plan.Tenant}); err != nil {
			return result, err
		}
	} else if ensured.Started {
		changed("machine " + plan.Machine + " started")
	}
	instance, _, err := psrv.GetInstance(plan.Machine)
	if err != nil {
		return result, fmt.Errorf("get machine %s: %w", plan.Machine, err)
	}
	if instance.Config[meta.KeyKind] != meta.KindKitchen {
		return result, fmt.Errorf("machine %s in project %s exists and is not a Kitchen; pick another machine name", plan.Machine, plan.ServicesProject)
	}
	result.Architecture = downloadArch(instance.Architecture)
	if result.Architecture == "" {
		return result, fmt.Errorf("machine %s reports the architecture %q, for which there is no Kitchen", plan.Machine, instance.Architecture)
	}
	binaries, err := req.Binaries(result.Architecture)
	if err != nil {
		return result, err
	}
	if len(binaries.Kitchen) == 0 || len(binaries.SC) == 0 {
		return result, fmt.Errorf("the Kitchen binary and the sc binary are both required")
	}

	c.log("prepare the service user on " + plan.Machine)
	if err := execSidecar(psrv, plan.Machine, kitchenSetupScript(plan.Machine)); err != nil {
		return result, fmt.Errorf("prepare the Kitchen's machine: %w", err)
	}

	c.log("install the Kitchen, sc, the environment and the units")
	written, restart, err := syncKitchenFiles(psrv, plan.Machine, kitchenFiles(plan, req.Settings, binaries))
	if err != nil {
		return result, err
	}
	result.Changed = append(result.Changed, written...)

	certificate, minted, err := ensureKitchenCertificate(psrv, plan.Machine)
	if err != nil {
		return result, err
	}
	if minted {
		changed("certificate")
	}
	if result.Fingerprint, err = certificatePEMFingerprint(certificate); err != nil {
		return result, err
	}
	if err := execSidecar(psrv, plan.Machine, kitchenOwnershipScript()); err != nil {
		return result, fmt.Errorf("set the Kitchen's file ownership: %w", err)
	}

	c.log("scope the Kitchen's certificate to " + plan.LaunchIncusProject)
	trusted, err := c.kitchenTrust().EnsureScopedCertificate(ctx, certificate, plan.CertificateName,
		"Sandcastle Kitchen of tenant "+plan.Tenant, []string{plan.LaunchIncusProject})
	if err != nil {
		return result, err
	}
	if trusted {
		changed("trust " + plan.CertificateName)
	}

	added, err := c.ensureKitchenSSHKey(ctx, server, psrv, plan)
	if err != nil {
		return result, err
	}
	if added {
		changed("tenant ssh key")
	}

	generated, err := execSidecarCapture(psrv, plan.Machine, kitchenAppKeyScript(plan.Hostname))
	if err != nil {
		return result, fmt.Errorf("generate APP_KEY: %w", err)
	}
	if strings.TrimSpace(generated) != "" {
		changed("APP_KEY")
		restart = true
	}

	if restart {
		c.log("migrate the Kitchen's database")
		if err := execSidecar(psrv, plan.Machine, kitchenMigrateScript()); err != nil {
			return result, fmt.Errorf("kitchen migrate --force: %w", err)
		}
		c.log("start " + KitchenWebUnit + ", " + KitchenQueueUnit + " and " + KitchenSchedulerTimerUnit)
		if err := execSidecar(psrv, plan.Machine, applianceStartScript(nil, KitchenWebUnit, KitchenQueueUnit, KitchenSchedulerTimerUnit)); err != nil {
			return result, fmt.Errorf("start the Kitchen's units: %w", err)
		}
	} else if err := execSidecar(psrv, plan.Machine, kitchenEnsureRunningScript()); err != nil {
		return result, fmt.Errorf("the Kitchen's units are not running: %w", err)
	}

	stamps := map[string]string{
		meta.KeyKind:                 meta.KindKitchen,
		meta.KeyTenant:               plan.Tenant,
		meta.KeyKitchenHostname:      plan.Hostname,
		meta.KeyKitchenLaunchProject: plan.LaunchPath,
	}
	if version := strings.TrimSpace(binaries.Version); version != "" {
		stamps[meta.KeyBinaryVersion] = version
	}
	stamped, err := setKitchenInstanceConfig(psrv, plan.Machine, stamps)
	if err != nil {
		return result, err
	}
	if stamped {
		changed("machine metadata")
	}

	c.log("wait for /healthz as " + plan.Hostname)
	if result.Health, err = kitchenHealth(psrv, plan.Machine, plan.Hostname, 60); err != nil {
		return result, err
	}
	if instance, _, err = psrv.GetInstance(plan.Machine); err == nil {
		result.TunnelHostnames = meta.MachineTunnelHostnamesFromConfig(instance.Config)
		result.TunnelPendingHostnames = meta.ParsePublicHostnames(instance.Config[meta.KeyV2MachineTunnelPendingHostnames])
	}
	return result, nil
}

func kitchenHealth(server applianceExecServer, instance, hostname string, attempts int) (string, error) {
	out, err := execSidecarCapture(server, instance, kitchenHealthScript(hostname, attempts))
	if err != nil {
		return "", fmt.Errorf("the Kitchen's /healthz: %w (see journalctl -u %s on the machine)", err, KitchenWebUnit)
	}
	return strings.TrimSpace(out), nil
}

// ensureKitchenCertificate returns the Kitchen's Incus client certificate,
// minting the pair when the Machine has none. A pair is never replaced: the
// trust store names it by fingerprint.
func ensureKitchenCertificate(server applianceFileServer, instance string) (certificatePEM string, minted bool, err error) {
	existing, err := execSidecarCapture(server, instance, "cat "+kitchenClientCertPath+" 2>/dev/null || true")
	if err != nil {
		return "", false, fmt.Errorf("read the Kitchen's certificate: %w", err)
	}
	if strings.Contains(existing, "BEGIN CERTIFICATE") {
		return existing, false, nil
	}
	certificate, key, err := localtls.GenerateMemCert(true, false)
	if err != nil {
		return "", false, fmt.Errorf("generate the Kitchen's certificate: %w", err)
	}
	for _, f := range []applianceFile{
		{kitchenClientKeyPath, key, 0o600},
		{kitchenClientCertPath, certificate, 0o644},
	} {
		if err := writeApplianceFile(server, instance, f); err != nil {
			return "", false, fmt.Errorf("write %s: %w", f.path, err)
		}
	}
	return string(certificate), true, nil
}

// ensureKitchenSSHKey authorizes the service user's key on the tenant's new
// Machines, which is how the Kitchen connects to a Box.
func (c TenantCreator) ensureKitchenSSHKey(ctx context.Context, server TenantCreateServer, psrv applianceExecServer, plan kitchenPlan) (bool, error) {
	public, err := execSidecarCapture(psrv, plan.Machine, "cat "+kitchenSSHKeyPath+".pub")
	if err != nil {
		return false, fmt.Errorf("read the Kitchen's SSH key: %w", err)
	}
	public = strings.TrimSpace(public)
	_, infra, _, err := tenantV2Infra(server, plan.Prefix, plan.Tenant)
	if err != nil {
		return false, err
	}
	for _, key := range meta.ParseSSHKeys(infra.Config[keyV2SSHKey]) {
		if sshKeyMaterial(key) == sshKeyMaterial(public) {
			return false, nil
		}
	}
	c.log("authorize the Kitchen's SSH key on tenant " + plan.Tenant)
	if _, err := c.AddTenantSSHKeyV2(ctx, plan.Prefix, plan.Tenant, public); err != nil {
		return false, fmt.Errorf("authorize the Kitchen's SSH key: %w", err)
	}
	return true, nil
}

// UpdateKitchen is the Kitchen's part of `sc-adm update`: replace both
// binaries, migrate, restart the web server and the queue worker, stamp the
// version. The scheduler's next run picks the new binary up by itself.
func (c TenantCreator) UpdateKitchen(project, instance string, binaries KitchenBinaries) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	psrv := server.UseProject(project)
	if _, _, err := psrv.GetInstance(instance); err != nil {
		return fmt.Errorf("kitchen %s/%s: %w", project, instance, err)
	}
	c.log("push the Kitchen and sc into " + project + "/" + instance)
	for _, f := range []applianceFile{
		{KitchenBinaryPath, binaries.Kitchen, 0o755},
		{KitchenSandcastlePath, binaries.SC, 0o755},
	} {
		if err := writeApplianceFile(psrv, instance, f); err != nil {
			return fmt.Errorf("push %s into %s/%s: %w", f.path, project, instance, err)
		}
	}
	c.log("migrate the Kitchen's database")
	if err := execSidecar(psrv, instance, kitchenMigrateScript()); err != nil {
		return fmt.Errorf("kitchen migrate --force in %s/%s: %w", project, instance, err)
	}
	for _, unit := range []string{KitchenWebUnit, KitchenQueueUnit} {
		c.log("restart " + unit + " in " + instance)
		if err := execSidecar(psrv, instance, restartUnitScript(unit)); err != nil {
			return fmt.Errorf("restart %s in %s/%s: %w", unit, project, instance, err)
		}
	}
	return stampBinaryVersion(psrv, instance, binaries.Version)
}

// KitchenStatus is what `sc-adm kitchen status` reports about one Kitchen.
type KitchenStatus struct {
	Tenant          string            `json:"tenant"`
	IncusProject    string            `json:"incusProject"`
	Machine         string            `json:"machine"`
	State           string            `json:"state"`
	Hostname        string            `json:"hostname"`
	LaunchPath      string            `json:"launchPath"`
	BinaryVersion   string            `json:"binaryVersion"`
	Units           map[string]string `json:"units,omitempty"`
	Health          string            `json:"health,omitempty"`
	HealthError     string            `json:"healthError,omitempty"`
	TunnelHostnames []string          `json:"tunnelHostnames,omitempty"`
	// CredentialProjects are the Incus projects the Kitchen's certificate may
	// touch; empty when the certificate is not trusted.
	CredentialProjects []string `json:"credentialProjects"`
}

// KitchenStatus reads a Kitchen without changing it.
func (c TenantCreator) KitchenStatus(ctx context.Context, project, instance string) (KitchenStatus, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return KitchenStatus{}, err
	}
	psrv := server.UseProject(project)
	inst, _, err := psrv.GetInstance(instance)
	if err != nil {
		return KitchenStatus{}, fmt.Errorf("kitchen %s/%s: %w", project, instance, err)
	}
	status := KitchenStatus{
		Tenant:             inst.Config[meta.KeyTenant],
		IncusProject:       project,
		Machine:            instance,
		State:              inst.Status,
		Hostname:           inst.Config[meta.KeyKitchenHostname],
		LaunchPath:         inst.Config[meta.KeyKitchenLaunchProject],
		BinaryVersion:      inst.Config[meta.KeyBinaryVersion],
		TunnelHostnames:    meta.MachineTunnelHostnamesFromConfig(inst.Config),
		CredentialProjects: []string{},
	}
	if inst.StatusCode != api.Running {
		return status, nil
	}
	units := []string{KitchenWebUnit, KitchenQueueUnit, KitchenSchedulerTimerUnit}
	out, err := execSidecarCapture(psrv, instance, "systemctl is-active "+strings.Join(units, " ")+" 2>/dev/null || true")
	if err != nil {
		return status, fmt.Errorf("read the Kitchen's units: %w", err)
	}
	states := strings.Fields(out)
	status.Units = map[string]string{}
	for i, unit := range units {
		status.Units[unit] = "unknown"
		if i < len(states) {
			status.Units[unit] = states[i]
		}
	}
	if status.Health, err = kitchenHealth(psrv, instance, status.Hostname, 3); err != nil {
		status.HealthError = err.Error()
	}
	certificate, err := execSidecarCapture(psrv, instance, "cat "+kitchenClientCertPath+" 2>/dev/null || true")
	if err != nil || !strings.Contains(certificate, "BEGIN CERTIFICATE") {
		return status, nil
	}
	projects, err := c.kitchenTrust().certificateProjects(certificate)
	if err != nil {
		return status, err
	}
	status.CredentialProjects = projects
	return status, nil
}

// DestroyKitchen removes a Kitchen's Machine and its credential: the trust
// entry and the tenant's copy of its SSH key. The Launch Project and its Boxes
// stay. A Machine that still publishes a Machine Tunnel is refused, because
// only the Auth App can release the hostname.
func (c TenantCreator) DestroyKitchen(ctx context.Context, installPrefix, project, instance string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	psrv := server.UseProject(project)
	inst, _, err := psrv.GetInstance(instance)
	if err != nil {
		return fmt.Errorf("kitchen %s/%s: %w", project, instance, err)
	}
	if inst.Config[meta.KeyKind] != meta.KindKitchen {
		return fmt.Errorf("%s/%s is not a Kitchen", project, instance)
	}
	if names := meta.MachineTunnelHostnamesFromConfig(inst.Config); len(names) > 0 {
		return fmt.Errorf("the Kitchen still publishes %s; run `sc tunnel unpublish` for it first", strings.Join(names, ", "))
	}
	if inst.StatusCode != api.Running {
		return fmt.Errorf("the Kitchen's machine is %s; start it so its certificate and SSH key can be read and removed", strings.ToLower(inst.Status))
	}
	certificate, _ := execSidecarCapture(psrv, instance, "cat "+kitchenClientCertPath+" 2>/dev/null || true")
	if strings.Contains(certificate, "BEGIN CERTIFICATE") {
		c.log("remove the Kitchen's certificate from the trust store")
		if _, err := c.kitchenTrust().RemoveCertificateByPEM(ctx, certificate); err != nil {
			return err
		}
	}
	public, _ := execSidecarCapture(psrv, instance, "cat "+kitchenSSHKeyPath+".pub 2>/dev/null || true")
	if tenantName := inst.Config[meta.KeyTenant]; strings.TrimSpace(public) != "" && tenantName != "" {
		c.log("remove the Kitchen's SSH key from tenant " + tenantName)
		if _, err := c.RemoveTenantSSHKeyV2(ctx, installPrefix, tenantName, strings.TrimSpace(public)); err != nil {
			return fmt.Errorf("remove the Kitchen's SSH key: %w", err)
		}
	}
	stop, err := psrv.UpdateInstanceState(instance, api.InstanceStatePut{Action: "stop", Timeout: 30, Force: true}, "")
	if err != nil {
		return fmt.Errorf("stop %s: %w", instance, err)
	}
	if err := stop.Wait(); err != nil {
		return fmt.Errorf("wait for %s to stop: %w", instance, err)
	}
	c.log("delete machine " + instance)
	op, err := psrv.DeleteInstance(instance)
	if err != nil {
		return fmt.Errorf("delete %s: %w", instance, err)
	}
	return op.Wait()
}

// certificateProjects returns the projects of the trust entry of
// certificatePEM, or nil when it is not trusted.
func (m TrustManager) certificateProjects(certificatePEM string) ([]string, error) {
	fingerprint, err := certificatePEMFingerprint(certificatePEM)
	if err != nil {
		return nil, err
	}
	server, err := m.server()
	if err != nil {
		return nil, err
	}
	certificates, err := server.GetCertificates()
	if err != nil {
		return nil, fmt.Errorf("list Incus certificates: %w", err)
	}
	for _, cert := range certificates {
		if strings.EqualFold(cert.Fingerprint, fingerprint) {
			projects := append([]string{}, cert.Projects...)
			sort.Strings(projects)
			return projects, nil
		}
	}
	return []string{}, nil
}

// InstallKitchenTunnel installs the connector of a Machine Tunnel the Auth App
// has provisioned, and records the hostname on the Machine as `sc tunnel
// publish` does. It works over the admin connection, because an operator has
// no restricted Sandcastle remote for the Shared Tenant.
func (c TenantCreator) InstallKitchenTunnel(ctx context.Context, project, instance, hostname, runToken string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	psrv := server.UseProject(project)
	record := func(pending bool) error {
		inst, _, err := psrv.GetInstance(instance)
		if err != nil {
			return fmt.Errorf("read machine %s: %w", instance, err)
		}
		names := withName(meta.MachineTunnelHostnamesFromConfig(inst.Config), hostname, true)
		pendingNames := withName(meta.ParsePublicHostnames(inst.Config[meta.KeyV2MachineTunnelPendingHostnames]), hostname, pending)
		_, err = setKitchenInstanceConfig(psrv, instance, map[string]string{
			meta.KeyV2MachineTunnelHostnames:        strings.Join(names, ","),
			meta.KeyV2MachineTunnelPendingHostnames: strings.Join(pendingNames, ","),
		})
		return err
	}
	// The pending record comes first: it is the recovery handle if the
	// connector cannot be installed, exactly as in `sc tunnel publish`.
	if err := record(true); err != nil {
		return err
	}
	unit := MachineTunnelUnitName(hostname)
	for _, f := range []applianceFile{
		{"/etc/default/" + unit, []byte("TUNNEL_TOKEN=" + runToken + "\n"), 0o600},
		{"/etc/systemd/system/" + unit + ".service", []byte(MachineTunnelUnit(hostname)), 0o644},
	} {
		if err := writeApplianceFile(psrv, instance, f); err != nil {
			return fmt.Errorf("install the Machine Tunnel connector: %w", err)
		}
	}
	if err := execSidecar(psrv, instance, MachineTunnelStartScript(hostname)); err != nil {
		return fmt.Errorf("start the Machine Tunnel connector: %w", err)
	}
	return record(false)
}

func withName(names []string, name string, present bool) []string {
	out := make([]string, 0, len(names)+1)
	for _, existing := range names {
		if existing != name {
			out = append(out, existing)
		}
	}
	if present {
		out = append(out, name)
	}
	sort.Strings(out)
	return out
}

// MachineTunnelUnitName, MachineTunnelUnit and MachineTunnelStartScript are
// the connector of a Machine Tunnel inside its Machine. `sc tunnel publish`
// and the Kitchen's deploy install the same one.
func MachineTunnelUnitName(hostname string) string {
	return "sandcastle-cloudflared-" + strings.ReplaceAll(hostname, ".", "-")
}

func MachineTunnelUnit(hostname string) string {
	return "[Unit]\nDescription=Sandcastle Machine Cloudflare Tunnel (" + hostname + ")\nAfter=network-online.target\n\n[Service]\nEnvironmentFile=/etc/default/" + MachineTunnelUnitName(hostname) + "\nExecStart=/.sc/platform/sbin/cloudflared tunnel --no-autoupdate run\nRestart=on-failure\n\n[Install]\nWantedBy=multi-user.target\n"
}

func MachineTunnelStartScript(hostname string) string {
	return "set -eu; test -x /.sc/platform/sbin/cloudflared; /.sc/platform/sbin/cloudflared --version; systemctl daemon-reload; systemctl enable --now " + MachineTunnelUnitName(hostname) + ".service"
}
