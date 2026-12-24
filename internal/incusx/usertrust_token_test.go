package incusx

import (
	"context"
	"fmt"
	"net/http"
	"testing"
	"time"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

// fakeTokenOpServer keeps Incus token operations by UUID.
type fakeTokenOpServer struct {
	fakeTrustServer
	ops     map[string]*api.Operation
	created int
	deleted []string
}

func tokenOp(id, name string, projects []string, expiresAt string) *api.Operation {
	anyProjects := make([]any, 0, len(projects))
	for _, project := range projects {
		anyProjects = append(anyProjects, project)
	}
	metadata := map[string]any{
		"request":     map[string]any{"name": name, "type": "client", "restricted": true, "projects": anyProjects},
		"secret":      "secret-" + id,
		"fingerprint": "fp",
		"addresses":   []any{"10.0.0.1:8443"},
	}
	if expiresAt != "" {
		metadata["expiresAt"] = expiresAt
	}
	return &api.Operation{ID: id, Class: api.OperationClassToken, StatusCode: api.Running, Status: api.Running.String(), Metadata: metadata}
}

func (s *fakeTokenOpServer) CreateCertificateToken(certificate api.CertificatesPost) (incus.Operation, error) {
	s.created++
	id := fmt.Sprintf("new-%d", s.created)
	op := tokenOp(id, certificate.Name, certificate.Projects, "")
	s.ops[id] = op
	return &fakeTokenOperation{op: *op}, nil
}

func (s *fakeTokenOpServer) GetOperation(uuid string) (*api.Operation, string, error) {
	op, ok := s.ops[uuid]
	if !ok {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "Operation not found")
	}
	return op, "", nil
}

func (s *fakeTokenOpServer) DeleteOperation(uuid string) error {
	if _, ok := s.ops[uuid]; !ok {
		return api.StatusErrorf(http.StatusNotFound, "Operation not found")
	}
	delete(s.ops, uuid)
	s.deleted = append(s.deleted, uuid)
	return nil
}

type fakeTokenOperation struct {
	incus.Operation
	op api.Operation
}

func (o *fakeTokenOperation) Get() api.Operation { return o.op }

func TestEnsureTokenReusesAPendingMatchingToken(t *testing.T) {
	plan := usertrust.UserPlan{User: "alice", CertificateName: "sandcastle-sc2-alice", Restricted: true, Projects: []string{"sc2-alice", "sc2-alice-default"}}
	for _, tt := range []struct {
		name      string
		op        *api.Operation
		wantReuse bool
		wantDel   bool
	}{
		{name: "pending and matching, projects in another order", op: tokenOp("old", plan.CertificateName, []string{"sc2-alice-default", "sc2-alice"}, ""), wantReuse: true},
		{name: "valid long enough", op: tokenOp("old", plan.CertificateName, plan.Projects, time.Now().Add(time.Hour).Format(time.RFC3339Nano)), wantReuse: true},
		{name: "expires soon", op: tokenOp("old", plan.CertificateName, plan.Projects, time.Now().Add(time.Minute).Format(time.RFC3339Nano)), wantDel: true},
		{name: "project set changed", op: tokenOp("old", plan.CertificateName, []string{"sc2-alice-default"}, ""), wantDel: true},
		{name: "gone (redeemed or removed)"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			server := &fakeTokenOpServer{ops: map[string]*api.Operation{}}
			if tt.op != nil {
				server.ops["old"] = tt.op
			}
			result, err := TrustManager{Server: server}.EnsureToken(context.Background(), plan, "old")
			if err != nil {
				t.Fatal(err)
			}
			if reused := result.Operation == "old"; reused != tt.wantReuse {
				t.Fatalf("operation = %q, reuse = %v, want %v", result.Operation, reused, tt.wantReuse)
			}
			if tt.wantReuse && (server.created != 0 || result.Token == "") {
				t.Fatalf("created = %d, token = %q", server.created, result.Token)
			}
			if !tt.wantReuse && server.created != 1 {
				t.Fatalf("created = %d, want a new token", server.created)
			}
			if deleted := len(server.deleted) == 1 && server.deleted[0] == "old"; deleted != tt.wantDel {
				t.Fatalf("deleted = %v, want old deleted = %v", server.deleted, tt.wantDel)
			}
			if pending := len(server.ops); pending != 1 {
				t.Fatalf("pending tokens = %d, want 1", pending)
			}
		})
	}
}

func TestDeleteTokenTreatsAGoneTokenAsDone(t *testing.T) {
	server := &fakeTokenOpServer{ops: map[string]*api.Operation{"op": tokenOp("op", "n", nil, "")}}
	manager := TrustManager{Server: server}
	if err := manager.DeleteToken(context.Background(), "op"); err != nil {
		t.Fatal(err)
	}
	if err := manager.DeleteToken(context.Background(), "op"); err != nil {
		t.Fatalf("second delete: %v", err)
	}
}
