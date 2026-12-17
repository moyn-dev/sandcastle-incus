package incusx

import (
	"context"
	"fmt"
	"net/http"
	"sort"
	"strings"
	"time"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
)

// ListInstallBinaryVersions derives delegated update targets from the installation
// layout and admin-owned project records. A workload can set its own kind and tenant.
func (c TenantCreator) ListInstallBinaryVersions(prefix string) ([]ComponentVersion, error) {
	if err := naming.ValidateIncusProjectPrefix(prefix); err != nil {
		return nil, err
	}
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	lister, ok := server.(kitchenProjectLister)
	if !ok {
		return nil, fmt.Errorf("cannot read installation project records")
	}
	projects, err := lister.GetProjects()
	if err != nil {
		return nil, fmt.Errorf("list installation projects: %w", err)
	}
	instances, err := server.GetInstancesFullAllProjects(api.InstanceTypeAny)
	if err != nil {
		return nil, fmt.Errorf("list installation components: %w", err)
	}
	return installComponents(prefix, projects, instances)
}

func installComponents(prefix string, projects []api.Project, instances []api.InstanceFull) ([]ComponentVersion, error) {
	var kitchens []KitchenRef
	tenants := map[string]string{}
	for _, project := range projects {
		cfg := project.Config
		if !meta.IsManaged(cfg) || cfg[meta.KeyKind] != meta.KindInfra {
			continue
		}
		tenant := cfg[meta.KeyTenant]
		if firstNonEmpty(cfg[meta.KeyV2Prefix], strings.TrimSuffix(project.Name, "-"+tenant)) != prefix {
			continue
		}
		name, err := naming.V2TenantInfraProjectName(prefix, tenant)
		if err != nil || name != project.Name {
			return nil, fmt.Errorf("invalid tenant record on %s", project.Name)
		}
		tenants[name] = tenant
		kitchen, err := kitchenRef(project, tenant)
		if err != nil {
			return nil, fmt.Errorf("read Kitchen of %s: %w", tenant, err)
		}
		if kitchen != nil {
			kitchens = append(kitchens, *kitchen)
		}
	}
	var scoped []ComponentVersion
	for _, component := range classifyComponents(instances) {
		switch component.Kind {
		case meta.KindAuthApp:
			if component.Project != prefix+"-infra" || component.Instance != prefix+"-auth-app" {
				continue
			}
		case meta.KindBroker:
			if component.Project != prefix+"-broker" || component.Instance != prefix+"-broker" {
				continue
			}
		case meta.KindSidecar:
			if component.Tenant == "" || tenants[component.Project] != component.Tenant || component.Instance != naming.V2SidecarInstanceName {
				continue
			}
			delete(tenants, component.Project)
		}
		scoped = append(scoped, component)
	}
	for project, tenant := range tenants {
		scoped = append(scoped, ComponentVersion{Kind: meta.KindSidecar, Project: project, Instance: naming.V2SidecarInstanceName, Tenant: tenant, Status: "Missing"})
	}
	for _, kitchen := range kitchens {
		rows := kitchenComponents([]KitchenRef{kitchen}, instances)
		if len(rows) != 1 {
			return nil, fmt.Errorf("registered Kitchen %s/%s is missing", kitchen.IncusProject, kitchen.Record.Machine)
		}
		scoped = append(scoped, rows[0])
	}
	sort.Slice(scoped, func(i, j int) bool { return scoped[i].Project < scoped[j].Project })
	return scoped, nil
}

// CheckUpdateHealth runs inside the Auth App appliance after the service
// restarts. Broker and sidecar updates already check their systemd units.
func (c TenantCreator) CheckUpdateHealth(ctx context.Context, prefix string, component ComponentVersion) error {
	switch component.Kind {
	case meta.KindKitchen:
		server, err := c.resolveV2Server()
		if err != nil {
			return err
		}
		_, project, record, err := kitchenOfTenant(server, prefix, component.Tenant)
		if err != nil {
			return err
		}
		if project != component.Project || record.Machine != component.Instance {
			return fmt.Errorf("Kitchen record changed during update")
		}
		_, err = kitchenHealth(server.UseProject(project), record.Machine, record.Hostname, 10)
		return err
	case meta.KindAuthApp:
		ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
		defer cancel()
		req, err := http.NewRequestWithContext(ctx, http.MethodGet, "http://127.0.0.1"+AuthAppListen+"/healthz", nil)
		if err != nil {
			return err
		}
		for {
			resp, err := http.DefaultClient.Do(req)
			if err == nil {
				resp.Body.Close()
				if resp.StatusCode == http.StatusOK {
					return nil
				}
			}
			select {
			case <-ctx.Done():
				return fmt.Errorf("Auth App /healthz: %w", ctx.Err())
			case <-time.After(time.Second):
			}
		}
	}
	return nil
}
