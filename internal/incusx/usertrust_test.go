package incusx

import (
	"context"
	"errors"
	"slices"
	"strings"
	"testing"

	"github.com/gorilla/websocket"
	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

type fakeTrustServer struct {
	certificates []api.Certificate
	updated      *api.CertificatePut
	// updatedFingerprints records every UpdateCertificate target in order (the
	// `updated` pointer only keeps the last write).
	updatedFingerprints []string
	deleted             []string
	tokenOp             incus.Operation
	projects            []api.Project
	projectsErr         error
}

func (s *fakeTrustServer) GetCertificates() ([]api.Certificate, error) { return s.certificates, nil }
func (s *fakeTrustServer) GetProjects() ([]api.Project, error)         { return s.projects, s.projectsErr }

// v2TenantProjects is a tenant's Incus projects as the install writes them:
// the kind=infra project `<prefix>-<tenant>` and one kind=project project
// `<prefix>-<tenant>-<app>` per app.
func v2TenantProjects(prefix, tenant string, apps ...string) []api.Project {
	infra := prefix + "-" + tenant
	projects := []api.Project{{Name: infra, ProjectPut: api.ProjectPut{Config: map[string]string{
		meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyTenant: tenant, meta.KeyV2Prefix: prefix,
	}}}}
	for _, app := range apps {
		projects = append(projects, api.Project{Name: infra + "-" + app, ProjectPut: api.ProjectPut{Config: map[string]string{
			meta.KeyKind: meta.KindV2Project, meta.KeyVersion: "2", meta.KeyTenant: tenant,
		}}})
	}
	return projects
}
func (s *fakeTrustServer) UpdateCertificate(fingerprint string, certificate api.CertificatePut, etag string) error {
	s.updated = &certificate
	s.updatedFingerprints = append(s.updatedFingerprints, fingerprint)
	return nil
}
func (s *fakeTrustServer) DeleteCertificate(fingerprint string) error {
	s.deleted = append(s.deleted, fingerprint)
	return nil
}
func (s *fakeTrustServer) CreateCertificateToken(certificate api.CertificatesPost) (incus.Operation, error) {
	return s.tokenOp, nil
}

func TestTrustManagerGrant(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{{
		Fingerprint: "abc",
		CertificatePut: api.CertificatePut{
			Name:       "sandcastle-alice",
			Type:       api.CertificateTypeClient,
			Restricted: true,
			Projects:   []string{"sc-alice-existing"},
		},
	}}}
	manager := TrustManager{Server: server}
	err := manager.Grant(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
		Projects:        []string{"sc-alice-existing", "sc-alice-new"},
		Description:     "Sandcastle restricted user alice",
	})
	if err != nil {
		t.Fatal(err)
	}
	if server.updated == nil {
		t.Fatal("expected certificate update")
	}
	if !server.updated.Restricted {
		t.Fatal("Restricted = false, want true")
	}
	if len(server.updated.Projects) != 2 {
		t.Fatalf("Projects = %#v", server.updated.Projects)
	}
}

func TestTrustManagerGrantRejectsUnrestrictedCertificate(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{{
		Fingerprint: "abc",
		CertificatePut: api.CertificatePut{
			Name:       "sandcastle-alice",
			Type:       api.CertificateTypeClient,
			Restricted: false,
		},
	}}}
	manager := TrustManager{Server: server}
	err := manager.Grant(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
		Projects:        []string{"sc-alice-new"},
		Description:     "Sandcastle restricted user alice",
	})
	if err == nil {
		t.Fatal("expected error")
	}
	if server.updated != nil {
		t.Fatal("certificate should not be updated")
	}
}

func TestTrustManagerGrantRejectsServerCertificate(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{{
		Fingerprint: "abc",
		CertificatePut: api.CertificatePut{
			Name:       "sandcastle-alice",
			Type:       api.CertificateTypeServer,
			Restricted: true,
		},
	}}}
	manager := TrustManager{Server: server}
	err := manager.Grant(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
		Projects:        []string{"sc-alice-new"},
		Description:     "Sandcastle restricted user alice",
	})
	if err == nil {
		t.Fatal("expected error")
	}
	if server.updated != nil {
		t.Fatal("certificate should not be updated")
	}
}

func TestTrustManagerRevoke(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{{
		Fingerprint: "abc",
		CertificatePut: api.CertificatePut{
			Name:       "sandcastle-alice",
			Type:       api.CertificateTypeClient,
			Restricted: true,
			Projects:   []string{"sc-acme", "sc-other"},
		},
	}}}
	manager := TrustManager{Server: server}
	err := manager.Revoke(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
		Projects:        []string{"sc-acme"},
		Description:     "Sandcastle restricted user alice",
	})
	if err != nil {
		t.Fatal(err)
	}
	if server.updated == nil {
		t.Fatal("expected certificate update")
	}
	if len(server.updated.Projects) != 1 || server.updated.Projects[0] != "sc-other" {
		t.Fatalf("Projects = %#v", server.updated.Projects)
	}
}

func TestTrustManagerDelete(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{{
		Fingerprint: "abc123456789",
		CertificatePut: api.CertificatePut{
			Name:       "sandcastle-alice",
			Type:       api.CertificateTypeClient,
			Restricted: true,
			Projects:   []string{"sc-acme"},
		},
	}}}
	manager := TrustManager{Server: server}
	err := manager.Delete(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(server.deleted) != 1 || server.deleted[0] != "abc123456789" {
		t.Fatalf("deleted = %#v", server.deleted)
	}
}

func TestTrustManagerDeleteRejectsUnrestrictedCertificate(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{{
		Fingerprint: "abc123456789",
		CertificatePut: api.CertificatePut{
			Name:       "sandcastle-alice",
			Type:       api.CertificateTypeClient,
			Restricted: false,
		},
	}}}
	manager := TrustManager{Server: server}
	err := manager.Delete(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
	})
	if err == nil {
		t.Fatal("expected error")
	}
	if len(server.deleted) != 0 {
		t.Fatalf("deleted = %#v", server.deleted)
	}
}

func TestTrustManagerListsTenantUsers(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{
		{CertificatePut: api.CertificatePut{Name: "sandcastle-bob", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc-acme"}}},
		{CertificatePut: api.CertificatePut{Name: "sandcastle-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc-acme"}}},
		{CertificatePut: api.CertificatePut{Name: "sandcastle-carol", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc-other"}}},
		{CertificatePut: api.CertificatePut{Name: "sandcastle-root", Type: api.CertificateTypeClient, Restricted: false, Projects: []string{"sc-acme"}}},
	}, projects: append(v2TenantProjects("sc", "acme"), v2TenantProjects("sc", "other")...)}
	manager := TrustManager{Server: server}
	result, err := manager.ListTenantUsers(context.Background(), usertrust.TenantUsersPlan{Tenant: "acme", IncusProject: "sc-acme"})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Users) != 2 || result.Users[0] != "alice" || result.Users[1] != "bob" {
		t.Fatalf("Users = %#v", result.Users)
	}
}

func TestTrustManagerCreateToken(t *testing.T) {
	server := &fakeTrustServer{tokenOp: tokenOperation()}
	manager := TrustManager{Server: server}
	result, err := manager.CreateToken(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
		Projects:        []string{"sc-alice-myproject"},
	})
	if err != nil {
		t.Fatal(err)
	}
	if result.Token == "" {
		t.Fatal("expected token")
	}
}

func tokenOperation() incus.Operation {
	return staticOperation{op: api.Operation{Metadata: map[string]any{
		"request":     map[string]any{"name": "sandcastle-alice"},
		"secret":      "secret",
		"fingerprint": "fingerprint",
		"addresses":   []any{"127.0.0.1:8443"},
	}}}
}

type staticOperation struct {
	op api.Operation
}

func (o staticOperation) AddHandler(func(api.Operation)) (*incus.EventTarget, error) { return nil, nil }
func (o staticOperation) Cancel() error                                              { return nil }
func (o staticOperation) Get() api.Operation                                         { return o.op }
func (o staticOperation) GetWebsocket(string) (*websocket.Conn, error)               { return nil, nil }
func (o staticOperation) RemoveHandler(*incus.EventTarget) error                     { return nil }
func (o staticOperation) Refresh() error                                             { return nil }
func (o staticOperation) Wait() error                                                { return nil }
func (o staticOperation) WaitContext(context.Context) error                          { return nil }

// #115 (admin plane): a restricted client entry with ZERO projects is a dead
// keypair — post-#113 every live device holds at least one project, and empty
// entries are exactly what a name-bucket grant used to silently re-arm. Grant
// must skip them and extend only the live same-named entries.
func TestTrustManagerGrantSkipsDeadEntries(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{
		{Fingerprint: "dead", CertificatePut: api.CertificatePut{Name: "sandcastle-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{}}},
		{Fingerprint: "live", CertificatePut: api.CertificatePut{Name: "sandcastle-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-alice-default"}}},
	}}
	manager := TrustManager{Server: server}
	err := manager.Grant(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Restricted:      true,
		Projects:        []string{"sc2-acme", "sc2-acme-default"},
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(server.updatedFingerprints) != 1 || server.updatedFingerprints[0] != "live" {
		t.Fatalf("updated = %v, want [live] only", server.updatedFingerprints)
	}
}

// When EVERY same-named entry is dead, the grant must fail loudly with the
// reason — a silent no-op would report success while granting nothing.
func TestTrustManagerGrantAllDeadEntriesErrors(t *testing.T) {
	server := &fakeTrustServer{certificates: []api.Certificate{
		{Fingerprint: "dead1", CertificatePut: api.CertificatePut{Name: "sandcastle-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{}}},
		{Fingerprint: "dead2", CertificatePut: api.CertificatePut{Name: "sandcastle-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{}}},
	}}
	manager := TrustManager{Server: server}
	err := manager.Grant(context.Background(), usertrust.UserPlan{
		User:            "alice",
		CertificateName: "sandcastle-alice",
		Projects:        []string{"sc2-acme-default"},
	})
	if err == nil || !strings.Contains(err.Error(), "no projects") {
		t.Fatalf("expected an all-dead-entries error, got %v", err)
	}
	if len(server.updatedFingerprints) != 0 {
		t.Fatalf("updated = %v, want none", server.updatedFingerprints)
	}
}

func TestGrantTenantMemberFallsBackToTheMembersPersonalTenantHolder(t *testing.T) {
	// Shared client identity: skorfmann's login on a client thieso2 enrolled
	// first left ONE entry, named after thieso2, holding both personal tenants.
	server := &fakeTrustServer{certificates: []api.Certificate{
		{Fingerprint: "dead", CertificatePut: api.CertificatePut{Name: "sandcastle-sh-skorfmann", Type: api.CertificateTypeClient, Restricted: true}},
		{Fingerprint: "live", CertificatePut: api.CertificatePut{Name: "sandcastle-sh-thieso2", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sh-thieso2", "sh-thieso2-default", "sh-skorfmann", "sh-skorfmann-default"}}},
		{Fingerprint: "other", CertificatePut: api.CertificatePut{Name: "sandcastle-sh-mallory", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sh-mallory"}}},
	}, projects: append(append(v2TenantProjects("sh", "skorfmann", "default"), v2TenantProjects("sh", "thieso2", "default")...), v2TenantProjects("sh", "mallory")...)}
	manager := TrustManager{Server: server}
	plan := usertrust.UserPlan{User: "skorfmann", CertificateName: "sandcastle-sh-skorfmann", Projects: []string{"sh-moyn-dev", "sh-moyn-dev-default"}}
	if err := manager.GrantTenantMember(context.Background(), plan, "sh-skorfmann"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(server.updatedFingerprints, []string{"live"}) {
		t.Fatalf("updated = %v, want only the live holder (never the dead same-named entry, never another user's)", server.updatedFingerprints)
	}
	if !slices.Contains(server.updated.Projects, "sh-moyn-dev-default") || !slices.Contains(server.updated.Projects, "sh-skorfmann") {
		t.Fatalf("projects = %v", server.updated.Projects)
	}
	server.updatedFingerprints = nil
	if err := manager.RevokeTenantMember(context.Background(), plan, "sh-skorfmann"); err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(server.updatedFingerprints, []string{"live"}) || slices.Contains(server.updated.Projects, "sh-moyn-dev") {
		t.Fatalf("revoke updated = %v projects = %v", server.updatedFingerprints, server.updated.Projects)
	}
	// No live entry at all: a clear refusal naming the prerequisite.
	if err := manager.GrantTenantMember(context.Background(), usertrust.UserPlan{User: "nobody", CertificateName: "sandcastle-sh-nobody", Projects: plan.Projects}, "sh-nobody"); err == nil || !strings.Contains(err.Error(), "sc login") {
		t.Fatalf("err = %v", err)
	}
}

// #279: a member `alice` and a Shared Tenant `alice-team`. Bob, a member of
// alice-team, holds `sc2-alice-team-default`, which starts with alice's
// namespace `sc2-alice-`. Project metadata says it is alice-team's, so a
// grant to alice (who has no entry here) fails and a revoke is a no-op;
// neither touches bob's entry.
func TestMemberGrantNeverTakesASimilarlyNamedTenantsHolder(t *testing.T) {
	server := &fakeTrustServer{
		certificates: []api.Certificate{
			{Fingerprint: "bob", CertificatePut: api.CertificatePut{Name: "sandcastle-sc2-bob", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-alice-team-default"}}},
		},
		projects: append(v2TenantProjects("sc2", "alice", "default"), v2TenantProjects("sc2", "alice-team", "default")...),
	}
	manager := TrustManager{Server: server}
	plan := usertrust.UserPlan{User: "alice", CertificateName: "sandcastle-sc2-alice", Projects: []string{"sc2-acme", "sc2-acme-default"}}
	err := manager.GrantTenantMember(context.Background(), plan, "sc2-alice")
	if err == nil || !strings.Contains(err.Error(), "no live restricted certificate") {
		t.Fatalf("grant err = %v, want no live restricted certificate", err)
	}
	if err := manager.RevokeTenantMember(context.Background(), usertrust.UserPlan{User: "alice", CertificateName: "sandcastle-sc2-alice", Projects: []string{"sc2-alice-team-default"}}, "sc2-alice"); err != nil {
		t.Fatalf("revoke err = %v, want nothing to revoke", err)
	}
	if len(server.updatedFingerprints) != 0 {
		t.Fatalf("updated = %v, want bob's entry untouched", server.updatedFingerprints)
	}
	if !slices.Equal(server.certificates[0].Projects, []string{"sc2-alice-team-default"}) {
		t.Fatalf("bob's projects = %v", server.certificates[0].Projects)
	}
}

// A name test alone cannot tell `alice-team`'s projects from `alice`'s.
// Without the metadata, the member grant and revoke fail and change nothing.
func TestMemberGrantFailsWhenProjectMetadataCannotBeRead(t *testing.T) {
	server := &fakeTrustServer{
		certificates: []api.Certificate{
			{Fingerprint: "dev", CertificatePut: api.CertificatePut{Name: "sandcastle-other-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-alice-default"}}},
		},
		projectsErr: errors.New("boom"),
	}
	manager := TrustManager{Server: server}
	plan := usertrust.UserPlan{User: "alice", CertificateName: "sandcastle-sc2-alice", Projects: []string{"sc2-acme-default"}}
	if err := manager.GrantTenantMember(context.Background(), plan, "sc2-alice"); err == nil || !strings.Contains(err.Error(), "boom") {
		t.Fatalf("grant err = %v", err)
	}
	if err := manager.RevokeTenantMember(context.Background(), plan, "sc2-alice"); err == nil || !strings.Contains(err.Error(), "boom") {
		t.Fatalf("revoke err = %v", err)
	}
	if _, err := manager.ListTenantUsers(context.Background(), usertrust.TenantUsersPlan{Tenant: "alice", IncusProject: "sc2-alice"}); err == nil {
		t.Fatal("ListTenantUsers must fail without project metadata")
	}
	if err := manager.GrantTenantFleet(context.Background(), usertrust.UserPlan{CertificateName: "sandcastle-other-alice", Projects: []string{"p"}}, "sc2-alice"); err == nil {
		t.Fatal("GrantTenantFleet must fail without project metadata")
	}
	if len(server.updatedFingerprints) != 0 {
		t.Fatalf("updated = %v, want none", server.updatedFingerprints)
	}
}

// A tenant's user list holds the entries with a project of that tenant, and
// leaves out a similarly named tenant's (`alice` vs `alice-team`).
func TestListTenantUsersLeavesOutASimilarlyNamedTenant(t *testing.T) {
	server := &fakeTrustServer{
		certificates: []api.Certificate{
			{CertificatePut: api.CertificatePut{Name: "sandcastle-alice", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-alice-default"}}},
			{CertificatePut: api.CertificatePut{Name: "sandcastle-bob", Type: api.CertificateTypeClient, Restricted: true, Projects: []string{"sc2-alice-team-default"}}},
		},
		projects: append(v2TenantProjects("sc2", "alice", "default"), v2TenantProjects("sc2", "alice-team", "default")...),
	}
	result, err := TrustManager{Server: server}.ListTenantUsers(context.Background(), usertrust.TenantUsersPlan{Tenant: "alice", IncusProject: "sc2-alice"})
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(result.Users, []string{"alice"}) {
		t.Fatalf("Users = %v, want [alice]", result.Users)
	}
}
