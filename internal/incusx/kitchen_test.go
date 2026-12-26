package incusx

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"
	localtls "github.com/lxc/incus/v6/shared/tls"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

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

// foreignCertificate is a certificate this command did not make, such as one
// a Tenant Member could place on a Machine.
func foreignCertificate(t *testing.T) (certificatePEM, fingerprint string) {
	t.Helper()
	certificate, _, err := localtls.GenerateMemCert(true, false)
	if err != nil {
		t.Fatal(err)
	}
	fingerprint, err = certificatePEMFingerprint(string(certificate))
	if err != nil {
		t.Fatal(err)
	}
	return string(certificate), fingerprint
}

func deployKitchenForTest(t *testing.T, host *fakeKitchenHost) KitchenDeployResult {
	t.Helper()
	result, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil {
		t.Fatal(err)
	}
	host.machine.writes, host.machine.scripts = nil, nil
	return result
}

// The acceptance criterion "running the command again changes nothing": a
// first deploy installs everything, a second writes no file, mints no
// certificate and restarts no unit. The tenant here has no SSH key of its
// own, only a member, as the e2e phase's tenant.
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
	if slices.Index(machine.scripts, "migrate") < 0 || slices.Index(machine.scripts, "migrate") > slices.Index(machine.scripts, "restart") {
		t.Fatalf("migrations must run before the units start, ran %v", machine.scripts)
	}
	if first.LaunchPath != "/sc2/acme/boxes" || first.Health == "" || first.Fingerprint == "" || !slices.Contains(first.Changed, KitchenChangedRestart) {
		t.Fatalf("result = %+v", first)
	}
	for _, secret := range []string{KitchenEnvPath, kitchenClientKeyPath} {
		if mode := machine.modes[secret]; mode != 0o600 {
			t.Errorf("%s is written with mode %o, want 0600", secret, mode)
		}
	}
	if len(host.trust) != 1 || !host.trust[0].Restricted || host.trust[0].Name != "kitchen-sc2-acme" ||
		!slices.Equal(host.trust[0].Projects, []string{"sc2-acme-boxes"}) {
		t.Fatalf("the credential must be restricted to the Launch Project only: %+v", host.trust)
	}
	record := host.record(t)
	if record.Fingerprint != first.Fingerprint || record.Fingerprint != host.trust[0].Fingerprint {
		t.Fatalf("the record must name the trusted certificate: record %s, result %s, trust %s", record.Fingerprint, first.Fingerprint, host.trust[0].Fingerprint)
	}
	if record.Hostname != "kitchen.example.com" || record.LaunchPath != "/sc2/acme/boxes" || record.SSHKey != kitchenTestSSHKey || record.SimulateGitHub {
		t.Fatalf("record = %+v", record)
	}
	if own := host.projects["sc2-acme"].Config[keyV2SSHKey]; own != "" {
		t.Fatalf("the Kitchen's key must not join the tenant's own login keys: %q", own)
	}
	if !strings.Contains(machine.authorizedKeys(), tenant.SSHKeyMaterial(kitchenTestSSHKey)) {
		t.Fatalf("new Machines of the tenant must authorize the Kitchen's key:\n%s", machine.authorizedKeys())
	}
	if got := machine.instance.Config; got[meta.KeyBinaryVersion] != "v0.30.0" || got[meta.KeyKind] != "" {
		t.Fatalf("the Machine carries the version and no kind of its own: %v", got)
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
	if slices.Contains(machine.scripts, "restart") || !slices.Contains(machine.scripts, "ensure-running") {
		t.Fatalf("second deploy must restart nothing and make sure the units run, ran %v", machine.scripts)
	}
	if !slices.Contains(machine.scripts, "migrate") {
		t.Fatalf("every deploy runs the migrations, ran %v", machine.scripts)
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
	if !slices.Equal(third.Changed, []string{KitchenEnvPath, KitchenChangedRestart}) {
		t.Fatalf("a new client secret changes the environment file and restarts, nothing else; changed %v", third.Changed)
	}
	if !slices.Contains(machine.scripts, "restart") || machine.files[KitchenAppKeyPath] != appKey {
		t.Fatalf("a changed environment restarts the units and keeps APP_KEY, ran %v", machine.scripts)
	}
}

// A deploy that dies after it wrote the files must not leave the next run
// believing there is nothing to do: the next run migrates and restarts.
func TestDeployKitchenFinishesAnInterruptedRun(t *testing.T) {
	for _, step := range []string{"migrate", "restart"} {
		t.Run("first deploy fails at "+step, func(t *testing.T) {
			host := newFakeKitchenHost(kitchenTestOwnerKey)
			creator, machine := TenantCreator{Server: host}, host.machine
			machine.failOnce = step
			if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err == nil {
				t.Fatalf("a deploy whose %s fails must fail", step)
			}

			machine.writes, machine.scripts = nil, nil
			second, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
			if err != nil {
				t.Fatal(err)
			}
			if len(machine.writes) != 0 {
				t.Fatalf("the files were already in place, yet the second run wrote %v", machine.writes)
			}
			migrate, restart := slices.Index(machine.scripts, "migrate"), slices.Index(machine.scripts, "restart")
			if migrate < 0 || restart < 0 || migrate > restart {
				t.Fatalf("the second run must migrate, then restart; ran %v", machine.scripts)
			}
			if !slices.Equal(second.Changed, []string{KitchenChangedRestart, "version v0.30.0"}) || second.Health == "" {
				t.Fatalf("second run: changed %v, health %q", second.Changed, second.Health)
			}

			machine.scripts = nil
			third, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
			if err != nil || len(third.Changed) != 0 || slices.Contains(machine.scripts, "restart") {
				t.Fatalf("the third run has nothing left to do: err %v, changed %v, ran %v", err, third.Changed, machine.scripts)
			}
		})
	}

	t.Run("a running Kitchen whose new environment was never loaded", func(t *testing.T) {
		host := newFakeKitchenHost(kitchenTestOwnerKey)
		deployKitchenForTest(t, host)
		creator, machine := TenantCreator{Server: host}, host.machine
		machine.failOnce = "migrate"
		if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("rotated")); err == nil {
			t.Fatal("the deploy must fail")
		}
		machine.writes, machine.scripts = nil, nil
		again, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("rotated"))
		if err != nil {
			t.Fatal(err)
		}
		if len(machine.writes) != 0 || !slices.Contains(machine.scripts, "restart") || !slices.Equal(again.Changed, []string{KitchenChangedRestart}) {
			t.Fatalf("the units still run the old environment and must restart: wrote %v, ran %v, changed %v", machine.writes, machine.scripts, again.Changed)
		}
	})
}

// What a Tenant Member can write on a Machine does not make it a Kitchen.
func TestDeployKitchenRefusesAMachineTheTenantDoesNotRecord(t *testing.T) {
	host := newFakeKitchenHost(kitchenTestOwnerKey)
	delete(host.projects["sc2-acme"].Config, meta.KeyV2Kitchen)
	host.machine.instance.Config[meta.KeyKind] = meta.KindKitchen
	_, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err == nil || !strings.Contains(err.Error(), "is not the Kitchen of tenant acme") {
		t.Fatalf("err = %v", err)
	}
	if len(host.machine.writes) != 0 || len(host.trust) != 0 || host.record(t) != nil {
		t.Fatalf("a foreign machine must not be written to or recorded: %v", host.machine.writes)
	}
}

func TestDeployKitchenKeepsATenantAtOneKitchen(t *testing.T) {
	host := newFakeKitchenHost(kitchenTestOwnerKey)
	deployKitchenForTest(t, host)
	creator := TenantCreator{Server: host}
	recorded := *host.record(t)

	for name, change := range map[string]func(*KitchenDeployRequest){
		"another machine": func(req *KitchenDeployRequest) { req.Machine = "kitchen2" },
		"another project": func(req *KitchenDeployRequest) { req.ServicesProject = "tools" },
	} {
		req := kitchenTestRequest("s3cret")
		change(&req)
		_, err := creator.DeployKitchen(context.Background(), req)
		if err == nil {
			t.Fatalf("%s: a second Kitchen must be refused", name)
		}
		for _, want := range []string{"machine kitchen in project services", "sc-adm kitchen destroy --tenant acme"} {
			if !strings.Contains(err.Error(), want) {
				t.Errorf("%s: the refusal must name %q: %v", name, want, err)
			}
		}
		if len(host.machine.writes) != 0 || *host.record(t) != recorded {
			t.Fatalf("%s: a refused deploy must change nothing", name)
		}
	}

	renamed := kitchenTestRequest("s3cret")
	renamed.Hostname = "cook.example.com"
	host.machine.instance.Config[meta.KeyV2MachineTunnelHostnames] = "kitchen.example.com"
	_, err := creator.DeployKitchen(context.Background(), renamed)
	if err == nil || !strings.Contains(err.Error(), "`sc tunnel unpublish services:kitchen --hostname kitchen.example.com`") {
		t.Fatalf("a new hostname while the old one is published must name the unpublish command: %v", err)
	}
	if len(host.machine.writes) != 0 || *host.record(t) != recorded {
		t.Fatal("a refused rename must change nothing")
	}

	delete(host.machine.instance.Config, meta.KeyV2MachineTunnelHostnames)
	result, err := creator.DeployKitchen(context.Background(), renamed)
	if err != nil {
		t.Fatal(err)
	}
	if host.record(t).Hostname != "cook.example.com" || !strings.Contains(host.machine.files[KitchenEnvPath], `APP_URL="https://cook.example.com"`) || result.Fingerprint != recorded.Fingerprint {
		t.Fatalf("once the old hostname is unpublished the Kitchen is renamed in place: %+v", host.record(t))
	}
}

// The certificate that gets trusted is the one this command made. A
// certificate somebody put on the Machine is neither trusted nor rescoped.
func TestDeployKitchenNeverTrustsACertificateFoundOnTheMachine(t *testing.T) {
	host := newFakeKitchenHost(kitchenTestOwnerKey)
	first := deployKitchenForTest(t, host)
	memberPEM, memberFingerprint := foreignCertificate(t)
	member := api.Certificate{Fingerprint: memberFingerprint, CertificatePut: api.CertificatePut{
		Name: "sandcastle-bob", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-bob-default", "sc2-acme-services"},
	}}
	host.trust = append(host.trust, member)
	host.machine.files[kitchenClientCertPath] = memberPEM

	second, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil {
		t.Fatal(err)
	}
	if second.Fingerprint == first.Fingerprint || second.Fingerprint == memberFingerprint || host.record(t).Fingerprint != second.Fingerprint {
		t.Fatalf("a new pair must be made and recorded: first %s, member %s, second %s", first.Fingerprint, memberFingerprint, second.Fingerprint)
	}
	byFingerprint := map[string]api.Certificate{}
	for _, cert := range host.trust {
		byFingerprint[cert.Fingerprint] = cert
	}
	if got := byFingerprint[memberFingerprint]; got.Name != "sandcastle-bob" || !slices.Equal(got.Projects, member.Projects) {
		t.Fatalf("the member's certificate must be left as it was: %+v", got)
	}
	if _, stale := byFingerprint[first.Fingerprint]; stale || len(host.trust) != 2 {
		t.Fatalf("the replaced Kitchen certificate must lose its trust entry: %+v", host.trust)
	}
	if got := byFingerprint[second.Fingerprint]; !slices.Equal(got.Projects, []string{"sc2-acme-boxes"}) {
		t.Fatalf("the new certificate is scoped to the Launch Project: %+v", got)
	}
}

func assertKitchenDestroyed(t *testing.T, host *fakeKitchenHost, ownKeys string) {
	t.Helper()
	if host.machine.instance != nil {
		t.Error("the Machine must be deleted")
	}
	if len(host.trust) != 0 {
		t.Errorf("the trust entry must be removed: %+v", host.trust)
	}
	if host.record(t) != nil {
		t.Error("the Kitchen record must be removed")
	}
	if strings.Contains(host.machine.authorizedKeys(), tenant.SSHKeyMaterial(kitchenTestSSHKey)) {
		t.Error("new Machines of the tenant must no longer authorize the Kitchen's key")
	}
	if got := host.projects["sc2-acme"].Config[keyV2SSHKey]; got != ownKeys {
		t.Errorf("the tenant's own keys must be left alone: %q, want %q", got, ownKeys)
	}
}

func TestDestroyKitchen(t *testing.T) {
	ctx := context.Background()

	t.Run("a tenant with no SSH key of its own", func(t *testing.T) {
		host := newFakeKitchenHost()
		deployKitchenForTest(t, host)
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err != nil {
			t.Fatal(err)
		}
		assertKitchenDestroyed(t, host, "")
	})

	t.Run("a tenant with its own key keeps it", func(t *testing.T) {
		host := newFakeKitchenHost(kitchenTestOwnerKey)
		deployKitchenForTest(t, host)
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err != nil {
			t.Fatal(err)
		}
		assertKitchenDestroyed(t, host, kitchenTestOwnerKey)
		if !strings.Contains(host.machine.authorizedKeys(), "AAAAOwner") {
			t.Error("the tenant's own key must stay authorized")
		}
	})

	t.Run("a stopped Machine needs no start", func(t *testing.T) {
		host := newFakeKitchenHost()
		deployKitchenForTest(t, host)
		host.machine.instance.Status, host.machine.instance.StatusCode = "Stopped", api.Stopped
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err != nil {
			t.Fatal(err)
		}
		assertKitchenDestroyed(t, host, "")
	})

	t.Run("a run that failed at the Machine is finished by the next", func(t *testing.T) {
		host := newFakeKitchenHost()
		deployKitchenForTest(t, host)
		host.machine.failDelete = true
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err == nil {
			t.Fatal("a destroy that cannot delete the Machine must fail")
		}
		if host.record(t) == nil {
			t.Fatal("the record must stay until everything else is gone: the next run starts from it")
		}
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err != nil {
			t.Fatal(err)
		}
		assertKitchenDestroyed(t, host, "")
	})

	t.Run("a run that failed at the record is finished by the next", func(t *testing.T) {
		host := newFakeKitchenHost()
		deployKitchenForTest(t, host)
		host.failProjectUpdate = true
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err == nil {
			t.Fatal("a destroy that cannot remove the record must fail")
		}
		if host.machine.instance != nil || host.record(t) == nil {
			t.Fatal("expected the Machine gone and the record still there")
		}
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err != nil {
			t.Fatal(err)
		}
		assertKitchenDestroyed(t, host, "")
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err == nil || !strings.Contains(err.Error(), "has no Kitchen") {
			t.Fatalf("a destroyed Kitchen is gone: %v", err)
		}
	})

	t.Run("a published Kitchen is refused with the command to run", func(t *testing.T) {
		host := newFakeKitchenHost()
		deployKitchenForTest(t, host)
		host.machine.instance.Config[meta.KeyV2MachineTunnelHostnames] = "kitchen.example.com"
		err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme")
		if err == nil || !strings.Contains(err.Error(), "`sc tunnel unpublish services:kitchen --hostname kitchen.example.com`") {
			t.Fatalf("err = %v", err)
		}
		if host.machine.instance == nil || len(host.trust) != 1 || host.record(t) == nil {
			t.Fatal("a refused destroy must remove nothing")
		}
	})

	t.Run("a certificate found on the Machine is not removed", func(t *testing.T) {
		host := newFakeKitchenHost()
		deployKitchenForTest(t, host)
		memberPEM, memberFingerprint := foreignCertificate(t)
		host.trust = append(host.trust, api.Certificate{Fingerprint: memberFingerprint, CertificatePut: api.CertificatePut{
			Name: "sandcastle-bob", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-bob-default"},
		}})
		host.machine.files[kitchenClientCertPath] = memberPEM
		if err := (TenantCreator{Server: host}).DestroyKitchen(ctx, "sc2", "acme"); err != nil {
			t.Fatal(err)
		}
		if len(host.trust) != 1 || host.trust[0].Fingerprint != memberFingerprint {
			t.Fatalf("only the recorded certificate may be removed: %+v", host.trust)
		}
	})
}

// The Kitchen's key does not count as a login key of the tenant: with it
// recorded, the tenant's one own key is still its last.
func TestTheKitchensKeyIsNotALoginKeyOfTheTenant(t *testing.T) {
	host := newFakeKitchenHost(kitchenTestOwnerKey)
	deployKitchenForTest(t, host)
	_, err := TenantCreator{Server: host}.RemoveTenantSSHKeyV2(context.Background(), "sc2", "acme", kitchenTestOwnerKey)
	if err == nil || !strings.Contains(err.Error(), "last SSH key") {
		t.Fatalf("err = %v", err)
	}
}

// `sc-adm update` and `kitchen status` find the Kitchen from the tenant's
// record. A Machine that calls itself a Kitchen is an ordinary Machine.
func TestKitchensAreFoundFromTheRecordNotFromWhatAMachineSays(t *testing.T) {
	host := newFakeKitchenHost(kitchenTestOwnerKey)
	host.instances = []api.InstanceFull{
		fullInstance("sc2-acme-default", "mine", meta.KindKitchen, "acme", "v0.1.0", "Running"),
		fullInstance("sc2-acme-services", "kitchen", "", "", "v0.30.0", "Running"),
		fullInstance("sc2-acme", "sidecar", meta.KindSidecar, "acme", "v0.30.0", "Running"),
	}
	components, err := TenantCreator{Server: host}.ListBinaryVersions()
	if err != nil {
		t.Fatal(err)
	}
	var kitchens []ComponentVersion
	for _, component := range components {
		if component.Kind == meta.KindKitchen {
			kitchens = append(kitchens, component)
		}
	}
	if len(kitchens) != 1 || kitchens[0].Project != "sc2-acme-services" || kitchens[0].Instance != "kitchen" || kitchens[0].Tenant != "acme" || kitchens[0].BinaryVersion != "v0.30.0" {
		t.Fatalf("kitchens = %+v", kitchens)
	}
	if last := components[len(components)-1]; len(components) != 2 || last.Kind != meta.KindKitchen || last.TenantManaged {
		t.Fatalf("the member's Machine is no component, and the Kitchen comes last: %+v", components)
	}

	refs, err := TenantCreator{Server: host}.ListKitchens()
	if err != nil || len(refs) != 1 || refs[0].Prefix != "sc2" || refs[0].Tenant != "acme" || refs[0].IncusProject != "sc2-acme-services" || refs[0].Record.Machine != "kitchen" {
		t.Fatalf("refs = %+v, err = %v", refs, err)
	}
	delete(host.projects["sc2-acme"].Config, meta.KeyV2Kitchen)
	if components, _ := (TenantCreator{Server: host}).ListBinaryVersions(); len(components) != 1 || components[0].Kind != meta.KindSidecar {
		t.Fatalf("without a record there is no Kitchen: %+v", components)
	}
}

// A member `alice` and a Shared Tenant `alice-team`: the Kitchen's Launch
// Project reads `sc2-alice-team-boxes`, which starts with alice's namespace
// `sc2-alice-`. A grant to alice must not take the Kitchen's certificate for
// one of her devices and widen it.
func TestAMemberGrantNeverWidensAKitchenCertificate(t *testing.T) {
	host := newFakeKitchenHost()
	_, kitchenFingerprint := foreignCertificate(t)
	host.trust = []api.Certificate{{Fingerprint: kitchenFingerprint, CertificatePut: api.CertificatePut{
		Name: KitchenCertificateName("sc2", "alice-team"), Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-alice-team-boxes"},
	}}}
	plan := usertrust.UserPlan{User: "alice", CertificateName: "sandcastle-sc2-alice", Projects: []string{"sc2-alice-team-default", "sc2-alice-team-services"}}
	err := TrustManager{Server: host}.GrantTenantMember(context.Background(), plan, "sc2-alice")
	if err == nil || !strings.Contains(err.Error(), "no live restricted certificate") {
		t.Fatalf("alice has no device here, so the grant must say so: %v", err)
	}
	if !slices.Equal(host.trust[0].Projects, []string{"sc2-alice-team-boxes"}) || host.rescoped != 0 {
		t.Fatalf("the Kitchen's certificate was widened: %v", host.trust[0].Projects)
	}

	for _, project := range append(v2TenantProjects("sc2", "alice", "default"), v2TenantProjects("sc2", "alice-team", "boxes")...) {
		host.projects[project.Name] = &project
	}
	_, aliceFingerprint := foreignCertificate(t)
	host.trust = append(host.trust, api.Certificate{Fingerprint: aliceFingerprint, CertificatePut: api.CertificatePut{
		Name: "sandcastle-other-install-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-alice-default"},
	}})
	if err := (TrustManager{Server: host}).GrantTenantMember(context.Background(), plan, "sc2-alice"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(host.trust[0].Projects, []string{"sc2-alice-team-boxes"}) {
		t.Fatalf("the Kitchen's certificate was widened: %v", host.trust[0].Projects)
	}
	if !slices.Contains(host.trust[1].Projects, "sc2-alice-team-services") {
		t.Fatalf("alice's own device must get the projects: %v", host.trust[1].Projects)
	}
}

func TestKitchenStatusReadsTheRecord(t *testing.T) {
	host := newFakeKitchenHost()
	req := kitchenTestRequest("")
	req.Settings.SimulateGitHubToken = "sim"
	creator := TenantCreator{Server: host}
	if _, err := creator.DeployKitchen(context.Background(), req); err != nil {
		t.Fatal(err)
	}
	// A certificate somebody put on the Machine does not change what status
	// reports as the Kitchen's credential.
	host.machine.files[kitchenClientCertPath], _ = foreignCertificate(t)
	status, err := creator.KitchenStatus(context.Background(), "sc2", "acme")
	if err != nil {
		t.Fatal(err)
	}
	if status.IncusProject != "sc2-acme-services" || status.Machine != "kitchen" || status.Hostname != "kitchen.example.com" ||
		status.LaunchPath != "/sc2/acme/boxes" || !status.SimulateGitHub || status.BinaryVersion != "v0.30.0" || status.Health == "" {
		t.Fatalf("status = %+v", status)
	}
	if !slices.Equal(status.CredentialProjects, []string{"sc2-acme-boxes"}) {
		t.Fatalf("credential projects = %v", status.CredentialProjects)
	}
	for _, unit := range []string{KitchenWebUnit, KitchenQueueUnit, KitchenBakeUnit, KitchenSchedulerTimerUnit} {
		if _, ok := status.Units[unit]; !ok {
			t.Errorf("status must report %s: %v", unit, status.Units)
		}
	}
	host.machine.instance = nil
	if status, err = creator.KitchenStatus(context.Background(), "sc2", "acme"); err != nil || status.State != "missing" {
		t.Fatalf("a Kitchen whose Machine is gone is reported as missing: %+v, %v", status, err)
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
	for _, hostname := range []string{"sc2.example.com\nremote_tenants: {}", "sc2 example.com", "localhost"} {
		injected := kitchenTestRequest("s")
		injected.AuthHostname = hostname
		if _, err := planKitchen(host, injected); err == nil {
			t.Errorf("the Auth Hostname %q goes into a YAML file and must be refused", hostname)
		}
	}
	for _, address := range []string{"http://host.example.com", "https://host.example.com\n    project: default", "host.example.com:8443"} {
		injected := kitchenTestRequest("s")
		injected.IncusAddress = address
		if _, err := planKitchen(host, injected); err == nil {
			t.Errorf("the Incus address %q must be refused", address)
		}
	}
	override := kitchenTestRequest("s")
	override.IncusAddress = "https://host.example.com:443"
	if plan, _ := planKitchen(host, override); plan.IncusAddress != "https://host.example.com:443" {
		t.Fatalf("Incus address override ignored: %q", plan.IncusAddress)
	}
}

func TestKitchenEnvironmentCarriesTheArchiveKeepTime(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	if env := kitchenEnv(plan, KitchenSettings{ArchiveDays: 14}); !strings.Contains(env, "KITCHEN_ARCHIVE_DAYS=\"14\"\n") {
		t.Errorf("the archive keep time is not in the environment file:\n%s", env)
	}
}

func TestKitchenEnvironmentCarriesHerdrLinks(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	if env := kitchenEnv(plan, KitchenSettings{}); !strings.Contains(env, "KITCHEN_HERDR_LINKS=\"false\"\n") {
		t.Errorf("herdr links are not off by default:\n%s", env)
	}
	if env := kitchenEnv(plan, KitchenSettings{HerdrLinks: true}); !strings.Contains(env, "KITCHEN_HERDR_LINKS=\"true\"\n") {
		t.Errorf("herdr links are not on:\n%s", env)
	}
}

func TestKitchenEnvironmentCarriesTheGitCache(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	if env := kitchenEnv(plan, KitchenSettings{}); !strings.Contains(env, "KITCHEN_GIT_CACHE=\"true\"\n") {
		t.Errorf("the git cache is not on by default:\n%s", env)
	}
	if env := kitchenEnv(plan, KitchenSettings{NoGitCache: true}); !strings.Contains(env, "KITCHEN_GIT_CACHE=\"false\"\n") {
		t.Errorf("the git cache is not off:\n%s", env)
	}
}

func TestKitchenEnvironmentCarriesCleanup(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	fresh := kitchenEnv(plan, KitchenSettings{})
	for _, want := range []string{
		`KITCHEN_CLEANUP="off"`,
		`KITCHEN_CLEANUP_IDLE_DAYS="3"`,
		`KITCHEN_CLEANUP_STOPPED_DAYS="30"`,
		`KITCHEN_CLEANUP_CLOSED_DAYS="7"`,
		`KITCHEN_CLEANUP_EVERY_HOURS="24"`,
	} {
		if !strings.Contains(fresh, want+"\n") {
			t.Errorf("a deploy that says nothing of Cleanup lacks %s:\n%s", want, fresh)
		}
	}
	set := kitchenEnv(plan, KitchenSettings{
		Cleanup: " Report ", CleanupIdleDays: 0.00002, CleanupStoppedDays: 1.5, CleanupClosedDays: 1, CleanupEveryHours: 0.5,
	})
	for _, want := range []string{
		`KITCHEN_CLEANUP="report"`,
		`KITCHEN_CLEANUP_IDLE_DAYS="0.00002"`,
		`KITCHEN_CLEANUP_STOPPED_DAYS="1.5"`,
		`KITCHEN_CLEANUP_CLOSED_DAYS="1"`,
		`KITCHEN_CLEANUP_EVERY_HOURS="0.5"`,
	} {
		if !strings.Contains(set, want+"\n") {
			t.Errorf("the environment file lacks %s:\n%s", want, set)
		}
	}
}

func TestKitchenEnvironmentCarriesTheBoxToken(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	if env := kitchenEnv(plan, KitchenSettings{}); !strings.Contains(env, "KITCHEN_BOX_TOKEN=\"app\"\n") {
		t.Errorf("a Box does not get the App's token by default:\n%s", env)
	}
	if env := kitchenEnv(plan, KitchenSettings{BoxToken: " Launcher "}); !strings.Contains(env, "KITCHEN_BOX_TOKEN=\"launcher\"\n") {
		t.Errorf("a Box does not get its launcher's token:\n%s", env)
	}
	if err := ValidateKitchenExtraEnv([]KitchenEnvLine{{Key: "KITCHEN_BOX_TOKEN", Value: "launcher"}}); err == nil {
		t.Error("--env-file sets KITCHEN_BOX_TOKEN past --box-token")
	}
}

func TestDeployKitchenKeepsTheBoxTokenUntilTheOperatorNamesAnother(t *testing.T) {
	host := newFakeKitchenHost()
	creator, machine := TenantCreator{Server: host}, host.machine
	req := kitchenTestRequest("s3cret")
	req.Settings.BoxToken = "launcher"
	if _, err := creator.DeployKitchen(context.Background(), req); err != nil {
		t.Fatal(err)
	}
	env := machine.files[KitchenEnvPath]
	if !strings.Contains(env, "KITCHEN_BOX_TOKEN=\"launcher\"\n") {
		t.Fatalf("launcher mode is not written:\n%s", env)
	}

	kept, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil || len(kept.Changed) != 0 || machine.files[KitchenEnvPath] != env {
		t.Fatalf("a deploy that names no box token keeps launcher: err %v, changed %v\n%s", err, kept.Changed, machine.files[KitchenEnvPath])
	}

	back := kitchenTestRequest("s3cret")
	back.Settings.BoxToken = "app"
	if _, err := creator.DeployKitchen(context.Background(), back); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(machine.files[KitchenEnvPath], "KITCHEN_BOX_TOKEN=\"app\"\n") {
		t.Fatalf("--box-token app does not go back:\n%s", machine.files[KitchenEnvPath])
	}
}

func TestDeployKitchenKeepsTheAdmissionUntilTheOperatorNamesAnother(t *testing.T) {
	host := newFakeKitchenHost()
	creator, machine := TenantCreator{Server: host}, host.machine
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatal(err)
	}
	if env := machine.files[KitchenEnvPath]; !strings.Contains(env, "KITCHEN_ADMISSION=\"organization\"\n") {
		t.Fatalf("a fresh Kitchen does not admit by organization:\n%s", env)
	}
	if err := ValidateKitchenExtraEnv([]KitchenEnvLine{{Key: "KITCHEN_ADMISSION", Value: "network"}}); err == nil {
		t.Error("--env-file sets KITCHEN_ADMISSION past --admission")
	}

	req := kitchenTestRequest("s3cret")
	req.Settings.Admission = "network"
	result, err := creator.DeployKitchen(context.Background(), req)
	if err != nil {
		t.Fatal(err)
	}
	env := machine.files[KitchenEnvPath]
	if !strings.Contains(env, "KITCHEN_ADMISSION=\"network\"\n") || result.Admission != "network" {
		t.Fatalf("network admission is not written (result %q):\n%s", result.Admission, env)
	}

	kept, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil || len(kept.Changed) != 0 || machine.files[KitchenEnvPath] != env || kept.Admission != "network" {
		t.Fatalf("a deploy that names no admission keeps network: err %v, changed %v\n%s", err, kept.Changed, machine.files[KitchenEnvPath])
	}
	status, err := creator.KitchenStatus(context.Background(), "sc2", "acme")
	if err != nil || status.Admission != "network" {
		t.Fatalf("status admission = %q, err %v", status.Admission, err)
	}

	back := kitchenTestRequest("s3cret")
	back.Settings.Admission = "organization"
	if _, err := creator.DeployKitchen(context.Background(), back); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(machine.files[KitchenEnvPath], "KITCHEN_ADMISSION=\"organization\"\n") {
		t.Fatalf("--admission organization does not go back:\n%s", machine.files[KitchenEnvPath])
	}
}

func TestDeployKitchenKeepsANetworkKitchenOffThePublicInternet(t *testing.T) {
	host := newFakeKitchenHost()
	creator, machine := TenantCreator{Server: host}, host.machine
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatal(err)
	}
	published := kitchenTestRequest("s3cret")
	published.Settings.Admission, published.Publish = "network", true
	machine.writes = nil
	_, err := creator.DeployKitchen(context.Background(), published)
	if err == nil || !strings.Contains(err.Error(), "deploy it without --publish") || len(machine.writes) != 0 {
		t.Fatalf("--admission network --publish: err %v, writes %v", err, machine.writes)
	}

	machine.instance.Config[meta.KeyV2MachineTunnelHostnames] = "kitchen.example.com"
	tunneled := kitchenTestRequest("s3cret")
	tunneled.Settings.Admission = "network"
	_, err = creator.DeployKitchen(context.Background(), tunneled)
	if err == nil || !strings.Contains(err.Error(), "`sc tunnel unpublish services:kitchen --hostname kitchen.example.com`") || len(machine.writes) != 0 {
		t.Fatalf("--admission network with a kept tunnel must name the unpublish command: err %v, writes %v", err, machine.writes)
	}

	// A network Kitchen that someone published by hand is refused on its next deploy too.
	delete(machine.instance.Config, meta.KeyV2MachineTunnelHostnames)
	if _, err := creator.DeployKitchen(context.Background(), tunneled); err != nil {
		t.Fatal(err)
	}
	machine.instance.Config[meta.KeyV2MachineTunnelHostnames] = "kitchen.example.com"
	env := machine.files[KitchenEnvPath]
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err == nil || !strings.Contains(err.Error(), "sc tunnel unpublish") {
		t.Fatalf("a kept network admission with a tunnel: err %v", err)
	}
	keptPublish := kitchenTestRequest("s3cret")
	keptPublish.Publish = true
	delete(machine.instance.Config, meta.KeyV2MachineTunnelHostnames)
	if _, err := creator.DeployKitchen(context.Background(), keptPublish); err == nil || !strings.Contains(err.Error(), "without --publish") {
		t.Fatalf("a kept network admission with --publish: err %v", err)
	}
	if machine.files[KitchenEnvPath] != env {
		t.Fatalf("a refused deploy of a network Kitchen rewrote its environment:\n%s", machine.files[KitchenEnvPath])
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
		GitHubURL:           "https://github.example.com",
		Extra:               []KitchenEnvLine{{Key: "KITCHEN_PROXY_URL", Value: "http://proxy.example.com"}},
	})
	for _, want := range []string{
		`GITHUB_CLIENT_ID="Iv1.abc"`,
		`GITHUB_URL="https://github.example.com"`,
		`KITCHEN_PROXY_URL="http://proxy.example.com"`,
		`APP_ENV="production"`,
		`APP_URL="https://kitchen.example.com"`,
		`SERVER_PORT="8080"`,
		`DATABASE_URL="sqlite:///var/lib/kitchen/data/kitchen.sqlite?mode=rwc"`,
		`KITCHEN_LAUNCH_PROJECT="/sc2/acme/boxes"`,
		`KITCHEN_GITHUB_ORG="acme-org"`,
		`KITCHEN_ADMINS="alice,bob"`,
		`KITCHEN_SIMULATE_GITHUB_TOKEN="sim"`,
		`KITCHEN_BOX_IMAGE="kitchen-box-latest"`,
		`KITCHEN_ARCHIVE_DAYS="0"`,
		`GITHUB_CLIENT_SECRET="se\"cr\\etINJECTED=1"`,
	} {
		if !strings.Contains(env, "\n"+want+"\n") {
			t.Errorf("environment file lacks %s:\n%s", want, env)
		}
	}
	if strings.Contains(kitchenEnv(plan, KitchenSettings{}), "GITHUB_URL") {
		t.Error("without a GitHub address the file must not name GITHUB_URL: empty is not github.com")
	}
	for name, extra := range map[string][]KitchenEnvLine{
		"a name the deploy writes": {{Key: "KITCHEN_ADMINS", Value: "mallory"}},
		"the app key":              {{Key: "APP_KEY", Value: "x"}},
		"a lower-case name":        {{Key: "proxy", Value: "x"}},
		"a name twice":             {{Key: "A", Value: "1"}, {Key: "A", Value: "2"}},
	} {
		if ValidateKitchenExtraEnv(extra) == nil {
			t.Errorf("%s was accepted as an extra setting", name)
		}
	}
	if err := ValidateKitchenExtraEnv([]KitchenEnvLine{{Key: "KITCHEN_PROXY_URL", Value: "http://p"}, {Key: "KITCHEN_PROXY_API_KEY", Value: "k"}}); err != nil {
		t.Errorf("settings the deploy has no flag for were refused: %v", err)
	}
	if strings.Contains(env, "APP_KEY") {
		t.Error("APP_KEY must not be in the file a deploy rewrites")
	}
	if strings.Contains(env, "\nINJECTED=1") {
		t.Error("a line break in a value must not start a new assignment")
	}
	for name, unit := range map[string]string{"web": kitchenWebUnit(), "queue": kitchenQueueUnit(), "bake": kitchenBakeUnit(), "scheduler": kitchenSchedulerUnit()} {
		for _, want := range []string{"User=kitchen", "WorkingDirectory=/var/lib/kitchen/app", "EnvironmentFile=/etc/kitchen/env", "EnvironmentFile=/etc/kitchen/app.key"} {
			if !strings.Contains(unit, want) {
				t.Errorf("%s unit lacks %s", name, want)
			}
		}
	}
	if !strings.Contains(kitchenQueueUnit(), "\nKillMode=mixed\n") || strings.Contains(kitchenWebUnit(), "KillMode") {
		t.Errorf("a stop must signal the queue worker alone, and the web server with what it started:\n%s", kitchenQueueUnit())
	}
	if !strings.Contains(kitchenQueueUnit(), "ExecStart=/usr/local/bin/kitchen queue:work\n") ||
		!strings.Contains(kitchenSchedulerUnit(), "ExecStart=/usr/local/bin/kitchen schedule:run\n") {
		t.Error("the queue worker and the scheduler run the framework's commands")
	}
	// A bake takes minutes; a Launch must not wait behind it on the one worker.
	if !strings.Contains(kitchenBakeUnit(), "ExecStart=/usr/local/bin/kitchen queue:work --queue=bakes,sessions\n") ||
		!strings.Contains(kitchenBakeUnit(), "\nKillMode=mixed\n") {
		t.Errorf("the bakes have a worker of their own:\n%s", kitchenBakeUnit())
	}
	appKey := kitchenAppKeyScript("kitchen.example.com")
	if umask, write := strings.Index(appKey, "umask 077\n"), strings.Index(appKey, "> "+KitchenAppKeyPath); umask < 0 || write < umask {
		t.Errorf("APP_KEY must be written under umask 077, so that only root reads it:\n%s", appKey)
	}
	if !strings.Contains(kitchenHealthScript("kitchen.example.com", 3), `Host: kitchen.example.com`) {
		t.Error("the health probe must send the Kitchen's host")
	}
}

// Every setting a deploy flag writes is refused in --env-file: the later line
// would silently win over the flag.
func TestKitchenExtraEnvRefusesEverySettingADeployFlagWrites(t *testing.T) {
	for _, name := range []string{
		"KITCHEN_ARCHIVE_DAYS", "KITCHEN_HERDR_LINKS",
		"KITCHEN_BRAIN_URL", "KITCHEN_BRAIN_TOKEN", "KITCHEN_BRAIN_PAGE_URL",
		"KITCHEN_SUMMARY_MODEL_URL", "KITCHEN_SUMMARY_MODEL_KEY", "KITCHEN_SUMMARY_MODEL",
		"KITCHEN_CLEANUP", "KITCHEN_CLEANUP_IDLE_DAYS", "KITCHEN_CLEANUP_STOPPED_DAYS",
		"KITCHEN_CLEANUP_CLOSED_DAYS", "KITCHEN_CLEANUP_EVERY_HOURS",
		"GITHUB_CLIENT_ID", "GITHUB_CLIENT_SECRET", "GITHUB_URL",
		"KITCHEN_GITHUB_CLIENT_ID", "KITCHEN_GITHUB_CLIENT_SECRET", "KITCHEN_SIMULATE_GITHUB_TOKEN",
		"KITCHEN_GITHUB_ORG", "KITCHEN_BOX_IMAGE", "KITCHEN_LAUNCH_PROJECT",
	} {
		err := ValidateKitchenExtraEnv([]KitchenEnvLine{{Key: name, Value: "x"}})
		if err == nil || !strings.Contains(err.Error(), name+" is written by the deploy itself") {
			t.Errorf("%s in --env-file: err = %v, want it refused as the deploy's own", name, err)
		}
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
	certificate, fingerprint := foreignCertificate(t)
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
	if removed, err := manager.RemoveKitchenCertificate(context.Background(), fingerprint, ""); err != nil || removed != 1 || len(host.trust) != 0 {
		t.Fatalf("removed = %v, err = %v, trust = %v", removed, err, host.trust)
	}
	if removed, err := manager.RemoveKitchenCertificate(context.Background(), fingerprint, "kitchen-sc2-acme"); err != nil || removed != 0 {
		t.Fatalf("an entry that is gone is already removed: removed = %v, err = %v", removed, err)
	}
}

func TestUpdateKitchenMigratesBeforeRestartAndStampsTheVersion(t *testing.T) {
	host := newFakeKitchenHost()
	leftovers, err := TenantCreator{Server: host}.UpdateKitchen("sc2-acme-services", "kitchen",
		KitchenBinaries{Kitchen: []byte("new-kitchen"), SC: []byte("new-sc"), Version: "v0.31.0"})
	if err != nil {
		t.Fatal(err)
	}
	machine := host.machine
	if machine.files[KitchenBinaryPath] != "new-kitchen" || machine.files[KitchenSandcastlePath] != "new-sc" {
		t.Fatalf("both binaries must be replaced: %v", machine.writes)
	}
	if !slices.Equal(machine.scripts, []string{"git", "migrate", "secret-leftovers", "restart", "restart", "restart"}) {
		t.Fatalf("update must install git, migrate, list the secret leftovers, then restart the web server and both workers; ran %v", machine.scripts)
	}
	if machine.files["/etc/systemd/system/"+KitchenBakeUnit] != kitchenBakeUnit() {
		t.Fatalf("a Kitchen deployed before the bake worker must get its unit on update: %v", machine.writes)
	}
	if want := strings.Split(strings.TrimSpace(fakeKitchenSecretLeftovers), "\n"); !slices.Equal(leftovers, want) {
		t.Fatalf("update must return the Kitchen's listing as printed, got %q", leftovers)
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

// Issue #338: every deploy lists the repository secrets from before GitHub's
// repository id, which wait for an operator, and places none: the one Kitchen
// command it runs for them is the listing. It returns the listing as the
// Kitchen printed it, indentation included. A listing that does not finish
// does not fail the deploy, and the deploy says where its log is instead of
// printing it.
func TestDeployKitchenListsSecretLeftoversAndPlacesNone(t *testing.T) {
	host := newFakeKitchenHost()
	creator := TenantCreator{Server: host}

	first, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil {
		t.Fatal(err)
	}
	scripts := host.machine.scripts
	if migrate, listing := slices.Index(scripts, "migrate"), slices.Index(scripts, "secret-leftovers"); migrate < 0 || listing < migrate {
		t.Fatalf("the listing runs after the migrations, ran %v", scripts)
	}
	if want := strings.Split(strings.TrimSpace(fakeKitchenSecretLeftovers), "\n"); !slices.Equal(first.RepositorySecrets, want) {
		t.Fatalf("the deploy must return the listing as printed, result %q", first.RepositorySecrets)
	}

	host.machine.scripts = nil
	host.machine.noLeftovers = true
	second, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil || len(second.Changed) != 0 || len(second.RepositorySecrets) != 0 {
		t.Fatalf("second deploy: err %v, changed %v, repository secrets %q", err, second.Changed, second.RepositorySecrets)
	}
	if !slices.Contains(host.machine.scripts, "secret-leftovers") {
		t.Fatalf("every deploy runs the listing, ran %v", host.machine.scripts)
	}

	host.machine.failOnce = "secret-leftovers"
	third, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil {
		t.Fatalf("a listing that fails must not fail the deploy: %v", err)
	}
	if len(third.RepositorySecrets) != 1 ||
		!strings.Contains(third.RepositorySecrets[0], "the Kitchen did not finish `kitchen secrets:leftovers`") ||
		!strings.Contains(third.RepositorySecrets[0], kitchenSecretLeftoversLog) {
		t.Fatalf("the deploy must say that the listing did not finish and where its log is, result %q", third.RepositorySecrets)
	}
	if len(third.RepositorySecrets[0]) > 300 || strings.Contains(third.RepositorySecrets[0], "stderr") {
		t.Fatalf("the deploy must not print the command's stderr, result %q", third.RepositorySecrets)
	}
}

// Issue #338: the listing has a time limit, keeps the Kitchen's log lines out
// of the deploy's output, and no deploy or update script names a command that
// places a secret.
func TestTheSecretLeftoversScriptIsBoundedAndPlacesNothing(t *testing.T) {
	script := kitchenSecretLeftoversScript()
	for _, want := range []string{" -p RuntimeMaxSec=120 ", KitchenBinaryPath + " secrets:leftovers 2>" + kitchenSecretLeftoversLog} {
		if !strings.Contains(script, want) {
			t.Fatalf("the script lacks %q:\n%s", want, script)
		}
	}
	if strings.Contains(script, "place") || strings.Contains(script, "--yes") {
		t.Fatalf("the script must place nothing:\n%s", script)
	}
	if strings.Contains(kitchenMigrateScript(), "RuntimeMaxSec") {
		t.Fatal("the time limit is the listing's alone")
	}
}

// Issue #277: a deploy without a client id asks the Kitchen for its one-time
// GitHub App setup link, and only then.
func TestDeployKitchenAsksForTheSetupLinkOnlyWithoutAGitHubClient(t *testing.T) {
	deploy := func(t *testing.T, host *fakeKitchenHost, change func(*KitchenSettings)) (KitchenDeployResult, error) {
		t.Helper()
		req := kitchenTestRequest("s3cret")
		change(&req.Settings)
		host.machine.scripts = nil
		return TenantCreator{Server: host}.DeployKitchen(context.Background(), req)
	}
	noClient := func(settings *KitchenSettings) { settings.GitHubClientID, settings.GitHubClientSecret = "", "" }

	t.Run("a client id given by hand needs no link", func(t *testing.T) {
		host := newFakeKitchenHost()
		result, err := deploy(t, host, func(*KitchenSettings) {})
		if err != nil || result.GitHubAppSetupURL != "" || slices.Contains(host.machine.scripts, "setup-link") {
			t.Fatalf("err %v, link %q, ran %v", err, result.GitHubAppSetupURL, host.machine.scripts)
		}
	})

	t.Run("a client id given by hand and no App: the Kitchen launches no Box, and the result says so", func(t *testing.T) {
		host := newFakeKitchenHost()
		result, err := deploy(t, host, func(*KitchenSettings) {})
		if err != nil || !result.GitHubAppMissing {
			t.Fatalf("err %v, missing %v, ran %v", err, result.GitHubAppMissing, host.machine.scripts)
		}
		if health, asked := slices.Index(host.machine.scripts, "healthz"), slices.Index(host.machine.scripts, "box-tokens"); health < 0 || asked < health {
			t.Fatalf("the Kitchen was asked before it answered /healthz: %v", host.machine.scripts)
		}
	})

	t.Run("a client id given by hand beside the Kitchen's own App is no warning", func(t *testing.T) {
		host := newFakeKitchenHost()
		host.machine.hasGitHubApp = true
		result, err := deploy(t, host, func(*KitchenSettings) {})
		if err != nil || result.GitHubAppMissing {
			t.Fatalf("err %v, missing %v", err, result.GitHubAppMissing)
		}
	})

	t.Run("a Kitchen that cannot say whether it has its App does not fail the deploy", func(t *testing.T) {
		host := newFakeKitchenHost()
		host.machine.failOnce = "box-tokens"
		result, err := deploy(t, host, func(*KitchenSettings) {})
		if err != nil || result.GitHubAppMissing {
			t.Fatalf("err %v, missing %v", err, result.GitHubAppMissing)
		}
	})

	t.Run("simulated GitHub and a Kitchen with a setup link are not asked", func(t *testing.T) {
		host := newFakeKitchenHost()
		result, err := deploy(t, host, func(settings *KitchenSettings) {
			noClient(settings)
			settings.SimulateGitHubToken = "sim"
		})
		if err != nil || result.GitHubAppMissing || slices.Contains(host.machine.scripts, "box-tokens") {
			t.Fatalf("simulated: err %v, missing %v, ran %v", err, result.GitHubAppMissing, host.machine.scripts)
		}
		host = newFakeKitchenHost()
		result, err = deploy(t, host, noClient)
		if err != nil || result.GitHubAppMissing || result.GitHubAppSetupURL == "" || slices.Contains(host.machine.scripts, "box-tokens") {
			t.Fatalf("with a link: err %v, missing %v, ran %v", err, result.GitHubAppMissing, host.machine.scripts)
		}
	})

	t.Run("simulated GitHub needs no link", func(t *testing.T) {
		host := newFakeKitchenHost()
		result, err := deploy(t, host, func(settings *KitchenSettings) {
			noClient(settings)
			settings.SimulateGitHubToken = "sim"
		})
		if err != nil || result.GitHubAppSetupURL != "" || slices.Contains(host.machine.scripts, "setup-link") {
			t.Fatalf("err %v, link %q, ran %v", err, result.GitHubAppSetupURL, host.machine.scripts)
		}
	})

	t.Run("no client: the Kitchen's link, after /healthz, and a new one on every run", func(t *testing.T) {
		host := newFakeKitchenHost()
		first, err := deploy(t, host, noClient)
		if err != nil || first.GitHubAppSetupURL != "https://kitchen.example.com/setup/github-app?token=link-1" {
			t.Fatalf("err %v, link %q", err, first.GitHubAppSetupURL)
		}
		if health, link := slices.Index(host.machine.scripts, "healthz"), slices.Index(host.machine.scripts, "setup-link"); health < 0 || link < health {
			t.Fatalf("the link is asked for once the Kitchen answers, ran %v", host.machine.scripts)
		}
		second, err := deploy(t, host, noClient)
		if err != nil || second.GitHubAppSetupURL != "https://kitchen.example.com/setup/github-app?token=link-2" || len(second.Changed) != 0 {
			t.Fatalf("err %v, link %q, changed %v", err, second.GitHubAppSetupURL, second.Changed)
		}
	})

	t.Run("an upgrade that names no client keeps the one the Kitchen has", func(t *testing.T) {
		host := newFakeKitchenHost()
		if _, err := deploy(t, host, func(*KitchenSettings) {}); err != nil {
			t.Fatal(err)
		}
		env := host.machine.files[KitchenEnvPath]
		result, err := deploy(t, host, noClient)
		if err != nil || result.GitHubAppSetupURL != "" || len(result.Changed) != 0 || host.machine.files[KitchenEnvPath] != env {
			t.Fatalf("err %v, link %q, changed %v, env\n%s", err, result.GitHubAppSetupURL, result.Changed, host.machine.files[KitchenEnvPath])
		}
	})

	t.Run("an upgrade that names no simulate token keeps simulated GitHub", func(t *testing.T) {
		host := newFakeKitchenHost()
		simulated := func(settings *KitchenSettings) {
			noClient(settings)
			settings.SimulateGitHubToken = `si"m\u`
		}
		if _, err := deploy(t, host, simulated); err != nil {
			t.Fatal(err)
		}
		result, err := deploy(t, host, noClient)
		if err != nil || result.GitHubAppSetupURL != "" || len(result.Changed) != 0 || !host.record(t).SimulateGitHub {
			t.Fatalf("err %v, link %q, changed %v", err, result.GitHubAppSetupURL, result.Changed)
		}
	})

	t.Run("the Kitchen's own App on request: the client goes and the link comes", func(t *testing.T) {
		host := newFakeKitchenHost()
		if _, err := deploy(t, host, func(*KitchenSettings) {}); err != nil {
			t.Fatal(err)
		}
		result, err := deploy(t, host, func(settings *KitchenSettings) {
			noClient(settings)
			settings.OwnGitHubApp = true
		})
		if err != nil || result.GitHubAppSetupURL == "" || strings.Contains(host.machine.files[KitchenEnvPath], "Iv1.abc") {
			t.Fatalf("err %v, link %q, env\n%s", err, result.GitHubAppSetupURL, host.machine.files[KitchenEnvPath])
		}
	})

	t.Run("a Kitchen that has its App prints none", func(t *testing.T) {
		host := newFakeKitchenHost()
		host.machine.hasGitHubApp = true
		result, err := deploy(t, host, noClient)
		if err != nil || result.GitHubAppSetupURL != "" {
			t.Fatalf("err %v, link %q", err, result.GitHubAppSetupURL)
		}
	})

	t.Run("a Kitchen that cannot say fails the deploy", func(t *testing.T) {
		host := newFakeKitchenHost()
		host.machine.failOnce = "setup-link"
		if _, err := deploy(t, host, noClient); err == nil || !strings.Contains(err.Error(), kitchenSetupLinkCommand) {
			t.Fatalf("err = %v", err)
		}
	})
}

func TestKitchenSetupLinkPassesOnOnlyThisKitchensLink(t *testing.T) {
	for printed, want := range map[string]string{
		"https://kitchen.example.com/setup/github-app?token=abc\n":           "https://kitchen.example.com/setup/github-app?token=abc",
		"note\n  https://kitchen.example.com/setup/github-app?token=abc  \n": "https://kitchen.example.com/setup/github-app?token=abc",
		"https://evil.example.com/setup/github-app?token=abc\n":              "",
		"https://kitchen.example.com/setup/github-app?token=\n":              "",
		"": "",
	} {
		if got := kitchenSetupLink(printed, "kitchen.example.com"); got != want {
			t.Errorf("kitchenSetupLink(%q) = %q, want %q", printed, got, want)
		}
	}
}

func TestKitchenEnvironmentCarriesTheBrainSummaries(t *testing.T) {
	plan, err := planKitchen(newFakeKitchenHost(), kitchenTestRequest("s"))
	if err != nil {
		t.Fatal(err)
	}
	off := kitchenEnv(plan, KitchenSettings{})
	for _, want := range []string{`KITCHEN_BRAIN_URL=""`, `KITCHEN_BRAIN_TOKEN=""`, `KITCHEN_SUMMARY_MODEL_URL=""`, `KITCHEN_SUMMARY_MODEL_KEY=""`, `KITCHEN_SUMMARY_MODEL="claude-sonnet-5-5"`} {
		if !strings.Contains(off, want+"\n") {
			t.Errorf("without brain settings the environment file lacks %s:\n%s", want, off)
		}
	}
	on := kitchenEnv(plan, KitchenSettings{
		BrainURL:        "http://mock.test",
		BrainToken:      "brain-s3cret",
		BrainPageURL:    "https://brain.example.com/p/",
		SummaryModelURL: "http://mock.test",
		SummaryModelKey: "model-s3cret",
		SummaryModel:    "test-model",
	})
	for _, want := range []string{
		`KITCHEN_BRAIN_URL="http://mock.test"`,
		`KITCHEN_BRAIN_TOKEN="brain-s3cret"`,
		`KITCHEN_BRAIN_PAGE_URL="https://brain.example.com/p/"`,
		`KITCHEN_SUMMARY_MODEL_URL="http://mock.test"`,
		`KITCHEN_SUMMARY_MODEL_KEY="model-s3cret"`,
		`KITCHEN_SUMMARY_MODEL="test-model"`,
	} {
		if !strings.Contains(on, want+"\n") {
			t.Errorf("the environment file lacks %s:\n%s", want, on)
		}
	}
}

func TestShellRetryingRunsUntilTheCommandSucceedsAndGivesUpAfterItsTries(t *testing.T) {
	count := filepath.Join(t.TempDir(), "count")
	// Fails until it has run three times.
	command := fmt.Sprintf(`{ echo x >>%s; [ "$(wc -l <%s)" -ge 3 ]; }`, count, count)
	runs := func() int {
		data, _ := os.ReadFile(count)
		return strings.Count(string(data), "x")
	}

	if out, err := exec.Command("sh", "-c", shellRetrying(command, 5, 0)).CombinedOutput(); err != nil {
		t.Fatalf("a command that works on its third run failed: %v\n%s", err, out)
	}
	if runs() != 3 {
		t.Fatalf("ran %d times, want 3", runs())
	}

	if err := os.Remove(count); err != nil {
		t.Fatal(err)
	}
	if err := exec.Command("sh", "-c", shellRetrying(command, 2, 0)).Run(); err == nil || runs() != 2 {
		t.Fatalf("two tries of a command that needs three: err = %v after %d runs", err, runs())
	}
	if !strings.Contains(kitchenMigrateScript(), "migrate --force") || !strings.Contains(kitchenMigrateScript(), "until ") {
		t.Fatalf("the migrate script is not retried: %s", kitchenMigrateScript())
	}
}

// Two installs share the Incus remote. The Kitchen record of the neighbour
// install `tc2` is not readable. The fleet listing still answers, with every
// other component and the readable Kitchen.
func TestAnUnreadableKitchenRecordDoesNotHideTheRestOfTheFleet(t *testing.T) {
	host := newFakeKitchenHost(kitchenTestOwnerKey)
	host.projects["tc2-beta"] = &api.Project{Name: "tc2-beta", ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "beta", keyV2Prefix: "tc2",
		meta.KeyV2Kitchen: `{"project":`,
	}}}
	host.instances = []api.InstanceFull{
		fullInstance("sc2-infra", "sc2-auth-app", meta.KindAuthApp, "", "v0.30.0", "Running"),
		fullInstance("sc2-acme-services", "kitchen", "", "", "v0.30.0", "Running"),
		fullInstance("tc2-infra", "tc2-auth-app", meta.KindAuthApp, "", "v0.30.0", "Running"),
	}
	components, err := TenantCreator{Server: host}.ListBinaryVersions()
	if err != nil {
		t.Fatalf("one unreadable record must not fail the listing: %v", err)
	}
	var rows []string
	for _, component := range components {
		rows = append(rows, component.Kind+" "+component.Project+"/"+component.Instance)
	}
	for _, want := range []string{"auth-app sc2-infra/sc2-auth-app", "auth-app tc2-infra/tc2-auth-app", "kitchen sc2-acme-services/kitchen"} {
		if !slices.Contains(rows, want) {
			t.Fatalf("row %q is missing: %v", want, rows)
		}
	}
	// The Kitchen that cannot be found is a row of its own, which names the
	// tenant's infra project and says why, so that nobody takes it for updated.
	last := components[len(components)-1]
	if last.Kind != meta.KindKitchen || last.Project != "tc2-beta" || last.Tenant != "beta" || last.Instance != "" || !strings.Contains(last.Error, "not readable") {
		t.Fatalf("the unreadable Kitchen has no row: %+v", last)
	}
	if len(components) != 4 {
		t.Fatalf("components = %+v", components)
	}
}

// `sc login`, `sc-adm tenant create` on an existing tenant and the broker's
// tenant provisioning all run CreateTenantV2 again, which renders the profile
// of the tenant's default project from its plan. The plan knows the tenant's
// own keys and the members it was asked for; the Kitchen's key and the stored
// members are on the infra project. A Machine made in that project afterwards
// must still authorize the Kitchen.
func TestTenantCreateRenderKeepsTheKitchensKey(t *testing.T) {
	for name, members := range map[string][]string{"shared tenant": {"bob"}, "plan without members": nil} {
		t.Run(name, func(t *testing.T) {
			host := newFakeKitchenHost(kitchenTestOwnerKey)
			host.projects["sc2-bob"] = &api.Project{Name: "sc2-bob", ProjectPut: api.ProjectPut{Config: map[string]string{
				meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: "bob", keyV2SSHKey: "ssh-ed25519 AAAABob bob@laptop", keyV2Prefix: "sc2",
			}}}
			deployKitchenForTest(t, host)
			if !strings.Contains(host.machine.authorizedKeys(), tenant.SSHKeyMaterial(kitchenTestSSHKey)) {
				t.Fatal("the deploy must have rendered the Kitchen's key")
			}
			plan := tenant.CreatePlanV2{
				Tenant: "acme", Prefix: "sc2", InfraProject: "sc2-acme", DefaultProject: "sc2-acme-boxes", DefaultProjectShort: "boxes",
				DefaultProfileUser: "dev", SSHPublicKey: kitchenTestOwnerKey, Members: members,
				DNSSuffix: "acme", DNSAddress: "10.248.7.3", PrivateCIDR: "10.248.7.0/24",
			}
			if err := (TenantCreator{Server: host}).renderProfilesAndPublishKeys(host, plan.Tenant, plan.InfraProject, v2CreateInfraConfig(host, plan), appProjectRender{plan: plan, short: plan.DefaultProjectShort}); err != nil {
				t.Fatal(err)
			}
			keys := v2ProfileSSHKeys(host.machine.authorizedKeys())
			for who, key := range map[string]string{"the tenant": "AAAAOwner", "the member bob": "AAAABob", "the Kitchen": tenant.SSHKeyMaterial(kitchenTestSSHKey)} {
				if !strings.Contains(keys, key) {
					t.Fatalf("the key of %s is gone from the default project's profile: %q", who, keys)
				}
			}
		})
	}
}

// Keep this (#613): the Kitchen runs git on a Link Box's bundle, so a deploy
// installs it after the service user and before the migrations, and an
// update installs it before it pushes the binary that runs it: a failed
// install leaves the old binary.
func TestDeployAndUpdateInstallGitBeforeTheKitchenThatRunsIt(t *testing.T) {
	host := newFakeKitchenHost()
	if _, err := (TenantCreator{Server: host}).DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatal(err)
	}
	scripts := host.machine.scripts
	setup, git, migrate := slices.Index(scripts, "setup"), slices.Index(scripts, "git"), slices.Index(scripts, "migrate")
	if setup < 0 || git < setup || migrate < git {
		t.Fatalf("a deploy must install git after the service user and before the migrations, ran %v", scripts)
	}

	host = newFakeKitchenHost()
	host.machine.failOnce = "git"
	_, err := TenantCreator{Server: host}.UpdateKitchen("sc2-acme-services", "kitchen",
		KitchenBinaries{Kitchen: []byte("new-kitchen"), SC: []byte("new-sc"), Version: "v0.31.0"})
	if err == nil || !strings.Contains(err.Error(), "install git") {
		t.Fatalf("a failed install must stop the update, got %v", err)
	}
	if _, pushed := host.machine.files[KitchenBinaryPath]; pushed {
		t.Fatalf("a failed install must leave the old binary: %v", host.machine.writes)
	}
}

func TestKitchenGitScriptLeavesAMachineWithGitAsItIs(t *testing.T) {
	if _, err := os.Stat("/usr/bin/git"); err != nil {
		t.Skip("no /usr/bin/git here")
	}
	// Without apt-get on PATH, the script can succeed only by finding git.
	cmd := exec.Command("/bin/bash", "-c", kitchenGitScript())
	cmd.Env = []string{"PATH=" + t.TempDir()}
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("a Machine with git must be left as it is: %v\n%s", err, out)
	}
}
