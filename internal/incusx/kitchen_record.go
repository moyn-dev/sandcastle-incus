package incusx

import (
	"encoding/json"
	"fmt"
	"regexp"
	"sort"
	"strings"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// KitchenRecord is what makes a Machine the Kitchen of a tenant. It lives in
// the config of the tenant's infra project, which Incus lets no restricted
// certificate edit, so a Tenant Member cannot write it. Nothing a member can
// set on a Machine makes that Machine a Kitchen: `status`, `update` and
// `destroy` all start from this record.
type KitchenRecord struct {
	// Project is the short name of the project the Machine lives in.
	Project       string `json:"project"`
	Machine       string `json:"machine"`
	Hostname      string `json:"hostname,omitempty"`
	LaunchProject string `json:"launchProject,omitempty"`
	LaunchPath    string `json:"launchPath,omitempty"`
	// Fingerprint names the Kitchen's Incus certificate. The trust entry is
	// scoped and removed by it, never by a certificate read from the Machine.
	Fingerprint string `json:"fingerprint,omitempty"`
	// SSHKey is the service user's public key. Every Machine of the tenant
	// authorizes it, beside the tenant's own keys and its members' keys; it is
	// not one of the tenant's own login keys.
	SSHKey string `json:"sshKey,omitempty"`
	// SimulateGitHub records that the Kitchen was deployed with a simulate
	// token, so `status` can say so without reading the secret.
	SimulateGitHub bool `json:"simulateGitHub,omitempty"`
}

// KitchenRef is one Kitchen of this Incus remote, resolved from its record.
type KitchenRef struct {
	Prefix       string        `json:"prefix"`
	Tenant       string        `json:"tenant"`
	IncusProject string        `json:"incusProject"`
	Record       KitchenRecord `json:"record"`
}

// kitchenRecordFromConfig reads the record of a tenant's infra project config.
// It answers nil when the tenant has no Kitchen.
func kitchenRecordFromConfig(config map[string]string) (*KitchenRecord, error) {
	raw := strings.TrimSpace(config[meta.KeyV2Kitchen])
	if raw == "" {
		return nil, nil
	}
	var record KitchenRecord
	if err := json.Unmarshal([]byte(raw), &record); err != nil {
		return nil, fmt.Errorf("the Kitchen record %s is not readable: %w", meta.KeyV2Kitchen, err)
	}
	if record.Project == "" || record.Machine == "" {
		return nil, fmt.Errorf("the Kitchen record %s names no project or machine", meta.KeyV2Kitchen)
	}
	return &record, nil
}

// storeKitchenRecord writes the record of a tenant, or removes it when record
// is nil. With render, every project profile of the tenant is rendered from
// the new record first, and the record is stored only once that worked: a run
// that fails in between leaves the old record, and the next run does both
// again.
//
// Removing the record tombstones the Kitchen's key with the same write, so
// StripRevokedKeys takes it out of the tenant's Machines.
func (c TenantCreator) storeKitchenRecord(server TenantCreateServer, prefix, tenantName string, record *KitchenRecord, render bool) error {
	apply := func(stored map[string]string) (map[string]string, error) {
		config := map[string]string{}
		for key, value := range stored {
			config[key] = value
		}
		if record != nil {
			encoded, err := json.Marshal(record)
			if err != nil {
				return nil, err
			}
			config[meta.KeyV2Kitchen] = string(encoded)
			return config, nil
		}
		delete(config, meta.KeyV2Kitchen)
		if existing, err := kitchenRecordFromConfig(stored); err == nil && existing != nil {
			if err := c.recordRemovedKeys(tenantName, config, removedKeys{origin: tenant.RemovedKeyOriginKitchen, keys: []string{existing.SSHKey}}); err != nil {
				return nil, err
			}
		}
		return config, nil
	}
	infraProject, infra, etag, err := tenantV2Infra(server, prefix, tenantName)
	if err != nil {
		return err
	}
	config, err := apply(infra.Config)
	if err != nil {
		return err
	}
	if render {
		if err := c.renderTenantProfilesV2(server, tenantName, infraProject, config, nil); err != nil {
			return err
		}
		// The render may have written the infra project itself, to forget a
		// tombstone, so the record goes onto what is stored now.
		if infraProject, infra, etag, err = tenantV2Infra(server, prefix, tenantName); err != nil {
			return err
		}
		if config, err = apply(infra.Config); err != nil {
			return err
		}
	}
	if config[meta.KeyV2Kitchen] == infra.Config[meta.KeyV2Kitchen] {
		return nil
	}
	c.log("update " + meta.KeyV2Kitchen + " on " + infraProject)
	if err := server.UpdateProject(infraProject, api.ProjectPut{Config: config, Description: infra.Description}, etag); err != nil {
		return fmt.Errorf("store the Kitchen record on %s: %w", infraProject, err)
	}
	return nil
}

var kitchenSSHKeyPattern = regexp.MustCompile(`^ssh-ed25519 [A-Za-z0-9+/]+={0,2}$`)

// kitchenSSHPublicKey reduces what the Machine reports as its public key to
// the key itself with a fixed comment. The value is rendered into every
// project profile of the tenant, so nothing else of it is carried over.
func kitchenSSHPublicKey(reported, machine string) (string, error) {
	material := tenant.SSHKeyMaterial(strings.TrimSpace(reported))
	if !kitchenSSHKeyPattern.MatchString(material) {
		return "", fmt.Errorf("the Kitchen's machine reports no ed25519 public key at %s.pub", kitchenSSHKeyPath)
	}
	return material + " " + KitchenUser + "@" + machine, nil
}

// kitchenProjectLister lists every project with its config in one call.
type kitchenProjectLister interface {
	GetProjects() ([]api.Project, error)
}

// UnreadableKitchen is a tenant whose Kitchen record cannot be used: it is not
// readable, or it names no project or machine. Its Kitchen cannot be found,
// so nothing can update or inspect it until the record is repaired.
type UnreadableKitchen struct {
	Tenant       string
	InfraProject string
	Err          error
}

// kitchenRefs lists the Kitchens of this Incus remote from the tenants'
// records, sorted by install and tenant. A record that cannot be used is
// answered beside the others, never instead of them: the remote may hold
// several installs, and one bad record must not hide the Kitchens of the rest.
func kitchenRefs(server TenantCreateServer) ([]KitchenRef, []UnreadableKitchen, error) {
	lister, ok := server.(kitchenProjectLister)
	if !ok {
		return nil, nil, nil
	}
	projects, err := lister.GetProjects()
	if err != nil {
		return nil, nil, fmt.Errorf("list projects: %w", err)
	}
	var refs []KitchenRef
	var unreadable []UnreadableKitchen
	for _, project := range projects {
		if !meta.IsManaged(project.Config) || project.Config[meta.KeyKind] != meta.KindInfra {
			continue
		}
		tenantName := project.Config[meta.KeyTenant]
		ref, err := kitchenRef(project, tenantName)
		if err != nil {
			unreadable = append(unreadable, UnreadableKitchen{Tenant: tenantName, InfraProject: project.Name, Err: err})
			continue
		}
		if ref != nil {
			refs = append(refs, *ref)
		}
	}
	sort.Slice(refs, func(i, j int) bool {
		if refs[i].Prefix != refs[j].Prefix {
			return refs[i].Prefix < refs[j].Prefix
		}
		return refs[i].Tenant < refs[j].Tenant
	})
	sort.Slice(unreadable, func(i, j int) bool { return unreadable[i].InfraProject < unreadable[j].InfraProject })
	return refs, unreadable, nil
}

// kitchenRef resolves the Kitchen of one infra project, or nil when the
// tenant has none.
func kitchenRef(project api.Project, tenantName string) (*KitchenRef, error) {
	record, err := kitchenRecordFromConfig(project.Config)
	if err != nil || record == nil {
		return nil, err
	}
	prefix := firstNonEmpty(project.Config[keyV2Prefix], strings.TrimSuffix(project.Name, "-"+tenantName))
	incusProject, err := naming.V2ProjectName(prefix, tenantName, record.Project)
	if err != nil {
		return nil, err
	}
	return &KitchenRef{Prefix: prefix, Tenant: tenantName, IncusProject: incusProject, Record: *record}, nil
}

// ListKitchens lists the Kitchens of this Incus remote. A Kitchen whose
// Machine is gone is still listed: a destroy that stopped halfway finishes
// from it. An unusable record fails the listing, as it always did.
func (c TenantCreator) ListKitchens() ([]KitchenRef, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	refs, unreadable, err := kitchenRefs(server)
	if err != nil {
		return nil, err
	}
	if len(unreadable) > 0 {
		return nil, fmt.Errorf("project %s: %w", unreadable[0].InfraProject, unreadable[0].Err)
	}
	return refs, nil
}
