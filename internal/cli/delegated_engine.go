package cli

import (
	"context"
	"fmt"
	"slices"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/update"
)

type delegatedFleet interface {
	ListInstallBinaryVersions(prefix string) ([]incusx.ComponentVersion, error)
	UpdateApplianceBinary(project, instance string, binary []byte, version string, units ...string) error
	UpdateTenantSidecar(prefix, tenant string, binary []byte, version string) (incusx.ComponentVersion, error)
	UpdateKitchen(project, instance string, binaries incusx.KitchenBinaries) ([]string, error)
	SetKitchenAdmission(prefix, tenant, admission string) (incusx.KitchenAdmissionChange, error)
	CheckUpdateHealth(context.Context, string, incusx.ComponentVersion) error
}

type delegatedEngine struct {
	creator delegatedFleet
	prefix  string
	ingress string
	checker update.Checker
}

func (e delegatedEngine) inventory() ([]incusx.ComponentVersion, error) {
	components, err := e.creator.ListInstallBinaryVersions(e.prefix)
	if err != nil {
		return nil, err
	}
	var auth, broker int
	for _, c := range components {
		switch c.Kind {
		case meta.KindAuthApp:
			auth++
		case meta.KindBroker:
			broker++
		}
	}
	if auth != 1 {
		return nil, fmt.Errorf("expected one Auth App for %s, found %d", e.prefix, auth)
	}
	// Tunnel-only installations deliberately omit the Broker.
	if broker != 1 && !(broker == 0 && e.ingress == incusx.IngressCloudflare) {
		return nil, fmt.Errorf("expected one Broker for %s, found %d", e.prefix, broker)
	}
	return components, nil
}

func (e delegatedEngine) Check(ctx context.Context) (authapp.UpdateStatus, error) {
	components, err := e.inventory()
	if err != nil {
		return authapp.UpdateStatus{}, err
	}
	release, err := e.checker.ResolveRelease(ctx, "")
	if err != nil {
		return authapp.UpdateStatus{}, err
	}
	if !authapp.ValidUpdateVersion(release.TagName) {
		return authapp.UpdateStatus{}, fmt.Errorf("unexpected release tag %q", release.TagName)
	}
	status := authapp.UpdateStatus{Latest: release.TagName}
	for _, c := range components {
		status.Components = append(status.Components, authapp.UpdateComponent{Kind: c.Kind, Project: c.Project, Instance: c.Instance, Version: c.BinaryVersion, State: c.Status})
	}
	return status, nil
}

func (e delegatedEngine) Apply(ctx context.Context, job *authapp.UpdateJob, progress func(string)) error {
	if !authapp.ValidUpdateVersion(job.Version) {
		return fmt.Errorf("invalid release tag %q", job.Version)
	}
	if update.IsNewer(version, job.Version) {
		return fmt.Errorf("cannot downgrade the Auth App through its own update API; use sc-adm update for rollback")
	}
	progress("Checking deployment")
	components, err := e.inventory()
	if err != nil {
		return err
	}
	targets, err := selectUpdateTargets(components, nil, job.AllTenants)
	if err != nil {
		return err
	}
	// Keep the API available while updating the other services.
	i := slices.IndexFunc(targets, func(c incusx.ComponentVersion) bool { return c.Kind == meta.KindAuthApp })
	auth := targets[i]
	targets = append(slices.Delete(targets, i, i+1), auth)
	for _, t := range targets {
		if !strings.EqualFold(t.Status, "running") {
			return fmt.Errorf("%s is %s, expected Running", componentName(t), t.Status)
		}
		if t.Architecture == "" {
			return fmt.Errorf("unknown architecture for %s", componentName(t))
		}
	}
	progress("Verifying release " + job.Version)
	release, err := e.checker.ResolveRelease(ctx, job.Version)
	if err != nil {
		return err
	}
	if release.TagName != job.Version {
		return fmt.Errorf("expected release %s, got %q", job.Version, release.TagName)
	}
	// Finish every checksum check before the first write, including Kitchen assets.
	assets := map[string]incusx.KitchenBinaries{}
	for _, t := range targets {
		arch := t.Architecture
		pair := assets[arch]
		pair.Version = job.Version
		if pair.SC == nil {
			pair.SC, err = e.checker.FetchBinary(ctx, release, "linux", arch)
			if err != nil {
				return err
			}
		}
		if t.Kind == meta.KindKitchen && pair.Kitchen == nil {
			pair.Kitchen, err = e.checker.FetchKitchenBinary(ctx, release, arch)
			if err != nil {
				return err
			}
		}
		assets[arch] = pair
	}
	for i, t := range targets {
		if err := ctx.Err(); err != nil {
			return err
		}
		progress(fmt.Sprintf("Updating %d/%d %s", i+1, len(targets), componentName(t)))
		pair := assets[t.Architecture]
		switch t.Kind {
		case meta.KindSidecar:
			_, err = e.creator.UpdateTenantSidecar(e.prefix, t.Tenant, pair.SC, job.Version)
		case meta.KindKitchen:
			var leftovers []string
			leftovers, err = e.creator.UpdateKitchen(t.Project, t.Instance, pair)
			if len(leftovers) > 0 {
				job.Warning = "Some Kitchen repository secrets need placement. Run kitchen secrets:leftovers on the updated Kitchen machines."
				progress(job.Progress)
			}
		default:
			err = e.creator.UpdateApplianceBinary(t.Project, t.Instance, pair.SC, job.Version, componentUnits[t.Kind]...)
		}
		if err != nil {
			return fmt.Errorf("update %s: %w", componentName(t), err)
		}
		if err = e.creator.CheckUpdateHealth(ctx, e.prefix, t); err != nil {
			return fmt.Errorf("health check %s: %w", componentName(t), err)
		}
	}
	return nil
}

// SetKitchenAdmission changes who the Kitchen of a tenant lets in. Without a
// tenant it takes the install's one Kitchen.
func (e delegatedEngine) SetKitchenAdmission(req authapp.KitchenAdmissionRequest) (authapp.KitchenAdmissionResult, error) {
	components, err := e.inventory()
	if err != nil {
		return authapp.KitchenAdmissionResult{}, err
	}
	var tenants []string
	for _, c := range components {
		if c.Kind == meta.KindKitchen {
			tenants = append(tenants, c.Tenant)
		}
	}
	tenant := strings.TrimSpace(req.Tenant)
	switch {
	case tenant != "" && !slices.Contains(tenants, tenant):
		return authapp.KitchenAdmissionResult{}, fmt.Errorf("tenant %s has no Kitchen on this install (Kitchens: %s)", tenant, listOrNone(tenants))
	case tenant == "" && len(tenants) != 1:
		return authapp.KitchenAdmissionResult{}, fmt.Errorf("name the Kitchen's tenant with --tenant (Kitchens: %s)", listOrNone(tenants))
	case tenant == "":
		tenant = tenants[0]
	}
	change, err := e.creator.SetKitchenAdmission(e.prefix, tenant, req.Admission)
	return authapp.KitchenAdmissionResult(change), err
}

func listOrNone(names []string) string {
	if len(names) == 0 {
		return "none"
	}
	return strings.Join(names, ", ")
}
