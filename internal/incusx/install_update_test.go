package incusx

import (
	"strings"
	"testing"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

func TestInstallComponentsUsesProjectRecordsOnSharedHosts(t *testing.T) {
	infra := func(prefix, tenant, record string) api.Project {
		return api.Project{Name: prefix + "-" + tenant, ProjectPut: api.ProjectPut{Config: map[string]string{
			meta.KeyKind: meta.KindInfra, meta.KeyVersion: "2", meta.KeyV2Prefix: prefix, meta.KeyTenant: tenant, meta.KeyV2Kitchen: record,
		}}}
	}
	projects := []api.Project{
		infra("blue", "team", `{"project":"services","machine":"kitchen"}`),
		infra("blue", "staff", ""),
		infra("blue-team", "other", "malformed"),
	}
	instances := []api.InstanceFull{
		fullInstance("blue-infra", "blue-auth-app", "auth-app", "", "", "Running"),
		fullInstance("blue-broker", "blue-broker", "broker", "", "", "Running"),
		fullInstance("blue-team", "sidecar", "sidecar", "team", "", "Running"),
		fullInstance("blue-team-services", "kitchen", "machine", "", "", "Running"),
		fullInstance("infrastructure", "blue-auth-app", "auth-app", "", "", "Running"),
		fullInstance("sc2-broker", "sc2-broker", "broker", "", "", "Running"),
		fullInstance("blue-team-infra", "blue-team-auth-app", "auth-app", "", "", "Running"),
		fullInstance("blue-team-other", "sidecar", "sidecar", "team-other", "", "Running"),
		fullInstance("blue-team-services", "sidecar", "sidecar", "team-services", "", "Running"),
	}
	rows, err := installComponents("blue", projects, instances)
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, row := range rows {
		got = append(got, row.Project+"/"+row.Instance+" "+row.Status)
	}
	const want = "blue-broker/blue-broker Running,blue-infra/blue-auth-app Running,blue-staff/sidecar Missing,blue-team/sidecar Running,blue-team-services/kitchen Running"
	if strings.Join(got, ",") != want {
		t.Fatalf("inventory = %v, want %s", got, want)
	}
	if _, err := installComponents("blue", projects, instances[:3]); err == nil || !strings.Contains(err.Error(), "registered Kitchen") {
		t.Fatalf("missing Kitchen: %v", err)
	}
	if _, err := installComponents("blue-team", projects, instances); err == nil || !strings.Contains(err.Error(), "not readable") {
		t.Fatalf("malformed record: %v", err)
	}
}
