package incusx

import (
	"bytes"
	"context"
	"errors"
	"go/ast"
	"go/parser"
	"go/token"
	"io"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// newFakeKeysServer is tenant acme with two app projects, zp and web, as an
// older release left them: a rendered default profile and every volume but
// sc-keys. Next to it is tenant acme-eu, whose projects start with acme's
// app-project prefix.
func newFakeKeysServer() *fakeMembersServer {
	server := newFakeMembersServer()
	maps.Copy(server.projects["sc2-acme"].Config, map[string]string{meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "acme"})
	server.projects["sc2-acme-web"] = &api.Project{Name: "sc2-acme-web", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme",
	}}}
	server.projects["sc2-acme-eu"] = &api.Project{Name: "sc2-acme-eu", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "acme-eu", keyV2Prefix: "sc2", keyV2Pool: "default",
		keyV2User: "dev", keyV2SSHKey: "ssh-ed25519 EU eu@laptop",
	}}}
	server.projects["sc2-acme-eu-default"] = &api.Project{Name: "sc2-acme-eu-default", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: "acme-eu",
	}}}
	for _, project := range []string{"sc2-acme-zp", "sc2-acme-web", "sc2-acme-eu-default"} {
		resource := server.UseProject(project).(*fakeDomainResources)
		resource.profiles["default"] = api.ProfilePut{Config: map[string]string{meta.KeyKind: "profile"}, Devices: map[string]map[string]string{}}
		for _, volume := range []string{"home", "workspace", "sc-platform", "sc-local"} {
			resource.storage.volumes[volume] = api.StorageVolumesPost{Name: volume, Type: "custom"}
		}
		resource.checkDiskSources = true
	}
	return server
}

func keyStorage(server *fakeMembersServer, project string) *fakeVolumeFiles {
	return server.UseProject(project).(*fakeDomainResources).storage
}

// derivedKeys is the set the stored facts of tenant acme derive to.
func derivedKeys(server *fakeMembersServer) tenant.AuthorizedKeys {
	facts, err := readKeyFacts(server, "sc2", server.projects["sc2-acme"].Config)
	if err != nil {
		panic(err)
	}
	return tenant.DeriveAuthorizedKeys(facts)
}

func assertKeysPublished(t *testing.T, server *fakeMembersServer, projects ...string) {
	t.Helper()
	want := derivedKeys(server).File()
	for _, project := range projects {
		got, ok := keyStorage(server, project).files["sc-keys/"+want.Name]
		if !ok {
			t.Fatalf("%s: no key file /%s on sc-keys", project, want.Name)
		}
		if !bytes.Equal(got.content, want.Content) {
			t.Fatalf("%s publishes\n%s\nwant\n%s", project, got.content, want.Content)
		}
		if got.mode != 0o644 {
			t.Fatalf("%s: key file mode %04o, want 0644", project, got.mode)
		}
	}
}

func publishAcme(t *testing.T, server *fakeMembersServer, checkOnly bool) tenant.KeyPublication {
	t.Helper()
	publications, err := (TenantCreator{Server: server}).PublishAuthorizedKeys(context.Background(), "sc2", []string{"acme"}, checkOnly)
	if err != nil {
		t.Fatal(err)
	}
	if len(publications) != 1 {
		t.Fatalf("publications = %+v, want one for acme", publications)
	}
	return publications[0]
}

func projectStates(publication tenant.KeyPublication) map[string]tenant.ProjectKeyState {
	states := map[string]tenant.ProjectKeyState{}
	for _, project := range publication.Projects {
		states[project.IncusProject] = project.State
	}
	return states
}

// Every path that changes a key fact, renders a profile or creates a project
// must leave every app project of the tenant publishing the set its stored
// facts derive to.
func TestEveryKeyFactWriterLeavesKeysPublished(t *testing.T) {
	ctx := context.Background()
	for name, mutate := range map[string]func(TenantCreator, *fakeMembersServer) error{
		"add member": func(c TenantCreator, _ *fakeMembersServer) error {
			_, err := c.AddTenantMemberV2(ctx, "sc2", "acme", "thieso2")
			return err
		},
		"remove member": func(c TenantCreator, s *fakeMembersServer) error {
			if _, err := c.AddTenantMemberV2(ctx, "sc2", "acme", "thieso2"); err != nil {
				return err
			}
			if !slices.Contains(derivedKeys(s).Lines(), "ssh-ed25519 THIES thies") {
				return errors.New("fixture: the member's key is not in the set")
			}
			_, err := c.RemoveTenantMemberV2(ctx, "sc2", "acme", "thieso2")
			return err
		},
		"add tenant key": func(c TenantCreator, _ *fakeMembersServer) error {
			_, err := c.AddTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 BBBB desk")
			return err
		},
		"remove tenant key": func(c TenantCreator, _ *fakeMembersServer) error {
			if _, err := c.AddTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 BBBB desk"); err != nil {
				return err
			}
			_, err := c.RemoveTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 AAAA")
			return err
		},
		"set tenant key for one project": func(c TenantCreator, _ *fakeMembersServer) error {
			return c.SetTenantSSHKeyV2(ctx, "sc2", "acme", "ssh-ed25519 CCCC new", []string{"zp"})
		},
		"render tenant profiles": func(c TenantCreator, _ *fakeMembersServer) error {
			return c.RenderTenantProfilesV2(ctx, "sc2", "acme")
		},
		"render one project's profiles": func(c TenantCreator, _ *fakeMembersServer) error {
			return c.RenderProjectProfilesV2(ctx, "sc2", "acme", "zp")
		},
		"set project domain": func(c TenantCreator, _ *fakeMembersServer) error {
			return c.SetProjectDomainV2(ctx, "sc2", "acme", "zp", "baum.hase.de")
		},
		"store the Kitchen record": func(c TenantCreator, s *fakeMembersServer) error {
			return c.storeKitchenRecord(s, "sc2", "acme", &KitchenRecord{Project: "zp", Machine: "kitchen", SSHKey: "ssh-ed25519 KITCHEN kitchen@kitchen"}, true)
		},
		"remove the Kitchen record": func(c TenantCreator, s *fakeMembersServer) error {
			if err := c.storeKitchenRecord(s, "sc2", "acme", &KitchenRecord{Project: "zp", Machine: "kitchen", SSHKey: "ssh-ed25519 KITCHEN kitchen@kitchen"}, true); err != nil {
				return err
			}
			return c.storeKitchenRecord(s, "sc2", "acme", nil, true)
		},
	} {
		t.Run(name, func(t *testing.T) {
			server := newFakeKeysServer()
			if err := mutate(TenantCreator{Server: server}, server); err != nil {
				t.Fatal(err)
			}
			assertKeysPublished(t, server, "sc2-acme-zp", "sc2-acme-web")
			eu := server.UseProject("sc2-acme-eu-default").(*fakeDomainResources)
			if len(eu.storage.files) != 0 || len(eu.storage.volumes) != 4 {
				t.Fatalf("tenant acme-eu got files %v or volumes of tenant acme", slices.Collect(maps.Keys(eu.storage.files)))
			}
			if !reflect.DeepEqual(eu.profiles, map[string]api.ProfilePut{"default": {Config: map[string]string{meta.KeyKind: "profile"}, Devices: map[string]map[string]string{}}}) {
				t.Fatalf("a profile of tenant acme-eu was rendered with tenant acme's settings: %+v", eu.profiles)
			}
			if infra := server.resources["sc2-acme-eu"]; infra != nil && (len(infra.profiles) != 0 || len(infra.storage.volumes) != 0) {
				t.Fatalf("the infra project of tenant acme-eu was rendered into: %+v", infra)
			}
		})
	}
}

func TestCreateProjectPublishesTheKeysInTheNewProject(t *testing.T) {
	server := newFakeKeysServer()
	if _, err := (TenantCreator{Server: server}).CreateProjectV2(context.Background(), "sc2", "acme", "fresh"); err != nil {
		t.Fatal(err)
	}
	assertKeysPublished(t, server, "sc2-acme-fresh", "sc2-acme-zp", "sc2-acme-web")
	device := server.UseProject("sc2-acme-fresh").(*fakeDomainResources).profiles["default"].Devices["sc-keys"]
	if want := map[string]string{"type": "disk", "pool": "default", "source": "sc-keys", "path": "/.sc/keys", "readonly": "true"}; !maps.Equal(device, want) {
		t.Fatalf("sc-keys device of the new project = %v, want %v", device, want)
	}
}

// A tenant create must publish with the plan's settings on top of what is
// stored: the plan carries the key a re-converge is changing to.
func TestTenantCreateRenderPublishesThePlansKeys(t *testing.T) {
	server := newFakeKeysServer()
	plan := tenant.CreatePlanV2{
		Tenant: "acme", Prefix: "sc2", InfraProject: "sc2-acme", DefaultProject: "sc2-acme-zp", DefaultProjectShort: "zp",
		StoragePool: "default", DefaultProfileUser: "dev", SSHPublicKey: "ssh-ed25519 PLANKEY plan@laptop",
		DNSSuffix: "acme", DNSAddress: "10.249.7.3", PrivateCIDR: "10.249.7.0/24",
	}
	if err := (TenantCreator{Server: server}).renderProfilesAndPublishKeys(server, plan.Tenant, plan.InfraProject, v2CreateInfraConfig(server, plan), appProjectRender{plan: plan, short: plan.DefaultProjectShort}); err != nil {
		t.Fatal(err)
	}
	for _, project := range []string{"sc2-acme-zp", "sc2-acme-web"} {
		if got := string(keyStorage(server, project).files["sc-keys/dev"].content); !strings.Contains(got, "ssh-ed25519 PLANKEY plan@laptop\n") {
			t.Fatalf("%s does not publish the plan's key:\n%s", project, got)
		}
	}
}

func TestPublishWritesNothingWhenCurrent(t *testing.T) {
	server := newFakeKeysServer()
	first := publishAcme(t, server, false)
	for _, project := range first.Projects {
		if project.State != tenant.ProjectKeysCurrent || project.Write != tenant.KeyFileWrittenAtomic {
			t.Fatalf("first publication of %s = %+v, want current and written", project.IncusProject, project)
		}
	}
	second := publishAcme(t, server, false)
	if !second.Current() {
		t.Fatalf("second publication is not current: %+v", second)
	}
	for _, project := range second.Projects {
		if project.Write != tenant.KeyFileUnwritten {
			t.Fatalf("%s was rewritten although it was current: %+v", project.IncusProject, project)
		}
		if got := keyStorage(server, project.IncusProject).replaced; len(got) != 1 {
			t.Fatalf("%s: %d writes over two publications, want 1: %v", project.IncusProject, len(got), got)
		}
	}
}

func TestPublishContinuesPastAFailingProjectAndARerunRepairsIt(t *testing.T) {
	server := newFakeKeysServer()
	keyStorage(server, "sc2-acme-web").replaceErr = errors.New("the pool is full")
	publication := publishAcme(t, server, false)
	states := projectStates(publication)
	if states["sc2-acme-zp"] != tenant.ProjectKeysCurrent {
		t.Fatalf("zp sorts after the failing project and must still be published: %+v", publication.Projects)
	}
	if states["sc2-acme-web"] != tenant.ProjectKeysMissingFile {
		t.Fatalf("web = %s, want missing-file: %+v", states["sc2-acme-web"], publication.Projects)
	}
	if err := publication.Err(); err == nil || !strings.Contains(err.Error(), "sc2-acme-web") || !strings.Contains(err.Error(), "the pool is full") || strings.Contains(err.Error(), "sc2-acme-zp") {
		t.Fatalf("Err() = %v, want it to name web and its cause and not zp", err)
	}

	keyStorage(server, "sc2-acme-web").replaceErr = nil
	rerun := publishAcme(t, server, false)
	if !rerun.Current() {
		t.Fatalf("the rerun did not converge: %+v", rerun.Projects)
	}
	assertKeysPublished(t, server, "sc2-acme-zp", "sc2-acme-web")
	if got := len(keyStorage(server, "sc2-acme-zp").replaced); got != 1 {
		t.Fatalf("the rerun rewrote zp, which was current: %d writes", got)
	}
}

func TestCheckReportsEachProjectStateAndChangesNothing(t *testing.T) {
	keysDevice := map[string]string{"type": "disk", "pool": "default", "source": "sc-keys", "path": "/.sc/keys", "readonly": "true"}
	for name, tc := range map[string]struct {
		arrange func(*fakeDomainResources, tenant.KeyFile)
		want    tenant.ProjectKeyState
		// wantDetail is what the check must say next to the state.
		wantDetail string
	}{
		"missing volume": {
			arrange: func(r *fakeDomainResources, _ tenant.KeyFile) { delete(r.storage.volumes, "sc-keys") },
			want:    tenant.ProjectKeysMissingVolume,
		},
		"missing device": {
			arrange: func(r *fakeDomainResources, _ tenant.KeyFile) { delete(r.profiles["default"].Devices, "sc-keys") },
			want:    tenant.ProjectKeysMissingDevice,
		},
		"device that mounts the volume writable": {
			arrange: func(r *fakeDomainResources, _ tenant.KeyFile) {
				delete(r.profiles["default"].Devices["sc-keys"], "readonly")
			},
			want: tenant.ProjectKeysMissingDevice,
		},
		"missing file": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) { delete(r.storage.files, "sc-keys/"+file.Name) },
			want:    tenant.ProjectKeysMissingFile,
		},
		"torn file": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) {
				r.storage.files["sc-keys/"+file.Name] = fakeStoredFile{content: file.Content[:len(file.Content)-5], mode: 0o644}
			},
			want: tenant.ProjectKeysTorn,
		},
		"hand-edited body under the derived header": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) {
				edited := append(bytes.Clone(file.Content), "ssh-ed25519 INTRUDER x\n"...)
				r.storage.files["sc-keys/"+file.Name] = fakeStoredFile{content: edited, mode: 0o644}
			},
			want: tenant.ProjectKeysTorn,
		},
		"stale set": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) {
				other := tenant.DeriveAuthorizedKeys(tenant.KeyFacts{LoginUser: file.Name, TenantKeys: []string{"ssh-ed25519 OLD old"}}).File()
				r.storage.files["sc-keys/"+file.Name] = fakeStoredFile{content: other.Content, mode: 0o644}
			},
			want: tenant.ProjectKeysStale,
		},
		"group-writable file": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) {
				r.storage.files["sc-keys/"+file.Name] = fakeStoredFile{content: file.Content, mode: 0o664}
			},
			want: tenant.ProjectKeysStale,
		},
		"file owned by the login user": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) {
				r.storage.files["sc-keys/"+file.Name] = fakeStoredFile{content: file.Content, mode: 0o644, uid: 2000}
			},
			want: tenant.ProjectKeysStale,
		},
		"a directory under the key file's name": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) {
				r.storage.files["sc-keys/"+file.Name] = fakeStoredFile{kind: "directory", mode: 0o755}
			},
			want: tenant.ProjectKeysTorn,
		},
		"a key file for another unix user": {
			arrange: func(r *fakeDomainResources, _ tenant.KeyFile) {
				r.storage.files["sc-keys/root"] = fakeStoredFile{content: []byte("ssh-ed25519 INTRUDER x\n"), mode: 0o644}
			},
			want:       tenant.ProjectKeysExtraEntries,
			wantDetail: "entries the publisher did not write: root",
		},
		"a dead publisher's temporary file next to a stale set": {
			arrange: func(r *fakeDomainResources, file tenant.KeyFile) {
				other := tenant.DeriveAuthorizedKeys(tenant.KeyFacts{LoginUser: file.Name, TenantKeys: []string{"ssh-ed25519 OLD old"}}).File()
				r.storage.files["sc-keys/"+file.Name] = fakeStoredFile{content: other.Content, mode: 0o644}
				r.storage.files["sc-keys/.dev.0a0a0a0a0a0a.tmp"] = fakeStoredFile{content: []byte("half"), mode: 0o600}
			},
			want:       tenant.ProjectKeysStale,
			wantDetail: "entries the publisher did not write: .dev.0a0a0a0a0a0a.tmp",
		},
		"current": {
			arrange: func(*fakeDomainResources, tenant.KeyFile) {},
			want:    tenant.ProjectKeysCurrent,
		},
	} {
		t.Run(name, func(t *testing.T) {
			server := newFakeKeysServer()
			publishAcme(t, server, false)
			web := server.UseProject("sc2-acme-web").(*fakeDomainResources)
			if !maps.Equal(web.profiles["default"].Devices["sc-keys"], keysDevice) {
				t.Fatalf("fixture: sc-keys device = %v", web.profiles["default"].Devices["sc-keys"])
			}
			tc.arrange(web, derivedKeys(server).File())
			volumes, files, writes := maps.Clone(web.storage.volumes), maps.Clone(web.storage.files), len(web.storage.replaced)
			devices := maps.Clone(web.profiles["default"].Devices)

			check := publishAcme(t, server, true)
			states := projectStates(check)
			if states["sc2-acme-web"] != tc.want {
				t.Fatalf("web = %s, want %s: %+v", states["sc2-acme-web"], tc.want, check.Projects)
			}
			if err := check.Err(); tc.wantDetail != "" && (err == nil || !strings.Contains(err.Error(), tc.wantDetail)) {
				t.Fatalf("the check does not say %q: %v", tc.wantDetail, err)
			}
			if states["sc2-acme-zp"] != tenant.ProjectKeysCurrent {
				t.Fatalf("zp = %s, want current", states["sc2-acme-zp"])
			}
			if check.Current() != (tc.want == tenant.ProjectKeysCurrent) || (check.Err() == nil) != (tc.want == tenant.ProjectKeysCurrent) {
				t.Fatalf("Current() = %v, Err() = %v for state %s", check.Current(), check.Err(), tc.want)
			}
			if !reflect.DeepEqual(web.storage.volumes, volumes) || !reflect.DeepEqual(web.storage.files, files) || len(web.storage.replaced) != writes || len(web.storage.removed) != 0 || !reflect.DeepEqual(web.profiles["default"].Devices, devices) {
				t.Fatal("--check changed the project")
			}

			repaired := projectStates(publishAcme(t, server, false))["sc2-acme-web"]
			// The file already held the derived bytes and must not be
			// written again.
			if fileWasCurrent := slices.Contains([]tenant.ProjectKeyState{tenant.ProjectKeysMissingDevice, tenant.ProjectKeysExtraEntries}, tc.want); fileWasCurrent && len(web.storage.replaced) != writes {
				t.Fatalf("the key file was rewritten although it was current: %v", web.storage.replaced)
			}
			if repaired != tenant.ProjectKeysCurrent {
				t.Fatalf("a publication left web %s", repaired)
			}
			assertKeysPublished(t, server, "sc2-acme-web")
			if !maps.Equal(web.profiles["default"].Devices["sc-keys"], keysDevice) {
				t.Fatalf("sc-keys device after a publication = %v, want %v", web.profiles["default"].Devices["sc-keys"], keysDevice)
			}
			if entries := slices.Sorted(maps.Keys(web.storage.files)); !slices.Equal(entries, []string{"sc-keys/dev"}) {
				t.Fatalf("the volume holds %v after a publication, want the key file alone", entries)
			}
		})
	}
}

// A project made before the volume existed has neither the volume nor the
// device; a publication onboards it.
func TestPublishOnboardsAProjectWithoutTheVolume(t *testing.T) {
	server := newFakeKeysServer()
	publication := publishAcme(t, server, false)
	if !publication.Current() {
		t.Fatalf("publication = %+v", publication.Projects)
	}
	web := server.UseProject("sc2-acme-web").(*fakeDomainResources)
	if want := map[string]string{"initial.mode": "0755", "security.shifted": "true"}; !maps.Equal(web.storage.volumes["sc-keys"].Config, want) {
		t.Fatalf("sc-keys volume config = %v, want %v", web.storage.volumes["sc-keys"].Config, want)
	}
	if want := map[string]string{"type": "disk", "pool": "default", "source": "sc-keys", "path": "/.sc/keys", "readonly": "true"}; !maps.Equal(web.profiles["default"].Devices["sc-keys"], want) {
		t.Fatalf("sc-keys device = %v, want %v", web.profiles["default"].Devices["sc-keys"], want)
	}
}

func TestPublishReportsAnInPlaceWrite(t *testing.T) {
	server := newFakeKeysServer()
	keyStorage(server, "sc2-acme-web").inPlace = true
	for _, project := range publishAcme(t, server, false).Projects {
		want := tenant.KeyFileWrittenAtomic
		if project.IncusProject == "sc2-acme-web" {
			want = tenant.KeyFileWrittenInPlace
		}
		if project.Write != want {
			t.Fatalf("%s: write = %q, want %q", project.IncusProject, project.Write, want)
		}
	}
}

func TestPublishWithoutTenantsCoversEveryTenantOfTheInstall(t *testing.T) {
	server := newFakeKeysServer()
	// Tenants of other installs on the same host. One install's prefix
	// starts with this install's.
	for name, prefix := range map[string]string{"other-zed": "other", "sc2-east-zed": "sc2-east"} {
		server.projects[name] = &api.Project{Name: name, ProjectPut: api.ProjectPut{Config: map[string]string{
			meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "zed", keyV2Prefix: prefix,
		}}}
	}
	publications, err := (TenantCreator{Server: server}).PublishAuthorizedKeys(context.Background(), "sc2", nil, false)
	if err != nil {
		t.Fatal(err)
	}
	var tenants []string
	for _, publication := range publications {
		tenants = append(tenants, publication.Tenant)
		if !publication.Current() {
			t.Fatalf("%s is not current: %+v", publication.Tenant, publication.Projects)
		}
	}
	if want := []string{"acme", "acme-eu", "skorfmann", "thieso2"}; !slices.Equal(tenants, want) {
		t.Fatalf("tenants = %v, want %v", tenants, want)
	}
	if got := string(keyStorage(server, "sc2-acme-eu-default").files["sc-keys/dev"].content); !strings.Contains(got, "ssh-ed25519 EU eu@laptop\n") || strings.Contains(got, "AAAA") {
		t.Fatalf("acme-eu publishes the wrong set:\n%s", got)
	}
}

func TestPublishReportsAnUnknownTenantAndStillPublishesTheOthers(t *testing.T) {
	server := newFakeKeysServer()
	publications, err := (TenantCreator{Server: server}).PublishAuthorizedKeys(context.Background(), "sc2", []string{"nobody", "acme"}, false)
	if err == nil || !strings.Contains(err.Error(), "nobody") {
		t.Fatalf("err = %v, want it to name the missing tenant", err)
	}
	if len(publications) != 1 || publications[0].Tenant != "acme" || !publications[0].Current() {
		t.Fatalf("publications = %+v, want acme published", publications)
	}
}

// A fact that cannot be read is not a fact that is gone. A publication that
// wrote the rest would drop a granted key from every project, so it must
// write nothing, say why, and leave the bytes on the volume as they are. The
// profile render goes on with the keys that could be read, as it did before
// the volume existed.
func TestAFailedFactReadLeavesThePublishedBytesUntouched(t *testing.T) {
	ctx := context.Background()
	for name, breakFact := range map[string]func(*fakeMembersServer) (cause string){
		"a member's Personal Tenant cannot be read": func(s *fakeMembersServer) string {
			s.projectErr = map[string]error{"sc2-thieso2": errors.New("database is locked")}
			return "database is locked"
		},
		"the Kitchen record cannot be parsed": func(s *fakeMembersServer) string {
			s.projects["sc2-acme"].Config[meta.KeyV2Kitchen] = "{not json"
			return "Kitchen record"
		},
	} {
		t.Run(name, func(t *testing.T) {
			server := newFakeKeysServer()
			var warnings bytes.Buffer
			creator := TenantCreator{Server: server, Warnings: &warnings}
			if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme", "thieso2"); err != nil {
				t.Fatal(err)
			}
			if _, err := creator.AddTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
				t.Fatal(err)
			}
			if err := creator.storeKitchenRecord(server, "sc2", "acme", &KitchenRecord{Project: "zp", Machine: "kitchen", SSHKey: "ssh-ed25519 KITCHEN kitchen@kitchen"}, true); err != nil {
				t.Fatal(err)
			}
			published := derivedKeys(server).File()
			for _, key := range []string{"THIES", "SEB", "KITCHEN"} {
				if !bytes.Contains(published.Content, []byte(key)) {
					t.Fatalf("fixture: the published set lacks %s:\n%s", key, published.Content)
				}
			}
			if warnings.Len() != 0 {
				t.Fatalf("fixture: warnings before the read fails: %s", warnings.String())
			}
			cause := breakFact(server)
			untouched := func(step string) {
				t.Helper()
				for _, project := range []string{"sc2-acme-zp", "sc2-acme-web"} {
					storage := keyStorage(server, project)
					if got := storage.files["sc-keys/dev"].content; !bytes.Equal(got, published.Content) {
						t.Fatalf("%s: %s now publishes\n%s\nwant the bytes from before the failed read\n%s", step, project, got, published.Content)
					}
					if len(storage.removed) != 0 {
						t.Fatalf("%s: deleted %v from %s", step, storage.removed, project)
					}
				}
			}

			for _, checkOnly := range []bool{true, false} {
				publications, err := creator.PublishAuthorizedKeys(ctx, "sc2", []string{"acme"}, checkOnly)
				if err != nil || len(publications) != 1 {
					t.Fatalf("publications = %+v, err = %v", publications, err)
				}
				publication := publications[0]
				if publication.Desired != "" || publication.Keys != 0 {
					t.Fatalf("the publication names a derived set (%s, %d keys) although the facts were not read", publication.Desired, publication.Keys)
				}
				for _, project := range publication.Projects {
					if project.State != tenant.ProjectKeysFactsUnreadable {
						t.Fatalf("%s = %s, want facts-unreadable", project.IncusProject, project.State)
					}
				}
				if err := publication.Err(); err == nil || !strings.Contains(err.Error(), cause) {
					t.Fatalf("Err() = %v, want it to name %q", err, cause)
				}
				untouched("keys-sync")
			}

			// A revoke of another member renders and publishes. The render
			// goes on; the publication is aborted and the operator is told.
			if _, err := creator.RemoveTenantMemberV2(ctx, "sc2", "acme", "skorfmann"); err != nil {
				t.Fatalf("the revoke failed with the fact read: %v", err)
			}
			untouched("revoke")
			if got := warnings.String(); !strings.Contains(got, "WARNING: ") || !strings.Contains(got, cause) || !strings.Contains(got, "sc-adm tenant keys-sync acme") {
				t.Fatalf("the operator was not told why nothing was published:\n%s", got)
			}
			if got := profileKeys(t, server, "sc2-acme-zp"); strings.Contains(got, "SEB") || !strings.Contains(got, "AAAA") {
				t.Fatalf("the profile was not rendered from the facts that could be read: %q", got)
			}
		})
	}
}

// A publication that fails is a warning the operator sees without --verbose
// and that the Auth App writes to its journal: stderr, unless redirected.
func TestAFailedPublicationWarnsWithoutVerbose(t *testing.T) {
	server := newFakeKeysServer()
	keyStorage(server, "sc2-acme-web").replaceErr = errors.New("the pool is full")
	var warnings bytes.Buffer
	if _, err := (TenantCreator{Server: server, Warnings: &warnings}).AddTenantSSHKeyV2(context.Background(), "sc2", "acme", "ssh-ed25519 BBBB desk"); err != nil {
		t.Fatalf("a failed publication failed the key command: %v", err)
	}
	for _, want := range []string{"WARNING: ", "sc2-acme-web", "the pool is full", "sc-adm tenant keys-sync acme"} {
		if !strings.Contains(warnings.String(), want) {
			t.Fatalf("warning lacks %q:\n%s", want, warnings.String())
		}
	}

	read, write, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	stderr := os.Stderr
	os.Stderr = write
	_, err = (TenantCreator{Server: server}).AddTenantSSHKeyV2(context.Background(), "sc2", "acme", "ssh-ed25519 CCCC lap")
	os.Stderr = stderr
	write.Close()
	if err != nil {
		t.Fatal(err)
	}
	if got, _ := io.ReadAll(read); !strings.Contains(string(got), "WARNING: ") || !strings.Contains(string(got), "the pool is full") {
		t.Fatalf("a TenantCreator without Warnings did not warn on stderr:\n%s", got)
	}
}

func TestAPublicationThatSucceedsWarnsNothing(t *testing.T) {
	server := newFakeKeysServer()
	var warnings bytes.Buffer
	if _, err := (TenantCreator{Server: server, Warnings: &warnings}).AddTenantSSHKeyV2(context.Background(), "sc2", "acme", "ssh-ed25519 BBBB desk"); err != nil {
		t.Fatal(err)
	}
	if warnings.Len() != 0 {
		t.Fatalf("warned although every project is current:\n%s", warnings.String())
	}
}

// An entry that cannot be deleted leaves the project not current and the
// result names the entry and the cause.
func TestPublishReportsAnEntryItCouldNotDelete(t *testing.T) {
	server := newFakeKeysServer()
	publishAcme(t, server, false)
	web := keyStorage(server, "sc2-acme-web")
	web.files["sc-keys/root"] = fakeStoredFile{content: []byte("ssh-ed25519 INTRUDER x\n"), mode: 0o644}
	web.removeErr = errors.New("permission denied")
	publication := publishAcme(t, server, false)
	if state := projectStates(publication)["sc2-acme-web"]; state != tenant.ProjectKeysExtraEntries {
		t.Fatalf("web = %s, want extra-entries", state)
	}
	if err := publication.Err(); err == nil || !strings.Contains(err.Error(), "root: permission denied") {
		t.Fatalf("Err() = %v, want it to name the entry and the cause", err)
	}
}

func TestCheckReportsAVolumeItCannotListAsUnknown(t *testing.T) {
	server := newFakeKeysServer()
	publishAcme(t, server, false)
	keyStorage(server, "sc2-acme-web").listErr = errors.New("connection reset")
	check := publishAcme(t, server, true)
	if state := projectStates(check)["sc2-acme-web"]; state != tenant.ProjectKeysUnknown {
		t.Fatalf("web = %s, want unknown: a volume that was not listed may hold anything", state)
	}
}

// The sc-keys volume has one writer, and a profile is rendered only by the
// path that publishes afterwards. A second caller of any of these would be a
// way to change who may log in without the publication knowing.
func TestKeyVolumeAndProfilePairHaveOneCaller(t *testing.T) {
	onlyCaller := map[string]string{
		"ReplaceStorageVolumeFile":  "writeKeyFile",
		"replaceStorageVolumeFile":  "ReplaceStorageVolumeFile",
		"writeKeyFile":              "publishProjectKeys",
		"RemoveStorageVolumeEntry":  "removeKeyVolumeEntries",
		"removeStorageVolumeEntry":  "RemoveStorageVolumeEntry",
		"removeKeyVolumeEntries":    "publishProjectKeys",
		"ensureKeysVolumeAndDevice": "publishProjectKeys",
		"publishProjectKeys":        "publishTenantKeys",
		"ensureV2ProfilePair":       "renderProfilesAndPublishKeys",
	}
	volumeNameFiles := map[string]bool{
		filepath.Join("tenant", "create_plan.go"):      true,
		filepath.Join("tenant", "platform_payload.go"): true,
		filepath.Join("incusx", "authorized_keys.go"):  true,
	}
	seen := map[string]bool{}
	fset := token.NewFileSet()
	err := filepath.WalkDir("..", func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() || !strings.HasSuffix(path, ".go") || strings.HasSuffix(path, "_test.go") {
			return err
		}
		file, err := parser.ParseFile(fset, path, nil, 0)
		if err != nil {
			return err
		}
		rel, _ := filepath.Rel("..", path)
		for _, decl := range file.Decls {
			fn, ok := decl.(*ast.FuncDecl)
			if !ok {
				continue
			}
			ast.Inspect(fn, func(node ast.Node) bool {
				switch node := node.(type) {
				case *ast.CallExpr:
					name := ""
					switch fun := node.Fun.(type) {
					case *ast.Ident:
						name = fun.Name
					case *ast.SelectorExpr:
						name = fun.Sel.Name
					}
					if want, guarded := onlyCaller[name]; guarded {
						seen[name] = true
						if fn.Name.Name != want {
							t.Errorf("%s: %s calls %s; only %s may", fset.Position(node.Pos()), fn.Name.Name, name, want)
						}
					}
				case *ast.BasicLit:
					if node.Kind == token.STRING && node.Value == `"`+tenant.V2SCKeysVolumeName+`"` && !strings.HasPrefix(rel, "tenant"+string(filepath.Separator)) {
						t.Errorf("%s: names the %s volume by a string literal", fset.Position(node.Pos()), tenant.V2SCKeysVolumeName)
					}
				case *ast.Ident:
					if node.Name == "V2SCKeysVolumeName" && !volumeNameFiles[rel] {
						t.Errorf("%s: %s names the keys volume; only the publication in incusx/authorized_keys.go may", fset.Position(node.Pos()), fn.Name.Name)
					}
				}
				return true
			})
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	for name := range onlyCaller {
		if !seen[name] {
			t.Errorf("no call of %s found: the guard is looking for a name that no longer exists", name)
		}
	}
}
