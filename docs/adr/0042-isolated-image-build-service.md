# ADR-0042: an opt-in image build service with disposable, isolated workers

Date: 2026-12-20. Status: proposed (awaiting operator review). Issue #472, plan PRs 08 and 09. Builds on
ADR-0037 (the tenant sidecar), ADR-0041 (the per-install registry), the build attempt store
(`internal/imagebuild/store`, #478) and the Kitchen's Dockerfile images (`kitchen/src/actions/launch/dockerfile_image.rs`).

## Context

A Kitchen Launch of a repository with `[image]` builds the repository's Dockerfile. Today the Kitchen does that
in a throwaway builder Box (`kb-<12 hex>`) in the Launch Project: the Box has ordinary egress, can reach every
address a Box reaches (the tenant network, the sidecar, the Auth App's address, the Incus API port, the tailnet),
and shares a project with the Boxes. No secret reaches it, but the build runs the repository's `RUN` lines with
that reach.

Issue #472's security model asks for builds in a disposable isolated worker with bounded resources, no
internal-network egress and no secrets, driven by an authenticated, project-scoped service. Existing installs
must not change unless an operator asks.

## Decision

1. **Opt-in, per Shared Tenant, by an administrator.** `sc-adm image-build deploy --tenant T` creates the service;
   nothing else does. A Kitchen uses it only after `sc-adm image-build enroll --tenant T`, which sets
   `KITCHEN_IMAGE_BUILD_SERVICE` for the Kitchen's units with a systemd drop-in. Without the setting, the Kitchen's
   Launch is byte for byte today's builder-Box path. `unenroll` removes the drop-in, and `destroy` removes
   everything.

2. **The controller is a Machine of the services project** (`image-build`), beside the Kitchen, running
   `sc-adm image-build serve` as its own unprivileged user. It listens with mutual TLS on port 9471 of its tenant
   address. Nothing opens that port to the sidecar, so there is no hostname, route, tunnel or public listener.
   Its server certificate is self-signed, made on the Machine, and pinned by fingerprint in the Kitchen's
   `service.json`.

3. **Enrollment is separate from user access.** The Kitchen makes its own ECDSA key pair on its Machine
   (`sc image build service identity`). The key never leaves the Machine. `enroll` copies only the certificate's
   fingerprint into the controller's `enrollments.json` for the Kitchen's Launch Project and GitHub host. An
   unenrolled certificate fails the TLS handshake, so the controller reads no byte of its request. Each request
   checks the enrollment again, so a revocation (`unenroll`, or an edit of the file) works without a restart.
   An expired certificate or enrollment is refused.

4. **Scope is mapped on the server.** A request names a Launch Project and a repository ID. The controller
   compares the project with the enrollment and answers every mismatch exactly like an unknown job (`not_found`).
   Jobs, logs, image files, cancellations and joins are scoped by `(install, tenant, Launch Project, GitHub host,
   repository ID)` in the store. One request ID answers the same result again after a lost reply, and two
   requests for one build key share one attempt.

5. **Workers are disposable instances of a restricted build project.** The build project
   `imagebuild-<prefix>-<tenant>` is outside the tenant's project names. It is `restricted`: unprivileged
   containers only, nesting allowed (Docker), no low-level keys, no host disks, devices or proxies, no snapshots,
   at most three instances, and only the build network. Each attempt gets a fresh instance `ibw-<hash of job and
   owner epoch>` from the worker image, with CPU, memory and process limits and a root disk of a fixed size. Each
   attempt is also bounded in time (`--build-minutes`). A virtual-machine worker is available with
   `--worker-type virtual-machine` where the host has KVM. The worker image is the source image (`images:debian/13`)
   with Docker, made once at deploy on the build network.

6. **The build network reaches the internet only.** The bridge `ibn-<hash>` has the ACL `ibn-<hash>-egress`. It
   rejects egress to `0.0.0.0/8`, `10.0.0.0/8`, `100.64.0.0/10` (the tailnet), `127.0.0.0/8`, `169.254.0.0/16`,
   `172.16.0.0/12`, `192.0.0.0/24`, `192.168.0.0/16`, `198.18.0.0/15`, `224.0.0.0/4`, `240.0.0.0/4`, `::1/128`,
   `fc00::/7`, `fe80::/10`, `ff00::/8`, plus each `--deny` range. Everything else goes out over NAT, and nothing
   comes in. The bridge has no IPv6.

7. **No secret reaches a worker.** The controller's only Incus credential is a certificate restricted to the build
   project. It cannot read the Launch Project, the Kitchen or a Box. A worker gets the build tar on stdin (the
   Kitchen base, the recipe and the files the ignore rules kept, the same tar the builder Box gets) and nothing
   else.

8. **The output takes today's path into the Launch Project.** The controller streams `docker export` of a
   container that is created and never started through the same packaging `sc image build package` uses
   (`machineimage.Package`). It records the split image's Incus fingerprint and serves both files to the enrolled
   client. The Kitchen fetches them with `sc image build remote` and checks the fingerprint. It then runs its
   existing private import, verifier-Box test boot and alias steps, and checks that the imported fingerprint is the
   one the service reported. The Launch log names the same phases (builder, context, build, package, import,
   verify, alias).

9. **Every way out removes the worker.** A failure, a deadline, a cancellation (the last subscriber leaving,
   `cancel --request-id`, or the Kitchen's timeout) and a lost claim delete the worker and the partial files. The
   executor's sweep deletes any `ibw-` instance that no attempt it runs owns, so a crash leaves nothing for long.
   Image files are kept for two hours for the fetch.

## Alternatives

| Option | Why not |
| --- | --- |
| Keep the builder Box, add an egress ACL to the Launch Project | The Boxes share the project and need that egress. |
| A worker Machine in a tenant project | Tenant Members' certificates and the project profile reach it. The build project must be outside the tenant. |
| Controller with a Launch Project credential that imports and promotes | It would hold a credential that reaches every Box. Handing over files keeps the Launch Project's credential with the Kitchen. |
| Run the pinned recipe plan (PR 06) in the worker now | It needs the signed base approvals and the install registry on every install. The Kitchen's key and tar are what the Launch already uses. The plan is the next step. |
| A persistent BuildKit or Podman builder (ADR-0010's appliance) | State survives between builds, and it holds registry credentials. |
| Test boot in the build project | It would need Sandcastle's provisioning there. The Kitchen's verifier Box already proves what a Launch needs. |

## Consequences

- An operator turns it on with two commands, and it changes nothing until then. `sc-adm kitchen deploy` keeps the
  drop-in, because the drop-in is not one of the files it writes.
- The worker still reaches every public address, including the install host's own public address unless the
  operator names it with `--deny`. The reach to public registries and package mirrors is the point of the build.
- Incus's bridge ACLs always let a worker's DNS (port 53) reach the host itself. Measured on Incus with
  nftables: a worker connected to another bridge's dnsmasq on the host at `172.30.0.1:53`, and was refused on
  every other host port and address it tried. A worker can therefore ask any DNS server listening on the host,
  which answers names but opens no other port.
- The build key is the Kitchen's own. A client can only confuse its own scope's builds with a wrong key.
- The disk limit applies where the storage driver enforces root sizes (ZFS, Btrfs, LVM). It does not apply on
  `dir`.
- The deploy needs a direct admin connection to Incus. The controller's binary is this program; a deploy from
  another OS or architecture passes `--binary`.
