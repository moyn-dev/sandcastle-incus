package meta

import (
	"encoding/json"
	"fmt"
	"sort"
	"strconv"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
)

const (
	Prefix = "user.sandcastle."

	KeyKind        = Prefix + "kind"
	KeyVersion     = Prefix + "version"
	KeyTenant      = Prefix + "tenant"
	KeyProject     = Prefix + "project"
	KeyMachine     = Prefix + "machine"
	KeyType        = Prefix + "type"
	KeyHostname    = Prefix + "hostname"
	KeyPrivateCIDR = Prefix + "private_cidr"
	// KeyV2CIDR is where v2 stores a tenant's private /24, on the kind=infra
	// project (v1 keeps it in the tenant metadata under KeyPrivateCIDR). Must
	// match incusx's keyV2CIDR.
	KeyV2CIDR = Prefix + "v2.cidr"
	// KeyV2Suffix is where v2 stores the Tenant DNS Suffix, on the kind=infra
	// project (ADR-0018: tenant-chosen, defaults to the tenant name).
	KeyV2Suffix = Prefix + "v2.suffix"
	// KeyV2DefaultProject is where v2 stores the short name of the tenant's
	// initial project, on the kind=infra project. The user names it at first
	// login (issue #93); it replaces the hardcoded "default" as the tenant's one
	// project. Remembered so an idempotent re-login re-derives the same name
	// instead of re-creating a duplicate "-default" project. Empty ⇒ "default".
	KeyV2DefaultProject = Prefix + "v2.default-project"
	// KeyV2Prefix is where v2 stores the installation prefix, on the kind=infra
	// project — several sandcastles can share one Incus host (--prefix).
	KeyV2Prefix = Prefix + "v2.prefix"
	// KeyV2Pool is the storage pool of a v2 tenant's volumes, on the kind=infra
	// project. A re-converge keeps it; moving volumes is not supported (#227).
	KeyV2Pool = Prefix + "v2.pool"
	// KeyV2User is where v2 stores the profile login (Unix) user, on the
	// kind=infra project. It is the actual user@host for SSH — NOT the tenant
	// name. Must match incusx's keyV2User.
	KeyV2User = Prefix + "v2.user"
	// KeyV2SSHKey is where v2 stores the tenant's login SSH public keys, on the
	// kind=infra project — one key per line. The first line is the tenant's
	// own login key (a Personal Tenant's owner key, the key a shared tenant was
	// created with); further lines are keys added with `sc-adm tenant
	// add-ssh-key`. Every line is rendered into the app projects' default
	// profile. Must match incusx's keyV2SSHKey.
	KeyV2SSHKey = Prefix + "v2.sshkey"
	// KeyV2Members is where v2 stores a Shared Tenant's Tenant Members, on the
	// kind=infra project: a comma-separated list of normalized Sandcastle User
	// Keys granted Tenant Access. The Auth App reads it to decide which tenants
	// a user may switch to and act on; the admin CLI and the web grant both
	// write it, so the two grant paths never disagree. A Personal Tenant
	// carries no members key: it belongs to the user whose key names it.
	KeyV2Members = Prefix + "v2.members"

	// KeyV2CloudIdentity / KeyV2DockerAutostart hold a v2 project's settings on
	// its own kind=project Incus project. They used to be written into a
	// `.sandcastle/projects` file on the tenant's workspace volume that nothing
	// ever read back, so `sc project set-cloud-identity` was a no-op.
	KeyV2CloudIdentity   = Prefix + "v2.cloud-identity"
	KeyV2DockerAutostart = Prefix + "v2.docker-autostart"
	// KeyV2Image holds a project's default machine image (an Incus image ref
	// such as images:ubuntu/26.04 or a saved alias) on its own kind=project
	// Incus project; `sc create` uses it when --image is not given.
	KeyV2Image = Prefix + "v2.image"
	// KeyV2TailnetEgress holds the tenant's tailnet-egress toggle on the
	// kind=infra project (ADR-0026, ADR-0033): "true" means machines reach
	// tailnet peers and their subnet routes through the sidecar — a DHCP
	// classless static route on the tenant bridge, a masquerade on the sidecar's
	// tailscale0 and --accept-routes. Absent/other means off. Deliberately NOT
	// part of v2InfraMetadata: the converge seeds "true" only when it creates
	// the infra project (new tenants default on); `sc tailscale egress` writes
	// it afterwards.
	KeyV2TailnetEgress = Prefix + "v2.tailnet-egress"
	// KeyV2Bare marks an INSTANCE created with `sc create --bare`: no login
	// user, no SSH key, no sshd. `sc connect` reads it to pick an Incus exec
	// session over SSH, which on such a machine could only ever time out.
	KeyV2Bare = Prefix + "v2.bare"
	// KeyV2NoSharedVolumes marks a Machine created with `sc create
	// --no-shared-volumes` ("true"). Commands that add shared disks to a
	// profile mask them on every marked Machine.
	KeyV2NoSharedVolumes = Prefix + "v2.no-shared-volumes"
	// KeyV2DefaultPort is an INSTANCE's default port (ADR-0037): where the
	// tenant sidecar routes the Machine's derived name, and every explicit
	// name claimed without a port, once its Project uses sidecar routing.
	// `sc create --port N` stamps it. Absent means sidecarroute.DefaultPort.
	// Machine routing (the Machine's own Caddy) still proxies to 3000.
	KeyV2DefaultPort = Prefix + "v2.default-port"
	// KeyScratch marks a custom volume as a Machine's scratch volume
	// (/tmp, /var/tmp, the XDG cache): disposable data. Snapshot and backup
	// tooling outside this repo (the host snapshot script, backupd) skips
	// volumes carrying it, and machine/project delete removes only volumes
	// carrying it, so the exact key name is an external contract.
	KeyScratch = Prefix + "scratch"
	// KeyV2Domain holds a project's Project Domain (ADR-0027), normalized, on
	// its own kind=project Incus project. Written by the Auth App when the
	// domain is claimed (`sc project create --domain`, `set-domain`), removed
	// by `unset-domain`. Absent ⇒ a private-mode project.
	KeyV2Domain = Prefix + "v2.domain"
	// KeyV2ProfileVersion, on a project's default profile, is the release
	// that rendered its cloud-init document. KeyV2RenderedVersion, on a
	// machine, freezes that value at creation — cloud-init runs once, so the
	// machine stays what that release rendered even after a rerender —
	// and KeyV2CreatedVersion is the CLI release that created the machine.
	// `sc ls` shows the rendered version; a Freeform Machine has neither.
	KeyV2ProfileVersion  = Prefix + "v2.profile-version"
	KeyV2RenderedVersion = Prefix + "v2.rendered-version"
	KeyV2CreatedVersion  = Prefix + "v2.created-version"
	// KeyV2PublicHostname is the LEGACY single-name record of ADR-0027: the
	// derived Machine Public Hostname `<machine>.<Project Domain>`, or the
	// literal NamingModePrivate. Superseded by KeyV2PublicHostnames (ADR-0028):
	// readers accept both during the transition (the list wins when present),
	// writers write only the list, and the zone reconciler deletes this key
	// when it converges a machine's list (it is never stamped any more).
	KeyV2PublicHostname = Prefix + "v2.public-hostname"
	// KeyV2PublicHostnames is the INSTANCE's set of Machine Public Hostnames
	// (ADR-0028): a comma-separated, sorted, lowercase list — the derived
	// `<machine>.<Project Domain>` when the project has a domain, plus every
	// explicit hostname the tenant added (`sc create --hostname`, `sc hostname
	// add`). Written by `sc create` in the create call, rewritten by the Auth
	// App whenever a hostname is added or removed, and converged by the zone
	// reconciler (a Freeform Machine is stamped on first sight; a changed
	// Project Domain re-derives the derived name). Absent ⇒ no public names
	// (and, during the transition, fall back to KeyV2PublicHostname).
	KeyV2PublicHostnames = Prefix + "v2.public-hostnames"
	// KeyV2CertState mirrors the Machine Certificate state of EVERY Machine
	// Public Hostname of the instance into instance config, so the ADR-0023
	// cache path and the live Incus path render the same CERT column without
	// any CLI code asking the Auth Database. Since ADR-0028 the value is per
	// hostname: `host=state[,host=state…]`, sorted by host, each state one of
	// pending | issued | installed | renewing | failed:<reason>
	// (FormatCertStates / ParseCertStates). A bare state without `host=` is
	// the pre-ADR-0028 single-name mirror and is read as the first name's.
	// Written by the reconciler, only for Machines with a public name.
	KeyV2CertState = Prefix + "v2.cert-state"
	// KeyV2CertNotAfter is the RFC 3339 UTC expiry of the INSTALLED Machine
	// Certificate — with several public names, the EARLIEST expiry among the
	// installed ones; empty until one is installed. Reconciler-written,
	// Machines with a public name only.
	KeyV2CertNotAfter = Prefix + "v2.cert-not-after"
	// KeyV2MachineTunnelHostname is the legacy, single Machine Tunnel record.
	// KeyV2MachineTunnelHostnames is its additive replacement: a comma-separated
	// set, allowing one Machine to run a dedicated Cloudflare connector per
	// hostname. Readers union both while existing Machines are migrated lazily.
	// Both it and KeyV2TailnetPublications are publication summaries rendered by
	// `sc ls`.
	KeyV2MachineTunnelHostname  = Prefix + "v2.machine-tunnel-hostname"
	KeyV2MachineTunnelHostnames = Prefix + "v2.machine-tunnel-hostnames"
	// KeyV2MachineTunnelPendingHostnames marks collection members for which
	// Cloudflare has reserved the hostname but the Machine connector has not
	// started yet. It makes an interrupted publish discoverable and retryable.
	KeyV2MachineTunnelPendingHostnames = Prefix + "v2.machine-tunnel-pending-hostnames"
	KeyV2TailnetPublications           = Prefix + "v2.tailnet-publications"
	// KeyBinaryVersion records the release version (vX.Y.Z) of the sandcastle
	// binary last pushed into an instance (#124 §7) — auth-app, broker, tenant
	// sidecars. Written on every binary push; missing means "unknown" and is
	// treated as outdated. NOT the topology schema version — that is KeyVersion.
	KeyBinaryVersion = Prefix + "binary-version"

	// KeyV2Kitchen holds the record of a tenant's Kitchen, as JSON, on the
	// kind=infra project: the project and Machine it runs on, its hostname,
	// its Launch Project, the fingerprint of its Incus certificate and its SSH
	// public key. `sc-adm kitchen deploy` writes it. A restricted certificate
	// cannot edit a project, so no Tenant Member can.
	KeyV2Kitchen = Prefix + "v2.kitchen"

	// KeyV2Registry holds the record of the install's OCI registry, as JSON,
	// on the kind=infra project of the Shared Tenant that runs it: the project
	// and Machine it runs on, its hostname and its data volume. `sc-adm
	// registry deploy` writes it, and at most one tenant of an install holds
	// one (ADR-0041).
	KeyV2Registry = Prefix + "v2.registry"
	// KeyRegistryData marks a custom volume as the registry's storage. Its
	// value is the infra project of the tenant whose registry owns it. A
	// deploy adopts only a volume that carries it, and a destroy deletes only
	// such a volume, and only when asked to.
	KeyRegistryData = Prefix + "registry-data"

	// KeyV2RemovedKeys holds the tombstones of the keys that were removed
	// from a tenant, as JSON (tenant.RemovedKeys), on the kind=infra project.
	// Every removal writes it: a member revoke, an allowlist removal, a
	// Kitchen destroy and `sc-adm tenant remove-ssh-key`. A strip removes a
	// key from a Machine only when it is listed here and no fact grants it.
	KeyV2RemovedKeys = Prefix + "v2.removed-keys"
	// KeyV2Suspended, on the kind=infra project of a Personal Tenant, holds
	// the time its user was taken off the Login Allowlist. While it is set,
	// the user's keys grant nothing in the Shared Tenants that list the user
	// as a member. Allowlisting the user again and the user's next login
	// provisioning delete it.
	KeyV2Suspended = Prefix + "v2.suspended"

	KeyAppPort   = Prefix + "app_port"
	KeyLinuxUser = Prefix + "linux_user"
	KeyCreatedBy = Prefix + "created_by"
	KeyState     = Prefix + "state"

	KindMachine   = "machine"
	KindRoute     = "route"
	KindSidecar   = "sidecar"
	KindInfra     = "infra"    // v2 per-tenant infra project (holds the sidecar + CIDR)
	KindV2Project = "project"  // v2 per-project Incus project (app machines)
	KindAuthApp   = "auth-app" // Auth App appliance instance
	KindBroker    = "broker"   // Sandcastle Broker appliance instance/project
	KindKitchen   = "kitchen"  // fleet-table kind of the Kitchen; never an instance stamp

	Version = 1

	MachineTypeContainer = "container"

	TailscaleStateRunningLoggedOut = "running-logged-out"

	// NamingModePrivate is the literal value of the legacy KeyV2PublicHostname
	// key meaning "no derived public name". Naming Mode itself is retired
	// (ADR-0028): a Machine always has its Machine Private Hostname and
	// additionally a set of Machine Public Hostnames. NamingModeZone survives
	// only as the reconciler's log vocabulary until slice 3 of #172.
	NamingModePrivate = "private"
	NamingModeZone    = "zone"

	// Machine Certificate states as mirrored into KeyV2CertState. A failed
	// state carries a reason suffix: CertStateFailedPrefix + "<reason>".
	CertStatePending      = "pending"
	CertStateIssued       = "issued"
	CertStateInstalled    = "installed"
	CertStateRenewing     = "renewing"
	CertStateFailedPrefix = "failed:"
)

type Project struct {
	Name            string `json:"name"`
	CreatedBy       string `json:"createdBy,omitempty"`
	CloudIdentity   string `json:"cloudIdentity,omitempty"`
	DockerAutostart bool   `json:"dockerAutostart,omitempty"`
	// Domain is the project's Project Domain (KeyV2Domain, ADR-0027); empty
	// for a private-mode project.
	Domain string `json:"domain,omitempty"`
	// Image is the project's default machine image (KeyV2Image); empty means
	// the CLI's stock default.
	Image string `json:"image,omitempty"`
}

type Tailscale struct {
	State            string   `json:"state,omitempty"`
	Tailnet          string   `json:"tailnet,omitempty"`
	Hostname         string   `json:"hostname,omitempty"`
	AdvertisedRoutes []string `json:"advertisedRoutes,omitempty"`
	TailscaleIPs     []string `json:"tailscaleIPs,omitempty"`
	LastCheckedAt    string   `json:"lastCheckedAt,omitempty"`
}

type MachineRef struct {
	Project string `json:"project"`
	Name    string `json:"name"`
	IP      string `json:"ip"`
}

type PublicRoute struct {
	Hostname  string `json:"hostname"`
	Project   string `json:"project"`
	Machine   string `json:"machine"`
	RoutePort int    `json:"routePort"`
}

type TenantStorageShare struct {
	SourceTenant  string                        `json:"sourceTenant"`
	SourceProject string                        `json:"sourceProject"`
	SourceDir     string                        `json:"sourceDir"`
	Name          string                        `json:"name"`
	Availability  string                        `json:"availability,omitempty"`
	CreatedBy     string                        `json:"createdBy,omitempty"`
	CreatedAt     string                        `json:"createdAt,omitempty"`
	Recipients    []TenantStorageShareRecipient `json:"recipients,omitempty"`
}

type TenantStorageShareRecipient struct {
	Tenant     string `json:"tenant"`
	State      string `json:"state"`
	OfferedBy  string `json:"offeredBy,omitempty"`
	OfferedAt  string `json:"offeredAt,omitempty"`
	AcceptedBy string `json:"acceptedBy,omitempty"`
	AcceptedAt string `json:"acceptedAt,omitempty"`
	DeclinedBy string `json:"declinedBy,omitempty"`
	DeclinedAt string `json:"declinedAt,omitempty"`
}

type Machine struct {
	Tenant          string   `json:"tenant"`
	Project         string   `json:"project"`
	Name            string   `json:"name"`
	Type            string   `json:"type"`
	Template        string   `json:"template,omitempty"`
	AppPort         int      `json:"appPort"`
	PrivateIP       string   `json:"privateIP"`
	TailscaleIP     string   `json:"tailscaleIP,omitempty"`
	LinuxUser       string   `json:"linuxUser,omitempty"`
	CloudIdentity   string   `json:"cloudIdentity,omitempty"`
	DockerAutostart bool     `json:"dockerAutostart,omitempty"`
	HomeDir         string   `json:"homeDir,omitempty"`
	WorkspaceDir    string   `json:"workspaceDir,omitempty"`
	ContainerTools  bool     `json:"containerTools,omitempty"`
	ExtraSANs       []string `json:"extraSANs,omitempty"`
	CreatedBy       string   `json:"createdBy,omitempty"`
	CreatedAt       string   `json:"createdAt,omitempty"`
	Running         bool     `json:"running,omitempty"`
	// State is Running as a word, "running" or "stopped", filled in by the
	// CLI's listings so a script reads the same field as in path mode.
	State string `json:"state,omitempty"`
	// RenderedVersion is the release whose profile document cloud-init ran at
	// creation (KeyV2RenderedVersion); CreatedVersion the CLI release that
	// created the machine (KeyV2CreatedVersion). Empty for machines created
	// before the stamps existed and for Freeform Machines.
	RenderedVersion string `json:"renderedVersion,omitempty"`
	CreatedVersion  string `json:"createdVersion,omitempty"`
	// Path is the machine's Sandcastle Path (/install/tenant/project/machine),
	// filled in by the CLI, which knows the remote; empty in server payloads.
	Path string `json:"path,omitempty"`
	// RemotePath is Path in the remote form of ADR-0030
	// (/remote/tenant/project/machine), kept for one minor release.
	RemotePath string `json:"remote_path,omitempty"`
	// Bare marks a machine created with `sc create --bare`: no login user, no
	// sshd, no shared storage. It changes how the machine is reached, so a
	// listing says so rather than leaving `sc connect` to time out.
	Bare bool `json:"bare,omitempty"`
	// DefaultPort is the stamped KeyV2DefaultPort, 0 when the machine has
	// none; EffectiveDefaultPort applies the default.
	DefaultPort int `json:"defaultPort,omitempty"`
	// Machine Public Hostnames (ADR-0028). PublicHostnames is the machine's
	// full set of public names from KeyV2PublicHostnames (sorted; falling back
	// to the legacy single KeyV2PublicHostname during the transition), empty
	// for a machine with no public name. PublicHostname is kept for one
	// release as the FIRST element of that list (empty when the list is);
	// new code reads PublicHostnames. CertStates is the per-hostname mirror
	// of KeyV2CertState (hostname → state); CertState is the WORST of them
	// (failed > pending > issued > renewing > installed — a name the mirror
	// does not know yet counts as pending), which is what `sc ls` folds into
	// its CERT column. CertNotAfter mirrors KeyV2CertNotAfter: the earliest
	// expiry among the machine's installed certificates. All are only read
	// when the machine has at least one public name.
	PublicHostname                string            `json:"publicHostname,omitempty"`
	PublicHostnames               []string          `json:"publicHostnames,omitempty"`
	ProjectCertState              string            `json:"projectCertState,omitempty"`
	ProjectCertNotAfter           string            `json:"projectCertNotAfter,omitempty"`
	CertState                     string            `json:"certState,omitempty"`
	CertStates                    map[string]string `json:"certStates,omitempty"`
	CertNotAfter                  string            `json:"certNotAfter,omitempty"`
	MachineTunnelHostname         string            `json:"machineTunnelHostname,omitempty"`
	MachineTunnelHostnames        []string          `json:"machineTunnelHostnames,omitempty"`
	MachineTunnelPendingHostnames []string          `json:"machineTunnelPendingHostnames,omitempty"`
	TailnetPublications           []string          `json:"tailnetPublications,omitempty"`
}

// EffectiveDefaultPort is where sidecar routing sends the machine's derived
// name: its stamped default port, else sidecarroute.DefaultPort.
func (m Machine) EffectiveDefaultPort() int {
	if m.DefaultPort != 0 {
		return m.DefaultPort
	}
	return sidecarroute.DefaultPort
}

// DefaultPortFromConfig reads KeyV2DefaultPort off an instance's config: the
// port, or 0 when the key is absent or not a port number.
func DefaultPortFromConfig(config map[string]string) int {
	port, err := strconv.Atoi(strings.TrimSpace(config[KeyV2DefaultPort]))
	if err != nil || port < 1 || port > 65535 {
		return 0
	}
	return port
}

// PublicNames returns the machine's public-name set, tolerating a payload
// that carries only the legacy single PublicHostname — the resource cache of
// an Auth App from before ADR-0028, or a hand-built value.
func (m Machine) PublicNames() []string {
	if len(m.PublicHostnames) > 0 {
		return m.PublicHostnames
	}
	if name := strings.TrimSpace(m.PublicHostname); name != "" {
		return []string{name}
	}
	return nil
}

// HasPublicHostname reports whether the machine carries at least one Machine
// Public Hostname (derived or explicit).
func (m Machine) HasPublicHostname() bool {
	return len(m.PublicNames()) > 0
}

// NamingMode is the retired ADR-0027 mode, kept for one release as a
// readability shim: NamingModeZone when the machine has any public name,
// NamingModePrivate otherwise. Prefer HasPublicHostname.
func (m Machine) NamingMode() string {
	if m.HasPublicHostname() {
		return NamingModeZone
	}
	return NamingModePrivate
}

// PublicHostnameFromConfig reads the legacy single-name record off an
// instance's own config: the derived Machine Public Hostname, or "" when the
// key is absent or holds the literal NamingModePrivate. Kept for the
// transition; new readers use PublicHostnamesFromConfig.
func PublicHostnameFromConfig(config map[string]string) string {
	hostname := strings.TrimSpace(config[KeyV2PublicHostname])
	if hostname == "" || hostname == NamingModePrivate {
		return ""
	}
	return hostname
}

// PublicHostnamesFromConfig reads a machine's set of Machine Public Hostnames
// (ADR-0028) off its own config: KeyV2PublicHostnames when present (split,
// normalized, sorted, deduplicated), else the legacy single
// KeyV2PublicHostname as a one-element list, else nothing.
func PublicHostnamesFromConfig(config map[string]string) []string {
	if list := ParsePublicHostnames(config[KeyV2PublicHostnames]); len(list) > 0 {
		return list
	}
	if single := PublicHostnameFromConfig(config); single != "" {
		return []string{single}
	}
	return nil
}

// ParsePublicHostnames splits the KeyV2PublicHostnames value: comma-separated
// names, lowercased and trimmed, sorted, without duplicates or blanks.
func ParsePublicHostnames(value string) []string {
	var names []string
	seen := map[string]struct{}{}
	for _, part := range strings.Split(value, ",") {
		name := strings.Trim(strings.ToLower(strings.TrimSpace(part)), ".")
		if name == "" || name == NamingModePrivate {
			continue
		}
		if _, dup := seen[name]; dup {
			continue
		}
		seen[name] = struct{}{}
		names = append(names, name)
	}
	sort.Strings(names)
	return names
}

// FormatPublicHostnames renders a set of names as the KeyV2PublicHostnames
// value: the ParsePublicHostnames normalization, joined with commas. An empty
// set renders as "" (the key is then deleted, never written empty).
func FormatPublicHostnames(names []string) string {
	return strings.Join(ParsePublicHostnames(strings.Join(names, ",")), ",")
}

// DecodeMachine fills the public-name fields of machine from an instance's
// own config (ADR-0027/0028). It is the one place those keys are read, and
// every instance → Machine conversion — the live per-project sweep and the
// ADR-0023 resource-cache renderer alike — funnels through it, so the two
// paths cannot disagree on a machine's public names or certificate state.
// Publication summaries are independent of Machine Public Hostnames, so they
// are always read. Certificate keys are ignored unless the machine has a
// public name, so a stray cert-state on an unstamped machine can never make it
// render as anything but private. CertStates is the per-hostname mirror,
// CertState its worst entry.
func DecodeMachine(config map[string]string, machine Machine) Machine {
	machine.RenderedVersion = strings.TrimSpace(config[KeyV2RenderedVersion])
	machine.CreatedVersion = strings.TrimSpace(config[KeyV2CreatedVersion])
	machine.DefaultPort = DefaultPortFromConfig(config)
	machine.PublicHostnames = PublicHostnamesFromConfig(config)
	machine.PublicHostname = ""
	machine.MachineTunnelHostnames = MachineTunnelHostnamesFromConfig(config)
	machine.MachineTunnelPendingHostnames = ParsePublicHostnames(config[KeyV2MachineTunnelPendingHostnames])
	machine.MachineTunnelHostname = ""
	if len(machine.MachineTunnelHostnames) > 0 {
		// Keep the historical scalar for API consumers through the transition.
		machine.MachineTunnelHostname = machine.MachineTunnelHostnames[0]
	}
	machine.TailnetPublications = ParsePublicHostnames(config[KeyV2TailnetPublications])
	if len(machine.PublicHostnames) == 0 {
		machine.CertState = ""
		machine.CertStates = nil
		machine.CertNotAfter = ""
		return machine
	}
	machine.PublicHostname = machine.PublicHostnames[0]
	machine.CertStates = ParseCertStates(config[KeyV2CertState], machine.PublicHostnames)
	machine.CertState = WorstCertState(machine.CertStates, machine.PublicHostnames)
	machine.CertNotAfter = strings.TrimSpace(config[KeyV2CertNotAfter])
	return machine
}

// MachineTunnelHostnamesFromConfig returns the normalized union of the new
// multi-tunnel key and the legacy singleton. New writers maintain only the
// list; accepting the old key keeps pre-collection Machines manageable.
func MachineTunnelHostnamesFromConfig(config map[string]string) []string {
	names := ParsePublicHostnames(config[KeyV2MachineTunnelHostnames])
	if legacy := strings.TrimSpace(config[KeyV2MachineTunnelHostname]); legacy != "" {
		names = append(names, legacy)
	}
	return ParsePublicHostnames(strings.Join(names, ","))
}

// CertStateOf returns the mirrored state of one of the machine's public
// names: the per-hostname entry, else — for a payload carrying only the
// folded CertState (an older Auth App's resource cache) — that value, else
// pending.
func (m Machine) CertStateOf(hostname string) string {
	if state, ok := m.CertStates[hostname]; ok {
		return state
	}
	if len(m.CertStates) == 0 && strings.TrimSpace(m.CertState) != "" {
		return strings.TrimSpace(m.CertState)
	}
	return CertStatePending
}

// FormatCertStates renders the per-hostname KeyV2CertState value:
// `host=state` pairs sorted by host, comma-joined; an empty map renders as
// "" (the key is then deleted). Hostnames are normalized like the list key.
func FormatCertStates(states map[string]string) string {
	pairs := make([]string, 0, len(states))
	for host, state := range states {
		host = strings.Trim(strings.ToLower(strings.TrimSpace(host)), ".")
		state = strings.TrimSpace(state)
		if host == "" || state == "" {
			continue
		}
		pairs = append(pairs, host+"="+state)
	}
	sort.Strings(pairs)
	return strings.Join(pairs, ",")
}

// ParseCertStates reads a KeyV2CertState value into hostname → state. A
// token without `=` is the pre-ADR-0028 single-name mirror and is taken as
// the state of the first of names (the machine's sorted public-name list);
// with no names it is dropped. Nil when nothing parses.
func ParseCertStates(value string, names []string) map[string]string {
	if strings.TrimSpace(value) == "project" {
		states := map[string]string{}
		for _, name := range names {
			states[name] = "project"
		}
		return states
	}
	var states map[string]string
	for _, token := range strings.Split(value, ",") {
		token = strings.TrimSpace(token)
		if token == "" {
			continue
		}
		host, state, ok := strings.Cut(token, "=")
		if !ok {
			if len(names) == 0 {
				continue
			}
			host, state = names[0], token
		}
		host = strings.Trim(strings.ToLower(strings.TrimSpace(host)), ".")
		state = strings.TrimSpace(state)
		if host == "" || state == "" {
			continue
		}
		if states == nil {
			states = map[string]string{}
		}
		states[host] = state
	}
	return states
}

// certStateRank orders Machine Certificate states from best to worst for
// WorstCertState: installed < renewing < issued < pending < (unknown) <
// failed. An unknown state sits just below failed so `sc ls` still shows it
// verbatim rather than hiding it behind a healthier sibling.
func certStateRank(state string) int {
	switch {
	case state == CertStateInstalled:
		return 0
	case state == CertStateRenewing:
		return 1
	case state == CertStateIssued:
		return 2
	case state == "" || state == CertStatePending:
		return 3
	case strings.HasPrefix(state, CertStateFailedPrefix):
		return 5
	default:
		return 4
	}
}

// WorstCertState folds a machine's per-hostname states into the one `sc ls`
// shows: the worst across names, where a name in names without an entry
// counts as pending. States mirrored for names the list no longer carries
// still count — the mirror lags the list by at most one pass, and hiding a
// failure behind a stale list is worse than showing it once more. "" when
// nothing is mirrored yet (the reconciler has not seen the machine; `sc ls`
// renders that as pending).
func WorstCertState(states map[string]string, names []string) string {
	if len(states) == 0 {
		return ""
	}
	worst, rank := "", -1
	consider := func(state string) {
		if r := certStateRank(state); r > rank {
			worst, rank = state, r
		}
	}
	for _, name := range names {
		state, ok := states[name]
		if !ok {
			state = CertStatePending
		}
		consider(state)
	}
	hosts := make([]string, 0, len(states))
	for host := range states {
		hosts = append(hosts, host)
	}
	sort.Strings(hosts)
	for _, host := range hosts {
		consider(states[host])
	}
	return worst
}

type Route struct {
	Hostname        string `json:"hostname"`
	TargetTenant    string `json:"targetTenant"`
	TargetProject   string `json:"targetProject"`
	TargetMachine   string `json:"targetMachine"`
	TargetIP        string `json:"targetIP"`
	RoutePort       int    `json:"routePort"`
	CreatedBy       string `json:"createdBy,omitempty"`
	IngressAttached bool   `json:"ingressAttached,omitempty"`
}

func MachineConfig(machine Machine) (map[string]string, error) {
	state, err := encodeState(machine)
	if err != nil {
		return nil, err
	}
	return map[string]string{
		KeyKind:      KindMachine,
		KeyVersion:   strconv.Itoa(Version),
		KeyTenant:    machine.Tenant,
		KeyProject:   machine.Project,
		KeyMachine:   machine.Name,
		KeyType:      machine.Type,
		KeyAppPort:   strconv.Itoa(machine.AppPort),
		KeyLinuxUser: machine.LinuxUser,
		KeyCreatedBy: machine.CreatedBy,
		KeyState:     state,
	}, nil
}

func ParseMachineConfig(config map[string]string) (Machine, error) {
	if err := requireKind(config, KindMachine); err != nil {
		return Machine{}, err
	}
	var machine Machine
	if err := decodeState(config[KeyState], &machine); err != nil {
		return Machine{}, err
	}
	if machine.Type == "" && config[KeyType] != "" {
		machine.Type = config[KeyType]
	}
	if machine.Type == "" {
		machine.Type = MachineTypeContainer
	}
	if machine.LinuxUser == "" && config[KeyLinuxUser] != "" {
		machine.LinuxUser = config[KeyLinuxUser]
	}
	if machine.LinuxUser == "" {
		machine.LinuxUser = machine.CreatedBy
	}
	return machine, nil
}

func RouteConfig(route Route) (map[string]string, error) {
	state, err := encodeState(route)
	if err != nil {
		return nil, err
	}
	return map[string]string{
		KeyKind:      KindRoute,
		KeyVersion:   strconv.Itoa(Version),
		KeyHostname:  route.Hostname,
		KeyTenant:    route.TargetTenant,
		KeyProject:   route.TargetProject,
		KeyMachine:   route.TargetMachine,
		KeyAppPort:   strconv.Itoa(route.RoutePort),
		KeyCreatedBy: route.CreatedBy,
		KeyState:     state,
	}, nil
}

func ParseRouteConfig(config map[string]string) (Route, error) {
	if err := requireKind(config, KindRoute); err != nil {
		return Route{}, err
	}
	var route Route
	if err := decodeState(config[KeyState], &route); err != nil {
		return Route{}, err
	}
	return route, nil
}

func IsManaged(config map[string]string) bool {
	return config[KeyKind] != "" && config[KeyVersion] != ""
}

func requireKind(config map[string]string, kind string) error {
	if config[KeyKind] != kind {
		return fmt.Errorf("metadata kind = %q, want %q", config[KeyKind], kind)
	}
	if config[KeyVersion] != strconv.Itoa(Version) {
		return fmt.Errorf("metadata version = %q, want %d", config[KeyVersion], Version)
	}
	return nil
}

func encodeState(value any) (string, error) {
	data, err := json.Marshal(value)
	if err != nil {
		return "", err
	}
	return string(data), nil
}

func decodeState(value string, target any) error {
	if value == "" {
		return fmt.Errorf("metadata state is required")
	}
	return json.Unmarshal([]byte(value), target)
}

// ParseMembers splits a KeyV2Members value into its normalized, de-duplicated,
// sorted user keys. Whitespace and empty entries are dropped; the input is
// comma-separated (newlines are tolerated as separators too).
func ParseMembers(value string) []string {
	seen := map[string]bool{}
	var members []string
	for _, raw := range strings.FieldsFunc(value, func(r rune) bool { return r == ',' || r == '\n' || r == ' ' || r == '\t' }) {
		user := strings.ToLower(strings.TrimSpace(raw))
		if user == "" || seen[user] {
			continue
		}
		seen[user] = true
		members = append(members, user)
	}
	sort.Strings(members)
	return members
}

// KitchenHostname reads the hostname a person reaches a tenant's Kitchen at
// from a KeyV2Kitchen value. It answers "" when there is no Kitchen, when the
// record is unreadable, and when the Kitchen is not published.
func KitchenHostname(value string) string {
	var record struct {
		Hostname string `json:"hostname"`
	}
	if strings.TrimSpace(value) == "" || json.Unmarshal([]byte(value), &record) != nil {
		return ""
	}
	return strings.TrimSpace(record.Hostname)
}

// FormatMembers renders a member list back into the KeyV2Members value:
// normalized, de-duplicated, sorted, comma-separated ("" for no members, which
// callers should treat as "delete the key").
func FormatMembers(members []string) string {
	return strings.Join(ParseMembers(strings.Join(members, ",")), ",")
}

// ParseSSHKeys splits a KeyV2SSHKey value into its individual authorized keys
// (one per line), trimmed, with blank lines and exact duplicates dropped.
// Order is preserved: the first line stays the tenant's own login key.
func ParseSSHKeys(value string) []string {
	seen := map[string]bool{}
	var keys []string
	for _, line := range strings.Split(value, "\n") {
		key := strings.TrimSpace(line)
		if key == "" || seen[key] {
			continue
		}
		seen[key] = true
		keys = append(keys, key)
	}
	return keys
}

// FormatSSHKeys renders authorized keys back into the KeyV2SSHKey value: one
// key per line, blanks and duplicates dropped, order preserved.
func FormatSSHKeys(keys []string) string {
	return strings.Join(ParseSSHKeys(strings.Join(keys, "\n")), "\n")
}
