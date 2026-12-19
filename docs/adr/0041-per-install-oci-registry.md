# ADR-0041: one private OCI registry per install, zot on a services Machine

Date: 2026-12-19. Status: proposed (awaiting operator review). Issue #472,
plan PR 04a. Builds on ADR-0029 (Shared Tenants), ADR-0037 (the tenant
sidecar ends TLS) and the Kitchen's deploy (`sc-adm kitchen deploy`).

## Context

Issue #472 lets a repository Dockerfile start `FROM` a published Kitchen base.
The operator decided that the base is served from a registry that each install
runs for itself, reachable on the tailnet only, rather than from GHCR. PR 04b
loads the base into it by digest. The build controller (PRs 06 and 09) maps
the stable name `sandcastle/kitchen-base` to it with a BuildKit registry
mirror, so Dockerfile text is never edited.

Requirements: opt-in and additive; reachable on the tailnet and from the
install's Machines only, under a name served like every other Sandcastle
service; TLS that Docker on a Box trusts with no extra setup; anonymous pull;
push only with a credential the operator holds; storage that outlives the
Machine; content addressed, and a tag of an approved version is never moved.

## Decision

1. **The software is zot**, the minimal Linux binary of a pinned release
   (`update.ZotVersion`, SHA-256 per architecture in `internal/update`). zot is
   one static binary with an OCI-native store, htpasswd authentication and
   per-repository access control. Its policy actions separate `create` from
   `update`, so the push account gets `read` and `create` and a push that
   moves an existing tag to another manifest is refused (measured with Docker
   29.1.3: `requested access to the resource is denied`). Re-pushing the same
   manifest under its tag succeeds. Nobody gets `delete`. Anonymous clients
   get `read`. `compat: ["docker2s2"]` accepts Docker v2 schema 2
   manifests beside OCI ones, which Docker's classic store pushes.

2. **It runs on an ordinary Machine of a Shared Tenant's services project**,
   `registry` in `services` by default, beside the Kitchen. That is the
   Kitchen's placement, and it brings the same things unchanged: the tenant
   sidecar, the project profile, `sc` and the fleet. zot listens on
   `127.0.0.1:5000` only; the Machine's forwarder takes the sidecar's
   requests to it (ADR-0037 decision 4).

3. **The name is served by the tenant sidecar.** The deploy claims
   `--hostname` for the Machine through the Auth App with port 5000, exactly as
   the Kitchen's tailnet deploy does. The DNS record holds the sidecar's
   private bridge address, and the sidecar ends TLS with the project's Let's
   Encrypt certificate, which Docker and every Machine trust from the system
   store. There is no public route, Machine Tunnel, public listener or flag
   for one. `--no-hostname` leaves the name unclaimed. The hostname lies
   outside the project's own Project Domain, as the Kitchen's does: the Auth
   App refuses an explicit name that overlaps it.

4. **One per install.** The registry's record (`user.sandcastle.v2.registry`)
   lives on the tenant's infra project, which no restricted certificate can
   edit, like the Kitchen record. A deploy refuses when another tenant of the
   same install prefix holds one, or when the same tenant names another
   project or Machine. `sc-adm registry status --output json` reports the
   address for later tools.

5. **Storage is a marked custom volume** (`sandcastle-registry-<machine>`,
   marker `user.sandcastle.registry-data=<infra project>`) attached at
   `/var/lib/sandcastle-registry`. `sc-adm registry destroy` deletes the
   Machine and the record and keeps the volume; a later deploy adopts a volume
   with the tenant's marker and refuses any other. `--delete-data` deletes it.

6. **The push credential stays with the operator.** The first deploy writes a
   random 256-bit password to `~/.config/sandcastle/registry/<prefix>-<tenant>.json`
   (mode 0600). The Machine receives only a bcrypt hash. `sc-adm registry
   login` pipes the password to `docker login --password-stdin`.
   `--rotate-credential` makes a new one.

## Alternatives

| Option | Why not |
| --- | --- |
| distribution/registry (CNCF Distribution) | No way to refuse a tag overwrite: any push credential can move any tag. Its htpasswd is all-or-nothing, so anonymous read with authenticated push needs a token server. |
| Harbor | Has immutable tags, but it is a multi-container system with a database, far more than one install needs. |
| GHCR | The operator chose a per-install, tailnet-only registry. |
| Its own appliance in the infra project | Infra projects have no sidecar route or Project Domain, so it would need its own TLS and DNS path. A services Machine reuses ADR-0037. |
| Beside the Kitchen on the Kitchen's Machine | Couples two lifecycles, and an install may run a registry without a Kitchen. |
| TLS on the Machine with a Tenant CA leaf | Docker on a Box would need the Tenant CA, and ADR-0036 deprecates Machine-local names. |

## Consequences

- Every Tenant Member of the Shared Tenant can reach the registry's Machine
  as root and with it the store and the htpasswd hash, as with the Kitchen.
  The push credential itself is never on a Machine.
- Anonymous read means everyone who reaches the name can pull every image.
  Only the tailnet and the tenant's Machines reach it. Images that need
  tighter access do not belong here.
- Anonymous pull works for clients that resolve the manifest directly:
  BuildKit, containerd, Docker with the containerd image store (Docker 29 on a
  Box), crane and curl. zot answers `401` to a Docker `/v2/` ping when
  anonymous and authenticated policies are mixed, so `docker login` can push,
  and Docker's classic image store then refuses an anonymous pull with `no
  basic auth credentials` (measured with Docker 26.1.5). Such a client needs
  the containerd image store, or a read credential in a later change.
- A tag is fixed once pushed. Re-releasing a version needs a new tag; the
  digest is the identity later PRs record.
- Garbage collection removes only unreferenced blobs. Nothing deletes a
  manifest; `destroy --delete-data` is the only removal.
- The Machine has no scratch volume, and its root disk holds nothing that
  must survive.
