# Sandcastle Glossary

The canonical domain vocabulary. Architecture overview in [`topology.md`](topology.md).

## Core nouns

- **Directory Selection** — The remote and project selected for a working
  directory and its descendants, unless a descendant selects its own context.
  Separate directories may select different remotes and projects independently.

- **Tenant** — The top-level ownership, identity, and infrastructure boundary.
  Its handle is the normalized GitHub username for login-provisioned tenants, or
  an admin-minted handle. Access, DNS, tailnet, storage, and the OIDC issuer are
  all scoped to it. Names key on the handle *and* the installation prefix
  (`sc-adm install --prefix`; the default `sc` normalizes to `sc2`): infra
  project `<prefix>-<tenant>`, app project `<prefix>-<tenant>-<project>`, bridge
  `<prefix>-<tenant>`. Examples elsewhere show the default `sc2-`; read the real
  names from `sc remote list` rather than deriving them from the handle alone.
- **Project** — A real Incus project owned by a tenant (`sc2-<tenant>-<project>`),
  holding that project's machines, profiles, and storage. Created/deleted as an
  actual Incus project through the broker, not a metadata label. The seeded
  first project is `default`.
- **Machine** — A freeform container or VM inside a project — a vanilla `incus`
  instance with a native name (no `<project>-<machine>` mangling; `dev` can exist
  in two projects). Sits on the shared per-tenant bridge with a private IP and is
  **not** a Tailscale node. Created from a stock cloud image; the project's
  default profile supplies its login user, SSH key, and shared volumes.
- **Sidecar** — The one instance in `sc2-<tenant>` running CoreDNS (the tenant's
  DNS zone) and the Tailscale subnet-router, plus the Incus Reach proxy. One
  sidecar serves all of the tenant's projects.
- **Shared per-tenant bridge** — One bridge, `sc2-<tenant>`, created in the
  `default` Incus project; every `sc2-<tenant>-*` project references it via
  `features.networks=false`. Projects are not network-isolated from each other.
- **Per-tenant tailnet** — The Tailscale network the tenant's sidecar joins,
  using the **tenant's own** Tailscale key (supplied at `sc login`, or joined
  interactively via the printed login URL). The sidecar is its subnet-router,
  advertising the tenant's `/24`.
- **Tailnet egress** — The reverse direction of the subnet route (ADR-0026,
  ADR-0033). Machines reach tailnet peers through the sidecar: node addresses
  (`100.64.0.0/10`) and subnet routes other tailnet routers advertise inside
  `10.0.0.0/8`, such as another install's tenant `/24`. A DHCP classless
  static route on the tenant bridge steers that traffic at the sidecar. The
  sidecar accepts tailnet routes and masquerades the traffic onto
  `tailscale0`, so peers see the sidecar's tailnet IP. Toggled per tenant
  with `sc tailscale egress on|off` and applied by the idempotent tenant
  converge. The tailnet ACL still decides what the sidecar's tag may reach.
  On for new tenants; tenants created before ADR-0033 stay off until
  switched on. All of a tenant's machines share the sidecar's ACL identity.
- **Incus Reach** — The sidecar's `tailscale serve` proxy that forwards the
  sidecar's tailnet `:8443` to the host's Incus API. The tenant's enrolled remote
  points at the sidecar's tailnet IP, so the host's TLS certificate is pinned
  end-to-end and no host port is exposed.
- **Machine Private Hostname** — The canonical name of a machine,
  `<machine>.<project>.<Tenant DNS Suffix>`, for every project including
  `default`, plus a wildcard `*.<machine>.<project>.<suffix>` (ADR-0018).
  One CoreDNS zone per tenant, the only DNS authority; the Auth App reconciler
  auto-registers every running machine. Resolves to the machine's bridge IP,
  reachable over the tenant tailnet's subnet route.
- **Default Project Short Hostname** — The one short form: `<machine>.<suffix>`
  (+ wildcard), aliasing the *default* project's machine of that name. Machines
  in other projects have no short name — never first-wins, never dependent on
  uniqueness across projects.
- **Tenant DNS Suffix** — The tenant-chosen, single-label final part of every
  machine hostname. Set at tenant creation (`--dns-suffix`), immutable
  thereafter, and defaulting to the tenant handle — but not required to equal
  it, so never assume the two are the same.
- **Project profile** — Each project's Incus `default` profile bundles the shared
  `/workspace` volume, the shared-bridge NIC, and cloud-init login
  (user + SSH key + sshd). This is how a machine "in a project" gets its shared,
  persistent workspace and is reachable over SSH for free. On hosts with
  idmapped-mount support the shared volumes are `security.shifted` so a CT and a
  VM see consistent ownership.
- **`homeshare` profile** — The project's second profile, holding the shared
  `/home` volume and nothing else. It is applied only to machines created with
  `sc create --home-share` (or `sc connect --home-share`), so a shared home
  directory across a project's machines is opt-in; every other machine keeps a
  private `/home` from its image. Profiles apply at create time — an existing
  machine keeps the profiles it was created with.
- **Per-tenant CA** — The certificate authority for private machine TLS
  hostnames, scoped to the tenant. (Leaf issuance for the private HTTPS path is
  future work; the public ingress path needs no CA install.)
- **`/.sc` volume** — The per-tenant shared-scripts volume (ADR-0022, spec
  #127): two layers mounted on every machine — `/.sc/platform` (read-only in
  machines; centrally updated platform scripts) and `/.sc/local`
  (tenant-writable from any machine, like `/workspace`). Realized as the
  per-app-project custom volumes `sc-platform`/`sc-local`.
- **Platform Payload** — The versioned file set on `/.sc/platform`
  (`tenant.PlatformPayload()`): the platform scripts plus a content-derived
  `VERSION` marker. Written once per project (tenant/project provisioning,
  `sc-adm tenant payload-sync`, `sc fix`) — never per machine; rollback is the
  previous binary's sync.
- **`/.sc` Shim** — A stable, baked stub at a fixed OS path (`/etc/ssh/sshrc`,
  appended blocks in `/etc/zsh/zshrc` + `/etc/bash.bashrc`) that sources
  `/.sc/platform/<x>` then `/.sc/local/<x>`, each `[ -r … ] &&`-guarded so a
  missing payload fails safe. The shim never changes; the payload does.

## Infrastructure

- **Auth App** — The web service at the Auth Hostname: GitHub OAuth login, CLI
  device login, tenant provisioning, the Sandcastle OIDC provider for machine
  workload identity, and the DNS auto-registration reconciler. Terminates its own
  public hostname (embedded caddy + optional cloudflared).
- **Sandcastle Broker** — The appliance that authorizes and performs privileged
  tenant + project lifecycle over the host Incus socket, authenticating callers by
  their restricted client certificate.
- **Public Route** — *Deprecated; use a Machine Tunnel (`sc tunnel publish
  <machine> --port <port> --hostname <fqdn>`).* A public HTTP(S) hostname → a
  machine, served by the edge (a caddy vhost, or a tunnel host). The host
  routes between `incusbr0` and the tenant bridge, so the edge reaches the
  machine's private IP directly.
- **Workload Identity / OIDC** — Short-lived Workload Identity Tokens the Auth
  App issues to machines; the OIDC issuer is per tenant.
- **Infrastructure Seed File** — The operator bootstrap bundle carrying Auth
  Hostname, Incus remote, CIDR pool, TLS material, and image references.
- **CIDR** — One `/24` per tenant, allocated from the installation's shared pool
  (auth-app + broker share it; the allocator de-conflicts across tenants). Role
  addresses: gateway `.1`, Tailscale `.2`, DNS `.3`.

## Auth

- **User Key** — The normalized GitHub username identifying a login user; for a
  personal tenant it is also the tenant handle.
- **CLI Device Login** — Browser-assisted device authorization that approves a
  login and provisions the caller's tenant; `sc login` drives it.
- **Restricted certificate** — The tenant's project-scoped Incus TLS client
  certificate, extended (never re-minted) when a new project is created.

## TLS / Machine Ingress

- **Tenant CA** — Per-tenant certificate authority generated at provisioning; its
  private key resides only on the tenant's sidecar. Trust root for all HTTPS on
  the tenant's machines.
- **Leaf cert** — A per-machine TLS certificate signed by the Tenant CA for the
  machine's own DNS names (e.g. `ct1.default.idefix`, `*.ct1.default.idefix`).
- **Machine name zone** — The DNS names the sidecar will sign for a tenant:
  everything under `*.default.<suffix>`. The sidecar signs any name in its own
  zone; it does not scope per machine.
- **caddy profile** — An Incus profile that installs Caddy on a machine to
  terminate HTTPS, force HTTP→HTTPS and reverse-proxy the app. It serves no
  file routes (ADR-0031; the `/_h` and `/_w` routes are gone).
- **Base image** — A reusable local Incus image published from a running machine
  with `sc image save <machine> <name>`. It captures only the instance rootfs
  (installed software), not the shared `/home` / `/workspace` volumes. Launch new
  machines from it with `sc create <machine> --image <name>`; manage with
  `sc image list` / `sc image rm`. See ADR-0019.
- **Generalize (machine)** — The first-boot step (`sandcastle-generalize`) that
  freshens a cloned machine's identity — regenerates SSH host keys + machine-id
  and drops the stale TLS leaf, the open list and the forwarder name — so
  children of a base image don't share the source machine's identity or open
  ports.

## Public DNS Zones (ADR-0027)

- **Public DNS Zone** — A Cloudflare-hosted public domain (e.g. `hase.de`) an
  admin registers with the install (`sc-adm public-dns-zone add`, also
  `sc admin public-dns-zone`) together with an API token (`Zone > DNS > Edit`
  + `Zone > Zone > Read`, that zone only) the Auth App uses to manage records
  in it. Zones may not nest; the token is stored encrypted and shown only as
  a fingerprint.
- **Project Domain** — The public name a project claims under a Public DNS Zone
  (`sc project create zp --domain baum.hase.de`, `set-domain`,
  `unset-domain`; shown by `sc project status`). At least one label below the
  zone; reserved install-wide, first come, including everything below it. Its
  machines carry the derived Machine Public Hostname `<machine>.<domain>`
  beside their private name; a project without one gives its machines no
  derived name (they may still carry explicit hostnames).
- **Machine Public Hostname** — One of a machine's *set* of public DNS names
  (ADR-0028): the derived `<machine>.<Project Domain>` when its project has a
  domain, plus any explicit name under a registered Public DNS Zone given with
  `sc create --hostname <fqdn>` or `sc hostname add|remove|list` (apex-level
  names like `web12.tc42.uk` allowed; each an install-wide, first-come
  reservation of itself + its wildcard subtree). Each name gets its own A
  records (base + `*.` wildcard, DNS-only, pointing at the machine's
  tenant-bridge address, so reachable only over the tenant tailnet), its own
  Machine Certificate and its own Caddy site block; the set is stamped as
  `user.sandcastle.v2.public-hostnames` and shown by `sc ls` (first name
  `(+N)`), `sc hostname list` and `sc project status`. Every machine keeps its
  Machine Private Hostname regardless. Distinct from a Public Route, which
  goes through the edge.
- **Naming Mode** — *Superseded by ADR-0028.* The former per-machine choice
  between `private` and `zone`, recorded in the legacy
  `user.sandcastle.v2.public-hostname`. Every machine now has its Machine
  Private Hostname and additionally a set of Machine Public Hostnames
  (`user.sandcastle.v2.public-hostnames`: the derived `<m>.<domain>` plus
  explicit `sc hostname` names); `set-domain`/`unset-domain` re-derive
  existing machines instead of being refused.
- **Machine Certificate** — The publicly trusted certificate the Auth App orders
  (Let's Encrypt, DNS-01 with the zone's token, one per Machine Public Hostname
  for `<name>` + `*.<name>`), holds, pushes into
  `/etc/sandcastle/tls/<name>/` and renews on the CA's ARI schedule. Its state
  — `pending`, `issued`, `installed`, `renewing`, `failed:<reason>` — is
  mirrored per name into `user.sandcastle.v2.cert-state`
  (`<name>=<state>,…`; `cert-not-after` is the earliest installed expiry) and
  read by `sc ls` (CERT column folds the machine's worst name: `pending` /
  `ok` / `failed` / `-`) and `sc project status` (one row per name).
- **Caddy Setup Marker** — `/etc/sandcastle/caddy.ready` (`PRIVATE=` the
  Machine Private Hostname, one `PUBLIC=<name>` per rendered public block,
  `RENDERED=`), written last by the payload's `caddy-setup` and rewritten by
  every `sandcastle-caddy-setup --refresh`. The Auth App pushes a certificate
  only when this per-name marker exists (a legacy `MODE=`/`FQDN=` marker never
  clears the gate); Dev Image machines never write one and never get a
  certificate.
- **Caddy Owned Marker** — `/etc/sandcastle/caddy.owned`. While it exists,
  `caddy-setup` (first boot and `--refresh`) leaves `/etc/caddy` and the caddy
  unit alone: no render, no drop-in, no `systemctl` call. It still writes the
  Caddy Setup Marker (`PRIVATE=` only), so certificates keep landing under
  `/etc/sandcastle/tls/` (ADR-0031).
- **Zone reconciler** — The zone stage of the Auth App's DNS reconciler (30 s
  ticker + instance events + a kick from the hostname/domain endpoints),
  working per (machine, Machine Public Hostname): converges the public-name
  list key (Freeform Machines stamped on first sight, derived names re-derived
  on a domain change), writes and prunes the public A records, pushes the
  machine's hostnames file when its set changes, orders/renews/pushes one
  Machine Certificate per name, checks for drift, and mirrors the per-name
  state. Logs as `auth-app zone reconcile: <hostname>: …`.
- **ACME directory** (`--acme-directory`) — The Let's Encrypt endpoint the
  install orders Machine Certificates from: production by default,
  `https://acme-staging-v02.api.letsencrypt.org/directory` for e2e and first
  runs. Staging and production never mix; switching re-orders every certificate.
