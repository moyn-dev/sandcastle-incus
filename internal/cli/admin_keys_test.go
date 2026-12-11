package cli

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// keysSyncServer serves the tenant projects of a MemoryStore. The app
// projects named in published hold the key file of a tenant without keys;
// the others have no sc-keys volume at all.
type keysSyncServer struct {
	scratchMigrateServer
	published map[string]bool
	writes    *int
	extra     map[string][]string
}

func (s keysSyncServer) UseProject(name string) incusx.TenantResourceServer {
	return keysSyncResource{published: s.published[name], writes: s.writes, extra: s.extra[name]}
}

type keysSyncResource struct {
	incusx.TenantResourceServer
	published bool
	writes    *int
	// extra is what the volume holds next to the key file.
	extra []string
}

func (r keysSyncResource) GetStoragePoolVolume(string, string, string) (*api.StorageVolume, string, error) {
	if !r.published {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "volume not found")
	}
	return &api.StorageVolume{}, "", nil
}

func (r keysSyncResource) GetProfile(string) (*api.Profile, string, error) {
	return &api.Profile{ProfilePut: api.ProfilePut{Devices: map[string]map[string]string{
		"sc-keys": {"type": "disk", "pool": "default", "source": "sc-keys", "path": "/.sc/keys", "readonly": "true"},
	}}}, "", nil
}

func (r keysSyncResource) GetStorageVolumeFile(_ string, _ string, _ string, path string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	file := tenant.DeriveAuthorizedKeys(tenant.KeyFacts{}).File()
	if path == "/" {
		return nil, &incus.InstanceFileResponse{Type: "directory", Entries: append([]string{file.Name}, r.extra...)}, nil
	}
	return io.NopCloser(bytes.NewReader(file.Content)), &incus.InstanceFileResponse{Mode: file.Mode}, nil
}

func (r keysSyncResource) CreateStoragePoolVolume(string, api.StorageVolumesPost) error {
	*r.writes++
	return nil
}

func keysSyncConfig(published map[string]bool, writes *int) commandConfig {
	projects := v2TenantProjectsWithPrefix("obelix", "thieso2", "10.123.0.0/24", "default", "web")
	return commandConfig{
		name:          "sc-adm",
		adminConfig:   testAdminConfig(),
		tenantStore:   tenant.MemoryStore{Projects: projects},
		tenantCreator: incusx.TenantCreator{Server: keysSyncServer{scratchMigrateServer: scratchMigrateServer{projects: projects}, published: published, writes: writes}},
	}
}

func TestKeysSyncCheckExitsZeroWhenEveryProjectIsCurrent(t *testing.T) {
	writes := 0
	config := keysSyncConfig(map[string]bool{"obelix-thieso2-default": true, "obelix-thieso2-web": true}, &writes)
	stdout, _, err := executeAdminForTestWithConfigAndStderr(t, config, "tenant", "keys-sync", "thieso2", "--check")
	if err != nil {
		t.Fatalf("keys-sync --check with every project current: %v\n%s", err, stdout)
	}
	for _, want := range []string{"thieso2: 0 keys for login user " + tenant.DefaultV2UnixUser + ", sha256:", "  obelix-thieso2-default: current\n", "  obelix-thieso2-web: current\n"} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("output lacks %q:\n%s", want, stdout)
		}
	}
}

func TestKeysSyncCheckExitsNonZeroAndNamesTheProjectThatIsNotCurrent(t *testing.T) {
	writes := 0
	config := keysSyncConfig(map[string]bool{"obelix-thieso2-default": true}, &writes)
	stdout, _, err := executeAdminForTestWithConfigAndStderr(t, config, "tenant", "keys-sync", "thieso2", "--check")
	if err == nil {
		t.Fatalf("keys-sync --check must fail when a project is not current:\n%s", stdout)
	}
	if !strings.Contains(err.Error(), "obelix-thieso2-web missing-volume") || strings.Contains(err.Error(), "obelix-thieso2-default") {
		t.Fatalf("err = %v, want it to name only web", err)
	}
	if !strings.Contains(stdout, "  obelix-thieso2-default: current\n") || !strings.Contains(stdout, "  obelix-thieso2-web: MISSING-VOLUME\n") {
		t.Fatalf("output:\n%s", stdout)
	}
	if writes != 0 {
		t.Fatalf("--check created %d volumes", writes)
	}
}

func TestKeysSyncCheckExitsNonZeroAndNamesTheEntriesThePublisherDidNotWrite(t *testing.T) {
	writes := 0
	config := keysSyncConfig(map[string]bool{"obelix-thieso2-default": true, "obelix-thieso2-web": true}, &writes)
	server := config.tenantCreator.Server.(keysSyncServer)
	server.extra = map[string][]string{"obelix-thieso2-web": {"root"}}
	config.tenantCreator.Server = server
	stdout, _, err := executeAdminForTestWithConfigAndStderr(t, config, "tenant", "keys-sync", "thieso2", "--check")
	if err == nil || !strings.Contains(err.Error(), "obelix-thieso2-web extra-entries (entries the publisher did not write: root)") {
		t.Fatalf("err = %v, want it to name the project and the entry\n%s", err, stdout)
	}
	if !strings.Contains(stdout, "  obelix-thieso2-web: EXTRA-ENTRIES: entries the publisher did not write: root\n") {
		t.Fatalf("output:\n%s", stdout)
	}
}

func TestKeysSyncExitsNonZeroAndNamesTheFactItCouldNotRead(t *testing.T) {
	writes := 0
	config := keysSyncConfig(map[string]bool{"obelix-thieso2-default": true, "obelix-thieso2-web": true}, &writes)
	server := config.tenantCreator.Server.(keysSyncServer)
	infra, _, err := server.GetProject("obelix-thieso2")
	if err != nil {
		t.Fatal(err)
	}
	infra.Config[meta.KeyV2Kitchen] = "{not json"
	stdout, _, err := executeAdminForTestWithConfigAndStderr(t, config, "tenant", "keys-sync", "thieso2")
	if err == nil || !strings.Contains(err.Error(), "facts-unreadable") || !strings.Contains(err.Error(), "Kitchen record") {
		t.Fatalf("err = %v, want facts-unreadable and the cause\n%s", err, stdout)
	}
	if !strings.Contains(stdout, "  obelix-thieso2-web: FACTS-UNREADABLE: the published file was left as it is: ") {
		t.Fatalf("output:\n%s", stdout)
	}
	if writes != 0 {
		t.Fatalf("a publication without facts created %d volumes", writes)
	}
}

func TestKeysSyncJSONCarriesEveryProjectState(t *testing.T) {
	writes := 0
	config := keysSyncConfig(map[string]bool{"obelix-thieso2-default": true}, &writes)
	stdout, _, _ := executeAdminForTestWithConfigAndStderr(t, config, "--json", "tenant", "keys-sync", "thieso2", "--check")
	var payload keysSyncPayload
	if err := json.Unmarshal([]byte(stdout), &payload); err != nil {
		t.Fatalf("output is not JSON: %v\n%s", err, stdout)
	}
	if !payload.Check || len(payload.Tenants) != 1 || len(payload.Tenants[0].Projects) != 2 {
		t.Fatalf("payload = %+v", payload)
	}
	states := map[string]tenant.ProjectKeyState{}
	for _, project := range payload.Tenants[0].Projects {
		states[project.IncusProject] = project.State
	}
	if states["obelix-thieso2-default"] != tenant.ProjectKeysCurrent || states["obelix-thieso2-web"] != tenant.ProjectKeysMissingVolume {
		t.Fatalf("states = %v", states)
	}
}

func TestFormatProjectKeyStatus(t *testing.T) {
	for want, status := range map[string]tenant.ProjectKeyStatus{
		"current":           {State: tenant.ProjectKeysCurrent, Published: "sha256:aa"},
		"current (written)": {State: tenant.ProjectKeysCurrent, Published: "sha256:aa", Write: tenant.KeyFileWrittenAtomic},
		"current (written in place: this host offers no atomic replace, a login during the write can be refused)": {State: tenant.ProjectKeysCurrent, Write: tenant.KeyFileWrittenInPlace},
		"STALE published sha256:bb": {State: tenant.ProjectKeysStale, Published: "sha256:bb"},
		"TORN":                      {State: tenant.ProjectKeysTorn},
		"MISSING-FILE: write the key file: pool full": {State: tenant.ProjectKeysMissingFile, Detail: "write the key file: pool full"},
		"MISSING-DEVICE": {State: tenant.ProjectKeysMissingDevice, Published: "sha256:aa"},
		"EXTRA-ENTRIES: entries the publisher did not write: root": {State: tenant.ProjectKeysExtraEntries, Published: "sha256:aa", Detail: "entries the publisher did not write: root"},
	} {
		if got := formatProjectKeyStatus(status, "sha256:aa"); got != want {
			t.Errorf("formatProjectKeyStatus(%+v) = %q, want %q", status, got, want)
		}
	}
}
