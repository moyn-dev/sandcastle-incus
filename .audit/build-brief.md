# Build brief: implementing ADR-0036, ADR-0037, ADR-0038

Every worker reads this file first, then the three ADRs in `docs/adr/0036-*`, `0037-*`, `0038-*`, then `CLAUDE.md` and the parts of `CONTEXT.md` the unit touches.

Integration branch is `adr/public-names-sidecar-ingress`. Each unit runs in its own isolated worktree on a branch named `impl/<unit>`, based on the commit that adds this brief. Commit only on your own branch. Never push.

## Shared contract (already committed)

`internal/sidecarroute/table.go` is the contract between the Auth App, the sidecar proxy and the forwarder:

- **Route Table.** `Table`, `Route`, `Seal`, `Marshal` and `Parse`.
- **Sidecar paths.** `Dir`, `TablePath`, `CertDir` (`<CertDir>/<name>/cert.pem` and `key.pem`) and `ServedVersionPath`.
- **Headers.** `HeaderPort` and `HeaderMachine`.
- **Ports and the open list.** `ForwarderPort` (61080), the URL port range (1024 to 32767), `SidecarOwnPorts` (53 and 9443), `DefaultPort` (3000), `BoxDefaultPort` (3773) and `PortsDir` (`/etc/sandcastle/ports.d`).

Extend this package where you need to; don't fork it. A change to the contract goes in your unit's report.

## Decisions taken by the coordinator (Thies is asleep; these are reversible)

1. **`sc host` vs the existing alias.** `sc hostname` today has the alias `host` (`internal/cli/hostname.go:122`). `sc host` becomes its own command that takes a machine reference, a public name, a port name or a URL. The `hostname` subcommands (`add`, `list`, `remove` and their aliases) are also registered under it, so `sc host add …` keeps working. `sc hostname` itself is unchanged apart from losing the alias.
2. **The legacy sidecar tailnet publication binds `:443` and `:80` on the sidecar** (`internal/incusx/tailnet_publications.go:74-85`). The proxy is installed lazily, when a tenant's first Project flips to sidecar routing. A flip is refused with a clear error while that tenant has legacy sidecar tailnet publications.
3. **Owned-Caddy Machines.** The forwarder is a separate systemd unit, `sandcastle-forwarder.service`. It runs the platform Caddy (`/.sc/platform/sbin/caddy`) with its own config (`/etc/sandcastle/forwarder/Caddyfile`, `admin off`). It is independent of `caddy-setup` and of the Caddy Owned Marker. This amends ADR-0037 decision 4 ("a second site in the Machine's existing Caddy"); record the change in `implementation-notes.md` and the ADR.
4. **Explicit outside names keep `*.name`.** An explicit name outside a Project Domain keeps its wildcard record and subtree reservation. Under sidecar routing both the name and `*.name` point at the sidecar, and the Route Table gets both, at the Machine's default port (or the claim's port). Only the *derived* name loses `*.<machine>` (ADR-0036 decision 5).
5. **Default port.**
   - The new instance key is `meta.KeyV2DefaultPort` (`user.sandcastle.v2.default-port`), set by `sc create --port N`.
   - When the key is absent the default is 3000. The Box image's Machines use 3773.
   - Machine-mode routing (today's Machine Caddy) still proxies to 3000. The default port applies to sidecar routing.
6. **Routing state per Project.**
   - The column `routing` on the Project Domain claim takes `machine` (default, today), `sidecar` (DNS points at the sidecar, Machines still hold certificates) or `sidecar-only` (no certificates on Machines). New claims default to `machine`, so nothing changes until a Project flips (additive rule).
   - The user flips with `sc project routing [<project>] [machine|sidecar|sidecar-only]`, through the Auth App API, like `set-domain`. Without a mode argument it prints the current one.
   - Flipping back re-pushes certificates.
7. **Default Project Domains are off by default.**
   - The install-level setting is `auth-app serve --default-project-domains` (and `sc-adm install --default-project-domains`).
   - When on: new Projects claim `<project>.<suffix>.<auth hostname>`, existing Projects are backfilled, and `unset-domain` returns to the default.
   - When off: behaviour is unchanged.
   - Rationale: one Let's Encrypt order per Project against a budget of 50 per week shared under `moyn.dev`.
8. **Route Table version check.** It reads `ServedVersionPath` back over the Incus file API; the Auth App has no L3 path to the bridge.

## Code map (from the read-only survey, file:line on f159d79b)

- **Project Certificates.**
  - Ordering: `internal/authapp/project_certificates.go:20,34`.
  - Push to Machines: `serveProjectCertificate` (:62), then `push` (`zone_reconcile.go:1059`), then `ZoneMachineServer.PushMachineCertificate` (interface `zone_reconcile.go:83-107`; impl `internal/incusx/zone_reconcile.go:181`, which does `CreateInstanceFile` plus `ExecInstance` with `mv`, then `sandcastle-caddy-setup --refresh`).
  - The sidecar file-write pattern to copy: `reconcileOneV2TenantDNS` (`internal/incusx/dns_v2.go:111-240`).
  - Sidecar addressing: `naming.V2TenantInfraProjectName` (`internal/naming/v2.go:46`) and `naming.V2SidecarInstanceName` (`v2.go:27`). `listZoneMachines` (`incusx/zone_reconcile.go:54`) already has `PrivateCIDR` and `InfraProject`. The sidecar IP is `cidr.RoleAddress(prefix, cidr.DNSHostOctet)` (`internal/cidr/roles.go:6`).
- **Zone records.** `ReconcileFleet` (`zone_reconcile.go:337`), then `classify` (:482), then `desiredZoneRecords` (:592; the derived wildcard is at :603, `t.projectDomain == "" || t.derived`), with the `managed` and `keep` sets at :646-660.
- **Project Domain.**
  - Storage: the Auth DB `project_domain_claims` (`project_domain_claims.go:31`, `ClaimProjectDomain` :172) and `meta.KeyV2Domain`.
  - Writes: `SetProjectDomainV2` (`incusx/project_domain_v2.go:76`) re-renders the profile.
  - Handlers: `projectDomainSet` and `projectDomainUnset` (`internal/authapp/projects_api.go:281,361`); CLI at `internal/cli/project.go:313,358`.
  - Validation: `validateProjectDomain` (:254), `scanProjectDomainConflicts` (:281).
  - Project creation: `app.go:1397`, `projectCreateWithDomain` (`projects_api.go:105`) and the initial project in `provision.go`.
  - Tenant suffix: `GetDNSSuffixClaimByTenant` (`dns_suffix_claims.go:79`).
- **Hostname claims.**
  - Entry points: `sc create --alias` (`internal/cli/create.go:75`, expanded at `create_v2.go:453-461`, then `claimMachineHostnamesBeforeCreate` at `hostname.go:85`) and `sc hostname add` (`hostname.go:153`). Both reach `machineHostnameAdd` (`machine_hostnames_api.go:202`), then `ClaimMachineHostname` (`machine_hostnames.go:206`; `validateMachineHostname` :310).
  - Schema at :29, struct at :50, INSERT at :286, `listMachineHostnames` at :413. The request type is `MachineHostnameRequest` (`machine_hostnames_api.go:36`).
- **Sidecar provisioning.**
  - `configureV2TLSSigner` (`internal/incusx/tenant_create_v2.go:895-947`) pushes the binary to `/usr/local/bin/sandcastle-admin` and installs the unit.
  - The command tree is in `internal/cli/sidecar.go` (`newSidecarCommand` :21).
  - Update: `UpdateTenantSidecar` (`incusx/binary_update.go:166-213`).
  - nft install pattern: `ensureV2SidecarEgress` (`tenant_create_v2.go:274-322`) and `internal/tenant/egress.go:52-66`. nft is not on the stock image.
- **Machine side.**
  - `caddyIngressSetupScript`: `internal/tenant/create_plan_v2.go:903-1060`. It is POSIX sh, enforced by `TestPayloadScriptsArePOSIXSh`.
  - Platform payload: `PlatformPayload()` (`internal/tenant/platform_payload.go:69-80`), delivered by `SyncTenantPlatformPayload` (`incusx/sc_payload.go:37`). `/.sc/platform/bin` is on PATH.
  - `machine.env` is written once by cloud-init (`create_plan_v2.go:122-131` and :246), with `FQDN`, `PUBLIC_HOSTNAMES`, `SIGNER` and `HOME`.
  - `/etc/sandcastle/project-domain` is pushed by `PushMachineProjectDomain` (`incusx/zone_reconcile.go:283`).
  - `installAgenticScript` is at `create_plan_v2.go:398`.
- **NIC.** `v2AppProfileDevices` (`incusx/tenant_create_v2.go:636-639`). Profiles are re-rendered through `ensureExactProfile` (`tenant_create.go:154`) and `ensureV2ProfilePair` (:524).
- **CLI into a Machine with the restricted cert.** `installMachineTunnel` (`internal/cli/tunnel.go:87-116`, `config.incusRunner`), tested with the fake runner in `internal/cli/tunnel_test.go`.
- **`sc connect` cache.** `dialV2MachineViaCache` (`internal/cli/connect_cache.go:50-126`), `meta.Machine` (`meta.go:252-300`), `pinnedSSHArgs` (:245), the host key alias `v2MachineNames(...)[0]` (`hostkeys_v2.go:24`), and the live fallback `resolveV2MachineTarget` (`create_v2.go:254`).
- **SSH block.** `fix.go:430` passes `found.PublicHostnames` into `v2MachineNames` for the managed block. Pass nil there only.
- **Cookies.**
  - `sessionCookie: "sandcastle_session"` (`app.go:1151`), written at `login.go:106` and `simulate.go:59`.
  - `loginNextCookie` (`login.go:48`).
  - About 10 tests hard-code the name.
- **Kitchen.** The `images/box/box.sh` router is at :522-584, the probe at :225-227 and :267-268. On the Rust side see `kitchen/src/actions/boxes.rs:15,25,29`, `launch/run.rs:220-275` and `pairing.rs:165-172`. The launch domain is in `internal/cli/kitchen_hostnames.go:47`.
- **Test patterns.**
  - `fakeZoneFleet` (`internal/authapp/zone_reconcile_test.go:33`).
  - The incusx fakes.
  - SQLite claim tests.
  - caddy-setup goldens that run the script (`internal/tenant/caddy_setup_test.go`).
  - The fake `incusRunner` (`internal/cli/tunnel_test.go`).

## Rules for every unit

- **Gates.** `go build ./...`, `go vet ./...`, `gofmt -l` (empty) and `go test ./...` all pass in your worktree before you report. Tests check behaviour: for each test, name the defect it catches.
- **No v1 code paths.** Use `CONTEXT.md` vocabulary.
- **Comments only for a non-obvious why.** No narration comments.
- **Docs.** Docs in `docs/` (`usage.html`, `e2e-sc2.md`, the skill under `docs/agents/skills/sandcastle/` plus `make skill-sync`) are a separate unit unless your brief says otherwise. Do add an `implementation-notes.md` entry for any decision not in the ADR.
- **Commits.** Small, imperative subject, body says why, ending with the line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- **The report back.**
  - What you built, with file:line.
  - The exact test commands and their results.
  - What you could not verify.
  - Any contract change.
  - Your branch HEAD SHA.
