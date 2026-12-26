package incusx

import (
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

const (
	kitchenTestSSHKey   = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKitchenTestKey kitchen@kitchen"
	kitchenTestOwnerKey = "ssh-ed25519 AAAAOwner owner@laptop"
)

// exitOperation is an exec whose command ran and exited non-zero.
type exitOperation struct {
	fakeOperation
	code float64
}

func (o exitOperation) Get() api.Operation {
	return api.Operation{Metadata: map[string]any{"return": o.code}}
}

// fakeKitchenMachine is the Kitchen's Machine as a deploy sees it: files it
// can read and write, the handful of scripts a deploy runs, and the profiles
// of its project.
type fakeKitchenMachine struct {
	TenantResourceServer
	instance *api.Instance
	files    map[string]string
	modes    map[string]int
	profiles map[string]api.ProfilePut
	storage  *fakeVolumeFiles
	writes   []string
	scripts  []string
	keys     int
	// setupLinks counts the GitHub App setup links the Kitchen printed.
	// hasGitHubApp makes it print none, as a Kitchen that has its App does.
	setupLinks   int
	hasGitHubApp bool
	// noLeftovers makes `kitchen secrets:leftovers` find no secret.
	noLeftovers bool
	// failOnce names a script that exits non-zero the next time it runs.
	failOnce string
	// failDelete makes the next DeleteInstance fail.
	failDelete bool
	// opVaults is what `op vault list` prints for a token; a token it does
	// not hold is refused, with an error that names it.
	opVaults map[string]string
	// opTokens are the tokens `op vault list` got on stdin.
	opTokens []string
	// unreadableEnv makes the environment file there but unreadable.
	unreadableEnv bool
	// beforeSum runs before the next checksum read, as another deploy that
	// writes in between would; it runs once.
	beforeSum func()
	// commands are the command lines of every exec.
	commands []string
}

func (m *fakeKitchenMachine) GetStoragePoolVolume(_ string, _ string, name string) (*api.StorageVolume, string, error) {
	return m.storage.getVolume(name)
}

func (m *fakeKitchenMachine) CreateStoragePoolVolume(_ string, post api.StorageVolumesPost) error {
	return m.storage.createVolume(post)
}

func (m *fakeKitchenMachine) GetStorageVolumeFile(_ string, _ string, volume string, path string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	return m.storage.getFile(volume, path)
}

func (m *fakeKitchenMachine) CreateStorageVolumeFile(_ string, _ string, volume string, path string, args incus.InstanceFileArgs) error {
	return m.storage.createFile(volume, path, args)
}

func (m *fakeKitchenMachine) ReplaceStorageVolumeFile(_ string, volume string, path string, content []byte, mode int) (bool, error) {
	return m.storage.replaceFile(volume, path, content, mode)
}

func (m *fakeKitchenMachine) RemoveStorageVolumeEntry(_ string, volume string, path string) error {
	return m.storage.removeEntry(volume, path)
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

func (m *fakeKitchenMachine) UpdateInstanceState(_ string, state api.InstanceStatePut, _ string) (incus.Operation, error) {
	if state.Action == "stop" {
		m.instance.Status, m.instance.StatusCode = "Stopped", api.Stopped
	}
	return fakeOperation{}, nil
}

func (m *fakeKitchenMachine) DeleteInstance(string) (incus.Operation, error) {
	if m.failDelete {
		m.failDelete = false
		return nil, errors.New("storage is busy")
	}
	m.instance = nil
	return fakeOperation{}, nil
}

func (m *fakeKitchenMachine) GetInstances(api.InstanceType) ([]api.Instance, error) { return nil, nil }

func (m *fakeKitchenMachine) GetInstanceNames(api.InstanceType) ([]string, error) { return nil, nil }

func (m *fakeKitchenMachine) GetProfile(name string) (*api.Profile, string, error) {
	put, ok := m.profiles[name]
	if !ok {
		return nil, "", api.StatusErrorf(404, "Profile not found")
	}
	return &api.Profile{Name: name, ProfilePut: put}, "etag", nil
}

func (m *fakeKitchenMachine) CreateProfile(post api.ProfilesPost) error {
	m.profiles[post.Name] = post.ProfilePut
	return nil
}

func (m *fakeKitchenMachine) UpdateProfile(name string, put api.ProfilePut, _ string) error {
	m.profiles[name] = put
	return nil
}

// authorizedKeys is the cloud-init of the project profile: what a new Machine
// of the tenant authorizes.
func (m *fakeKitchenMachine) authorizedKeys() string {
	return m.profiles["default"].Config["cloud-init.user-data"]
}

func (m *fakeKitchenMachine) CreateInstanceFile(_ string, path string, args incus.InstanceFileArgs) error {
	content, err := io.ReadAll(args.Content)
	if err != nil {
		return err
	}
	m.files[path] = string(content)
	final := strings.TrimSuffix(path, ".sandcastle-push")
	m.modes[final] = args.Mode
	m.writes = append(m.writes, final)
	return nil
}

func (m *fakeKitchenMachine) ExecInstance(_ string, post api.InstanceExecPost, args *incus.InstanceExecArgs) (incus.Operation, error) {
	script := post.Command[len(post.Command)-1]
	m.commands = append(m.commands, strings.Join(post.Command, " "))
	var out, errOut, ran string
	var effect func()
	refused := false
	switch {
	case strings.Contains(script, " vault list "):
		ran = "op-vault-list"
		token, _ := io.ReadAll(args.Stdin)
		m.opTokens = append(m.opTokens, string(token))
		if out = m.opVaults[string(token)]; out == "" {
			refused, errOut = true, "[ERROR] the token "+string(token)+" is not a service account token"
		}
	case strings.HasPrefix(script, "mkdir -p "):
	case strings.HasPrefix(script, "mv -f "):
		parts := strings.Split(script, "'")
		m.files[parts[3]] = m.files[parts[1]]
		delete(m.files, parts[1])
	case strings.HasPrefix(script, "sha256sum "):
		if before := m.beforeSum; before != nil {
			m.beforeSum = nil
			before()
		}
		for _, path := range strings.Split(script, "'") {
			if content, ok := m.files[path]; ok {
				sum := sha256.Sum256([]byte(content))
				out += hex.EncodeToString(sum[:]) + "  " + path + "\n"
			}
		}
		if _, pending := m.files[kitchenRestartPendingPath]; pending {
			out += "restart-pending\n"
		}
	case strings.HasPrefix(script, "cat "):
		path := strings.Fields(script)[1]
		if path == KitchenEnvPath && m.unreadableEnv {
			// cat fails; a script that falls back to "|| true" still succeeds,
			// with nothing read.
			refused = !strings.HasSuffix(script, "|| true")
			errOut = "cat: " + path + ": Permission denied"
			break
		}
		out = m.files[path]
	case script == "[ ! -e "+kitchenRestartPendingPath+" ] || echo restart-pending":
		if _, pending := m.files[kitchenRestartPendingPath]; pending {
			out = "restart-pending\n"
		}
	case script == "touch "+kitchenRestartPendingPath:
		m.files[kitchenRestartPendingPath] = ""
	case strings.Contains(script, "key:generate"):
		ran = "app-key"
		if m.files[KitchenAppKeyPath] == "" {
			m.keys++
			m.files[kitchenRestartPendingPath] = ""
			m.files[KitchenAppKeyPath] = fmt.Sprintf("APP_KEY=\"base64:key-%d\"\n", m.keys)
			out = "generated\n"
		}
	case strings.Contains(script, "useradd"):
		ran = "setup"
		if m.files[kitchenSSHKeyPath+".pub"] == "" {
			m.files[kitchenSSHKeyPath+".pub"] = kitchenTestSSHKey + "\n"
		}
	case strings.Contains(script, "apt-get install -y -q --no-install-recommends git"):
		ran = "git"
	case strings.Contains(script, "migrate --force"):
		ran = "migrate"
	case strings.Contains(script, kitchenSecretLeftoversCommand):
		ran = "secret-leftovers"
		out = fakeKitchenSecretLeftovers
		if m.noLeftovers {
			out = kitchenSecretLeftoversIdle + "\n"
		}
	case strings.Contains(script, kitchenSetupLinkCommand):
		ran = "setup-link"
		if !m.hasGitHubApp {
			m.setupLinks++
			out = fmt.Sprintf("https://kitchen.example.com/setup/github-app?token=link-%d\n", m.setupLinks)
		}
	case strings.Contains(script, kitchenBoxTokensCommand):
		ran = "box-tokens"
		out = "ready\n"
		if !m.hasGitHubApp {
			out = "no-app\n"
		}
	case strings.Contains(script, "/healthz"):
		ran = "healthz"
		out = `{"status":"ok","version":"dev"}` + "\n"
	case strings.Contains(script, "systemctl restart "):
		ran = "restart"
		if strings.Contains(script, "rm -f "+kitchenRestartPendingPath) {
			effect = func() { delete(m.files, kitchenRestartPendingPath) }
		}
	case strings.Contains(script, "systemctl enable --now "+KitchenWebUnit):
		ran = "ensure-running"
	case strings.Contains(script, "cloudflared"):
		ran = "tunnel-start"
	default:
		ran = "other"
	}
	failed := refused || (ran != "" && ran == m.failOnce)
	if ran != "" {
		m.scripts = append(m.scripts, ran)
	}
	if failed {
		m.failOnce, out = "", ""
	} else if effect != nil {
		effect()
	}
	if args != nil {
		if args.Stdout != nil {
			_, _ = io.WriteString(args.Stdout, out)
		}
		if args.Stderr != nil {
			_, _ = io.WriteString(args.Stderr, errOut)
		}
		if args.DataDone != nil {
			close(args.DataDone)
		}
	}
	if failed {
		return exitOperation{code: 1}, nil
	}
	return fakeOperation{}, nil
}

// fakeKitchenHost is the admin side: the tenant's projects and the trust store.
type fakeKitchenHost struct {
	// addresses is the server's environment.addresses, remoteURL the remote's.
	addresses []string
	remoteURL string
	TenantCreateServer
	projects  map[string]*api.Project
	machine   *fakeKitchenMachine
	instances []api.InstanceFull
	trust     []api.Certificate
	added     int
	rescoped  int
	// failProjectUpdate makes the next UpdateProject fail.
	failProjectUpdate bool
}

func (h *fakeKitchenHost) GetProject(name string) (*api.Project, string, error) {
	project, ok := h.projects[name]
	if !ok {
		return nil, "", api.StatusErrorf(404, "Project not found")
	}
	return project, "etag", nil
}

func (h *fakeKitchenHost) GetProjects() ([]api.Project, error) {
	var projects []api.Project
	for _, project := range h.projects {
		projects = append(projects, *project)
	}
	return projects, nil
}

func (h *fakeKitchenHost) GetProjectNames() ([]string, error) {
	var names []string
	for name := range h.projects {
		names = append(names, name)
	}
	return names, nil
}

func (h *fakeKitchenHost) UpdateProject(name string, put api.ProjectPut, _ string) error {
	if h.failProjectUpdate {
		h.failProjectUpdate = false
		return errors.New("the database is locked")
	}
	h.projects[name].Config = put.Config
	return nil
}

func (h *fakeKitchenHost) GetInstancesFullAllProjects(api.InstanceType) ([]api.InstanceFull, error) {
	return h.instances, nil
}

func (h *fakeKitchenHost) UseProject(string) TenantResourceServer { return h.machine }

func (h *fakeKitchenHost) SupportsIdmappedMounts() bool { return true }

func (h *fakeKitchenHost) GetServer() (*api.Server, string, error) {
	server := &api.Server{}
	server.Config = map[string]string{"core.https_address": ":8443"}
	server.Environment.Addresses = h.addresses
	server.Environment.Certificate = "-----BEGIN CERTIFICATE-----\nhost\n-----END CERTIFICATE-----\n"
	return server, "", nil
}

func (h *fakeKitchenHost) GetConnectionInfo() (*incus.ConnectionInfo, error) {
	return &incus.ConnectionInfo{URL: h.remoteURL}, nil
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

func (h *fakeKitchenHost) record(t *testing.T) *KitchenRecord {
	t.Helper()
	record, err := kitchenRecordFromConfig(h.projects["sc2-acme"].Config)
	if err != nil {
		t.Fatal(err)
	}
	return record
}

// newFakeKitchenHost is a Shared Tenant `acme` with the member bob, whose
// Kitchen record names the Machine `kitchen` in `services`: the state a
// deploy is in right after it made the Machine. ownKeys are the tenant's own
// login keys; with none, the tenant has only its member's.
func newFakeKitchenHost(ownKeys ...string) *fakeKitchenHost {
	managed := func(name, kind string, extra map[string]string) *api.Project {
		config := map[string]string{meta.KeyKind: kind, meta.KeyVersion: "2", meta.KeyTenant: "acme"}
		for key, value := range extra {
			config[key] = value
		}
		return &api.Project{Name: name, ProjectPut: api.ProjectPut{Config: config}}
	}
	instance := &api.Instance{Name: "kitchen", Status: "Running", StatusCode: api.Running}
	instance.Architecture = "x86_64"
	instance.Config = map[string]string{}
	infra := map[string]string{
		keyV2CIDR:         "10.248.7.0/24",
		keyV2Suffix:       "acme",
		keyV2Prefix:       "sc2",
		keyV2Members:      "bob",
		meta.KeyV2Kitchen: `{"project":"services","machine":"kitchen"}`,
	}
	if len(ownKeys) > 0 {
		infra[keyV2SSHKey] = strings.Join(ownKeys, "\n")
	}
	return &fakeKitchenHost{
		projects: map[string]*api.Project{
			"sc2-acme":          managed("sc2-acme", meta.KindInfra, infra),
			"sc2-acme-boxes":    managed("sc2-acme-boxes", meta.KindV2Project, nil),
			"sc2-acme-services": managed("sc2-acme-services", meta.KindV2Project, nil),
		},
		machine: &fakeKitchenMachine{instance: instance, files: map[string]string{}, modes: map[string]int{}, profiles: map[string]api.ProfilePut{}, storage: newFakeVolumeFiles()},
	}
}

// fakeKitchenSecretLeftovers is a listing as the Kitchen prints it.
const fakeKitchenSecretLeftovers = "moyn-dev/kitchen: candidate\n" +
	"  GitHub now: repository 41, moyn-dev/kitchen, created 2020-01-01T00:00:00Z.\n" +
	"  API_KEY, set 2026-06-01T10:00:00Z by alice\n" +
	"  If you know it is the repository the values were set for: kitchen secrets:place-leftovers moyn-dev/kitchen --id 41 --yes\n"
