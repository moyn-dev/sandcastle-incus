package incusx

import (
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"slices"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

const kitchenTestSSHKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKitchenTestKey kitchen@kitchen"

// fakeKitchenMachine is the Kitchen's Machine as a deploy sees it: files it
// can read and write, and the handful of scripts a deploy runs.
type fakeKitchenMachine struct {
	TenantResourceServer
	instance *api.Instance
	files    map[string]string
	writes   []string
	scripts  []string
	keys     int
}

func (m *fakeKitchenMachine) GetInstance(string) (*api.Instance, string, error) {
	if m.instance == nil {
		return nil, "", api.StatusErrorf(404, "Instance not found")
	}
	copied := *m.instance
	copied.Config = map[string]string{}
	for key, value := range m.instance.Config {
		copied.Config[key] = value
	}
	return &copied, "etag", nil
}

func (m *fakeKitchenMachine) UpdateInstance(_ string, put api.InstancePut, _ string) (incus.Operation, error) {
	m.instance.Config = put.Config
	return fakeOperation{}, nil
}

func (m *fakeKitchenMachine) GetProfile(string) (*api.Profile, string, error) {
	return nil, "", errors.New("no profile")
}

func (m *fakeKitchenMachine) CreateInstanceFile(_ string, path string, args incus.InstanceFileArgs) error {
	content, err := io.ReadAll(args.Content)
	if err != nil {
		return err
	}
	m.files[path] = string(content)
	m.writes = append(m.writes, strings.TrimSuffix(path, ".sandcastle-push"))
	return nil
}

func (m *fakeKitchenMachine) ExecInstance(_ string, post api.InstanceExecPost, args *incus.InstanceExecArgs) (incus.Operation, error) {
	script := post.Command[len(post.Command)-1]
	var out string
	switch {
	case strings.HasPrefix(script, "mkdir -p "):
	case strings.HasPrefix(script, "mv -f "):
		parts := strings.Split(script, "'")
		m.files[parts[3]] = m.files[parts[1]]
		delete(m.files, parts[1])
	case strings.HasPrefix(script, "sha256sum "):
		for _, path := range strings.Split(script, "'") {
			if content, ok := m.files[path]; ok {
				sum := sha256.Sum256([]byte(content))
				out += hex.EncodeToString(sum[:]) + "  " + path + "\n"
			}
		}
	case strings.HasPrefix(script, "cat "):
		out = m.files[strings.Fields(script)[1]]
	case strings.Contains(script, "key:generate"):
		m.scripts = append(m.scripts, "app-key")
		if m.files[KitchenAppKeyPath] == "" {
			m.keys++
			m.files[KitchenAppKeyPath] = fmt.Sprintf("APP_KEY=\"base64:key-%d\"\n", m.keys)
			out = "generated\n"
		}
	case strings.Contains(script, "useradd"):
		m.scripts = append(m.scripts, "setup")
		m.files[kitchenSSHKeyPath+".pub"] = kitchenTestSSHKey + "\n"
	case strings.Contains(script, "migrate --force"):
		m.scripts = append(m.scripts, "migrate")
	case strings.Contains(script, "/healthz"):
		m.scripts = append(m.scripts, "healthz")
		out = `{"status":"ok","version":"dev"}` + "\n"
	case strings.Contains(script, "systemctl restart "):
		m.scripts = append(m.scripts, "restart")
	case strings.Contains(script, "systemctl enable --now "+KitchenWebUnit):
		m.scripts = append(m.scripts, "ensure-running")
	case strings.Contains(script, "cloudflared"):
		m.scripts = append(m.scripts, "tunnel-start")
	default:
		m.scripts = append(m.scripts, "other")
	}
	if args != nil {
		if args.Stdout != nil {
			_, _ = io.WriteString(args.Stdout, out)
		}
		if args.DataDone != nil {
			close(args.DataDone)
		}
	}
	return fakeOperation{}, nil
}

// fakeKitchenHost is the admin side: the tenant's projects and the trust store.
type fakeKitchenHost struct {
	TenantCreateServer
	projects map[string]*api.Project
	machine  *fakeKitchenMachine
	trust    []api.Certificate
	added    int
	rescoped int
}

func (h *fakeKitchenHost) GetProject(name string) (*api.Project, string, error) {
	project, ok := h.projects[name]
	if !ok {
		return nil, "", api.StatusErrorf(404, "Project not found")
	}
	return project, "etag", nil
}

func (h *fakeKitchenHost) UseProject(string) TenantResourceServer { return h.machine }

func (h *fakeKitchenHost) GetServer() (*api.Server, string, error) {
	server := &api.Server{}
	server.Config = map[string]string{"core.https_address": ":8443"}
	server.Environment.Certificate = "-----BEGIN CERTIFICATE-----\nhost\n-----END CERTIFICATE-----\n"
	return server, "", nil
}

func (h *fakeKitchenHost) GetCertificates() ([]api.Certificate, error) { return h.trust, nil }

func (h *fakeKitchenHost) UpdateCertificate(fingerprint string, put api.CertificatePut, _ string) error {
	for i := range h.trust {
		if h.trust[i].Fingerprint == fingerprint {
			h.trust[i].CertificatePut = put
			h.rescoped++
		}
	}
	return nil
}

func (h *fakeKitchenHost) DeleteCertificate(fingerprint string) error {
	h.trust = slices.DeleteFunc(h.trust, func(cert api.Certificate) bool { return cert.Fingerprint == fingerprint })
	return nil
}

func (h *fakeKitchenHost) CreateCertificateToken(api.CertificatesPost) (incus.Operation, error) {
	return fakeOperation{}, nil
}

func (h *fakeKitchenHost) CreateCertificate(post api.CertificatesPost) error {
	der, err := base64.StdEncoding.DecodeString(post.Certificate)
	if err != nil {
		return err
	}
	sum := sha256.Sum256(der)
	h.added++
	h.trust = append(h.trust, api.Certificate{Fingerprint: hex.EncodeToString(sum[:]), CertificatePut: post.CertificatePut})
	return nil
}

func newFakeKitchenHost() *fakeKitchenHost {
	managed := func(kind string, extra map[string]string) *api.Project {
		config := map[string]string{meta.KeyKind: kind, meta.KeyVersion: "2", meta.KeyTenant: "acme"}
		for key, value := range extra {
			config[key] = value
		}
		return &api.Project{Name: "x", ProjectPut: api.ProjectPut{Config: config}}
	}
	instance := &api.Instance{Name: "kitchen", Status: "Running", StatusCode: api.Running}
	instance.Architecture = "x86_64"
	instance.Config = map[string]string{meta.KeyKind: meta.KindKitchen, meta.KeyTenant: "acme"}
	return &fakeKitchenHost{
		projects: map[string]*api.Project{
			"sc2-acme": managed(meta.KindInfra, map[string]string{
				keyV2CIDR:   "10.248.7.0/24",
				keyV2Suffix: "acme",
				keyV2Prefix: "sc2",
				keyV2SSHKey: "ssh-ed25519 AAAAOwner owner@laptop\n" + kitchenTestSSHKey,
			}),
			"sc2-acme-boxes":    managed(meta.KindV2Project, nil),
			"sc2-acme-services": managed(meta.KindV2Project, nil),
		},
		machine: &fakeKitchenMachine{instance: instance, files: map[string]string{}},
	}
}

func kitchenTestRequest(secret string) KitchenDeployRequest {
	return KitchenDeployRequest{
		InstallPrefix: "sc2",
		Tenant:        "acme",
		Hostname:      "kitchen.example.com",
		AuthHostname:  "https://sc2.example.com",
		Settings: KitchenSettings{
			GitHubOrg:          "acme-org",
			GitHubClientID:     "Iv1.abc",
			GitHubClientSecret: secret,
			Admins:             []string{"alice", " bob "},
		},
		Binaries: func(arch string) (KitchenBinaries, error) {
			if arch != "amd64" {
				return KitchenBinaries{}, fmt.Errorf("asked for %s", arch)
			}
			return KitchenBinaries{Kitchen: []byte("kitchen-binary"), SC: []byte("sc-binary"), Version: "v0.30.0"}, nil
		},
	}
}

// The acceptance criterion "running the command again changes nothing": a
// first deploy installs everything, a second writes no file, mints no
// certificate, runs no migration and restarts no unit.
func TestDeployKitchenConvergesAndThenChangesNothing(t *testing.T) {
	host := newFakeKitchenHost()
	creator := TenantCreator{Server: host}

	first, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil {
		t.Fatal(err)
	}
	machine := host.machine
	if machine.files[KitchenBinaryPath] != "kitchen-binary" || machine.files[KitchenSandcastlePath] != "sc-binary" {
		t.Fatalf("binaries not installed: %v", machine.writes)
	}
	if !slices.Contains(machine.scripts, "migrate") || !slices.Contains(machine.scripts, "restart") {
		t.Fatalf("first deploy must migrate and start the units, ran %v", machine.scripts)
	}
	if slices.Index(machine.scripts, "migrate") > slices.Index(machine.scripts, "restart") {
		t.Fatalf("migrations must run before the units start, ran %v", machine.scripts)
	}
	if first.LaunchPath != "/sc2/acme/boxes" || first.Health == "" || first.Fingerprint == "" {
		t.Fatalf("result = %+v", first)
	}
	if len(host.trust) != 1 || !host.trust[0].Restricted || host.trust[0].Name != "kitchen-sc2-acme" ||
		!slices.Equal(host.trust[0].Projects, []string{"sc2-acme-boxes"}) {
		t.Fatalf("the credential must be restricted to the Launch Project only: %+v", host.trust)
	}
	if got := machine.instance.Config; got[meta.KeyKitchenHostname] != "kitchen.example.com" ||
		got[meta.KeyKitchenLaunchProject] != "/sc2/acme/boxes" || got[meta.KeyBinaryVersion] != "v0.30.0" {
		t.Fatalf("machine metadata = %v", got)
	}
	appKey, certificate := machine.files[KitchenAppKeyPath], machine.files[kitchenClientCertPath]
	if appKey == "" || !strings.Contains(certificate, "BEGIN CERTIFICATE") || machine.files[kitchenClientKeyPath] == "" {
		t.Fatal("first deploy must generate APP_KEY and the certificate pair")
	}

	machine.writes, machine.scripts = nil, nil
	second, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil {
		t.Fatal(err)
	}
	if len(second.Changed) != 0 || len(machine.writes) != 0 {
		t.Fatalf("second deploy changed %v, wrote %v", second.Changed, machine.writes)
	}
	if slices.Contains(machine.scripts, "migrate") || slices.Contains(machine.scripts, "restart") {
		t.Fatalf("second deploy must not migrate or restart, ran %v", machine.scripts)
	}
	if machine.files[KitchenAppKeyPath] != appKey || machine.files[kitchenClientCertPath] != certificate {
		t.Fatal("APP_KEY and the certificate must survive a second deploy")
	}
	if host.added != 1 || host.rescoped != 0 {
		t.Fatalf("second deploy touched the trust store: added %d, rescoped %d", host.added, host.rescoped)
	}
	if second.Fingerprint != first.Fingerprint {
		t.Fatal("the certificate changed between runs")
	}

	machine.writes, machine.scripts = nil, nil
	third, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("rotated"))
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(third.Changed, []string{KitchenEnvPath}) {
		t.Fatalf("a new client secret must change the environment file only, changed %v", third.Changed)
	}
	if !slices.Contains(machine.scripts, "restart") || machine.files[KitchenAppKeyPath] != appKey {
		t.Fatalf("a changed environment restarts the units and keeps APP_KEY, ran %v", machine.scripts)
	}
}

func TestDeployKitchenRefusesAMachineThatIsNotAKitchen(t *testing.T) {
	host := newFakeKitchenHost()
	delete(host.machine.instance.Config, meta.KeyKind)
	_, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err == nil || !strings.Contains(err.Error(), "not a Kitchen") {
		t.Fatalf("err = %v", err)
	}
	if len(host.machine.writes) != 0 {
		t.Fatalf("a foreign machine must not be written to: %v", host.machine.writes)
	}
}

func TestPlanKitchen(t *testing.T) {
	host := newFakeKitchenHost()
	plan, err := planKitchen(host, kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	if plan.IncusAddress != "https://10.248.7.1:8443" {
		t.Fatalf("Incus address = %q, want the tenant gateway and the host's port", plan.IncusAddress)
	}
	if plan.Remote != "acme" || plan.LaunchIncusProject != "sc2-acme-boxes" || plan.ServicesIncusProject != "sc2-acme-services" {
		t.Fatalf("plan = %+v", plan)
	}

	same := kitchenTestRequest("s")
	same.ServicesProject, same.LaunchProject = "boxes", "boxes"
	if _, err := planKitchen(host, same); err == nil {
		t.Fatal("the Kitchen's Machine must not live in the Launch Project")
	}
	noAuth := kitchenTestRequest("s")
	noAuth.AuthHostname = ""
	if _, err := planKitchen(host, noAuth); err == nil {
		t.Fatal("a deploy without the Auth Hostname cannot name the Launch Project as a path")
	}
	override := kitchenTestRequest("s")
	override.IncusAddress = "https://host.example.com:443"
	if plan, _ := planKitchen(host, override); plan.IncusAddress != "https://host.example.com:443" {
		t.Fatalf("Incus address override ignored: %q", plan.IncusAddress)
	}
}

func TestKitchenEnvironmentAndUnits(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	env := kitchenEnv(plan, KitchenSettings{
		GitHubOrg:           "acme-org",
		GitHubClientID:      "Iv1.abc",
		GitHubClientSecret:  `se"cr\et` + "\nINJECTED=1",
		Admins:              []string{"alice", " bob "},
		SimulateGitHubToken: "sim",
	})
	for _, want := range []string{
		`APP_ENV="production"`,
		`APP_URL="https://kitchen.example.com"`,
		`SERVER_PORT="8080"`,
		`DATABASE_URL="sqlite:///var/lib/kitchen/data/kitchen.sqlite?mode=rwc"`,
		`KITCHEN_LAUNCH_PROJECT="/sc2/acme/boxes"`,
		`KITCHEN_GITHUB_ORG="acme-org"`,
		`KITCHEN_ADMINS="alice,bob"`,
		`KITCHEN_SIMULATE_GITHUB_TOKEN="sim"`,
		`KITCHEN_BOX_IMAGE="kitchen-box-latest"`,
		`KITCHEN_GITHUB_CLIENT_SECRET="se\"cr\\etINJECTED=1"`,
	} {
		if !strings.Contains(env, want+"\n") {
			t.Errorf("environment file lacks %s:\n%s", want, env)
		}
	}
	if strings.Contains(env, "APP_KEY") {
		t.Error("APP_KEY must not be in the file a deploy rewrites")
	}
	if strings.Contains(env, "\nINJECTED=1") {
		t.Error("a line break in a value must not start a new assignment")
	}
	for name, unit := range map[string]string{"web": kitchenWebUnit(), "queue": kitchenQueueUnit(), "scheduler": kitchenSchedulerUnit()} {
		for _, want := range []string{"User=kitchen", "WorkingDirectory=/var/lib/kitchen/app", "EnvironmentFile=/etc/kitchen/env", "EnvironmentFile=/etc/kitchen/app.key"} {
			if !strings.Contains(unit, want) {
				t.Errorf("%s unit lacks %s", name, want)
			}
		}
	}
	if !strings.Contains(kitchenQueueUnit(), "ExecStart=/usr/local/bin/kitchen queue:work\n") ||
		!strings.Contains(kitchenSchedulerUnit(), "ExecStart=/usr/local/bin/kitchen schedule:run\n") {
		t.Error("the queue worker and the scheduler run the framework's commands")
	}
	if !strings.Contains(kitchenHealthScript("kitchen.example.com", 3), `Host: kitchen.example.com`) {
		t.Error("the health probe must send the Kitchen's host")
	}
}

func TestKitchenConfigOfSC(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	sc := kitchenSandcastleConfig(plan)
	for _, want := range []string{"tenant: acme\n", "project: boxes\n", "remote: acme\n", "  acme: https://sc2.example.com\n", "remote_tenants:\n  acme: acme\n"} {
		if !strings.Contains(sc, want) {
			t.Errorf("sc config lacks %q:\n%s", want, sc)
		}
	}
	if strings.Contains(sc, "auth_token") {
		t.Error("the Kitchen's sc config holds no auth token")
	}
	remote := kitchenIncusConfig(plan)
	for _, want := range []string{"default-remote: acme\n", "    addr: https://10.248.7.1:8443\n", "    project: sc2-acme-boxes\n", "    auth_type: tls\n"} {
		if !strings.Contains(remote, want) {
			t.Errorf("Incus config lacks %q:\n%s", want, remote)
		}
	}
}

func TestEnsureScopedCertificateNarrowsToExactlyTheNamedProjects(t *testing.T) {
	host := newFakeKitchenHost()
	certificate, _, err := ensureKitchenCertificate(host.machine, "kitchen")
	if err != nil {
		t.Fatal(err)
	}
	fingerprint, _ := certificatePEMFingerprint(certificate)
	host.trust = []api.Certificate{{Fingerprint: fingerprint, CertificatePut: api.CertificatePut{
		Name: "kitchen-sc2-acme", Type: api.CertificateTypeClient, Restricted: true,
		Projects: []string{"sc2-acme-boxes", "sc2-acme-default"},
	}}}
	manager := TrustManager{Server: host}
	changed, err := manager.EnsureScopedCertificate(context.Background(), certificate, "kitchen-sc2-acme", "d", []string{"sc2-acme-boxes"})
	if err != nil || !changed {
		t.Fatalf("changed = %v, err = %v", changed, err)
	}
	if !slices.Equal(host.trust[0].Projects, []string{"sc2-acme-boxes"}) {
		t.Fatalf("a project the operator no longer names must be dropped: %v", host.trust[0].Projects)
	}
	if changed, _ := manager.EnsureScopedCertificate(context.Background(), certificate, "kitchen-sc2-acme", "d", []string{"sc2-acme-boxes"}); changed {
		t.Fatal("an entry that already matches must not be written")
	}
	if removed, err := manager.RemoveCertificateByPEM(context.Background(), certificate); err != nil || !removed || len(host.trust) != 0 {
		t.Fatalf("removed = %v, err = %v, trust = %v", removed, err, host.trust)
	}
}

func TestUpdateKitchenMigratesBeforeRestartAndStampsTheVersion(t *testing.T) {
	host := newFakeKitchenHost()
	err := TenantCreator{Server: host}.UpdateKitchen("sc2-acme-services", "kitchen",
		KitchenBinaries{Kitchen: []byte("new-kitchen"), SC: []byte("new-sc"), Version: "v0.31.0"})
	if err != nil {
		t.Fatal(err)
	}
	machine := host.machine
	if machine.files[KitchenBinaryPath] != "new-kitchen" || machine.files[KitchenSandcastlePath] != "new-sc" {
		t.Fatalf("both binaries must be replaced: %v", machine.writes)
	}
	if !slices.Equal(machine.scripts, []string{"migrate", "restart", "restart"}) {
		t.Fatalf("update must migrate, then restart both units; ran %v", machine.scripts)
	}
	if machine.instance.Config[meta.KeyBinaryVersion] != "v0.31.0" {
		t.Fatalf("version stamp = %q", machine.instance.Config[meta.KeyBinaryVersion])
	}
}

func TestInstallKitchenTunnelRecordsTheHostname(t *testing.T) {
	host := newFakeKitchenHost()
	err := TenantCreator{Server: host}.InstallKitchenTunnel(context.Background(), "sc2-acme-services", "kitchen", "kitchen.example.com", "run-token")
	if err != nil {
		t.Fatal(err)
	}
	machine := host.machine
	unit := "sandcastle-cloudflared-kitchen-example-com"
	if machine.files["/etc/default/"+unit] != "TUNNEL_TOKEN=run-token\n" || !strings.Contains(machine.files["/etc/systemd/system/"+unit+".service"], "cloudflared tunnel") {
		t.Fatalf("connector not installed: %v", machine.writes)
	}
	if got := machine.instance.Config; got[meta.KeyV2MachineTunnelHostnames] != "kitchen.example.com" || got[meta.KeyV2MachineTunnelPendingHostnames] != "" {
		t.Fatalf("the hostname must be recorded and no longer pending: %v", got)
	}
}

func TestClassifyComponentsListsTheKitchenLast(t *testing.T) {
	got := classifyComponents([]api.InstanceFull{
		fullInstance("sc2-acme-services", "kitchen", meta.KindKitchen, "acme", "v0.30.0", "Running"),
		fullInstance("sc2-acme", "sidecar", meta.KindSidecar, "acme", "v0.30.0", "Running"),
	})
	if len(got) != 2 || got[1].Kind != meta.KindKitchen || got[1].Tenant != "acme" || got[1].TenantManaged {
		t.Fatalf("components = %+v", got)
	}
}
