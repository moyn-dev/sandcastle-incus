# sc2 End-to-End Test Protocol

A re-executable runbook that validates the full sc2 (v2) feature set: appliance
deploy → tenant provisioning (stock Debian sidecar) → client enrollment → machine
+ DNS → per-tenant HTTPS. Every step lists the command and the **PASS** criterion.

Run it top-to-bottom. **Phase 0 (teardown)** makes it idempotent — re-running
starts from a clean slate.

## Status legend
- ✅ **validated** live on `big` (2026-07-02)
- ⚠️ **partial** — works but has a known rough edge (noted inline)
- 🚧 **to build** — feature not implemented yet; step documents the target

## Prerequisites
- Run from a host with the **admin** Incus remote: `export INCUS_CONF=~/.config/incus-admin` (remote `big`).
- **On a kitchen-setup box** (moyn-dev/kitchen-setup): `kitchen-setup.toml` (the name since kitchen-setup#50; a launch reads no `kitchen.toml`) asks the launch for nesting, `/dev/kvm` with vsock, and the e2e secrets by name; the box then runs `mise run setup`, which is `scripts/kitchen-setup.sh` (it refuses to run anywhere but a box) and installs Incus from Zabbly and inits it with incusbr0 on `172.30.0.1/24` (`INCUS_BRIDGE_ADDRESS`), clear of the box's routes to `10.0.0.0/8` and `100.64.0.0/10`. The values come from kitchen-setup's vault (`kitchen-setup grant moyn-dev/sandcastle-incus`) and land in `~/.kitchen-setup/env`, outside the clone: `scripts/e2e.sh` reads that file when `.env.sc2` is absent, and the manual steps source it in place of `./.env.sc2`. `TAILSCALE_AUTH_KEY` is optional there, so a box for other work launches without a grant; every live phase still needs it. The box's Incus is reached over its unix socket as the box user, not through `INCUS_CONF`. ⚠️ **First box run (#239, 2026-11-24, no secrets granted):** the `unit`, `gated`, `incus` and `pdz` (clean SKIP) tiers PASS, and the two-VM protocol runs nested in the box's Incus, with these changes:
  - Launch the VMs one at a time: two parallel `incus launch` of the same uncached image race in the box user's `~/.cache/incus` (`mkdir …: file exists`). `images:debian/13/cloud --vm` boots to `cloud-init status` done in about 30 s; a VM inside the server VM (`sc create vm1 --vm`) in about 50 s.
  - Give the server VM a bigger root disk (`-d root,size=80GiB`): the default 10 GiB fills up after the appliances, a sidecar and about five machines (`Unable to unpack image, run out of disk space`). Growing it later needs a VM restart; the appliances and machines come back by themselves.
  - With `--ingress none` the auth-app serves plain HTTP on `:9444` inside the server VM's `sc2-net`. A proxy device stands in for the edge: `incus config device add sc2-auth-app e2eedge proxy listen=tcp:0.0.0.0:80 connect=tcp:127.0.0.1:9444 --project sc2-infra`, an `/etc/hosts` line for the Auth Hostname on the client, and `sc login http://<auth-host> …`; `curl http://<auth-host>/healthz` from the client is 200.
  - The tenant's Incus remote is enrolled as `https://<server-vm>:8443`, which the client reaches over `incusbr0`, so without any tailnet `sc login --skip-setup` provisions the tenant, and steps 1 (suffix), 2, 2b, 2c, 2d, 2e, 4 (except `sc c`), 4a and 5 PASS. Step 3 PASSES when `dig` runs on the server VM. What needs the tailnet (`sc c`/ssh, 2d-ii/iii, routing checks) is blocked: the client has no route to the tenant /24.
- ✅ **Box run with secrets (2026-11-25, `moyn-dev.net`, nested `e2eserver` + `e2eclient`):** `sc-adm install --ingress cloudflare --cloudflare-api-token … --simulate-github-token … --acme-directory <LE staging> --auth-hostname <run>.moyn-dev.net` on the server VM (no broker: the Cloudflare install serves the tenant plane from the auth-app); `tailscale up --authkey … --accept-routes` and a full `sc login` (no `--skip-setup`) on the client: the `tag:sandcastle` autoApprover approves the sidecar's /24, all routing checks ✓. From the client: `pdz` (Phase 12, 12a–12g + 12f) **ALL PASS**, the Machine publication lifecycle **ALL PASS**, `sc c` over the tailnet, the cache-first connect (2d-ii hit) and 8c (tenant-CA HTTPS) PASS. The `unit`, `gated`, `incus` tiers PASS; `images` PASS (base + AI) once the AI image takes Node 22 from mise: Debian 13 ships Node 20.19, and current `skills` (≥ 1.5.19, `npx skills@latest`) and Claude Code (≥ 2.1.198) need Node ≥ 22. PASS for the AI image also means `node --version` is 22.x at `/usr/local/bin/node`, `claude`/`codex`/`gemini --version` print the pinned versions, and `/etc/skel/.claude/skills` is populated. Run the drivers on the client VM directly (`scripts/e2e-pdz.sh`, `scripts/e2e-machine-publications.sh` with `SANDCASTLE_E2E_SANDCASTLE_BIN`): the Go tiers only wrap them. Fixed on the way: `sc` under `$HOME` after a full login, the first certificate push waiting on a cached absent marker, A records waiting for the ticker when a lease lands after the settle passes, `sc ls` not resolving the Project Certificate on the cached path, `sc tailnet publish --wait` never ready under staging, and the drivers' stale project-certificate / `sc ls -l` / alias / apex assertions. The `images` tier needs `docker` on the box (not in `kitchen-setup.toml`'s packages).
- The one **fat binary** built static for linux: `bin/linux-amd64/sandcastle` (`make build` with `GOOS=linux GOARCH=amd64 CGO_ENABLED=0 BIN_DIR=bin/linux-amd64`). It is copied into every appliance.
- **A release's files without a release.** `scripts/release-local.sh build [--ref REF]` builds the CLI for macOS arm64 and Linux amd64 and the Kitchen for Linux amd64 in Docker, and publishes nothing (`docs/usage.html`, "Build a release or run CI in Docker"). PASS: `tmp/release-local/<version>-*/` holds `sandcastle-darwin-arm64.tar.gz`, `sandcastle-linux-amd64.tar.gz`, `kitchen-linux-amd64.tar.gz` and a `checksums.txt` of exactly these, and the `smoke-amd64` line says `ok`, or `cached` when the same commit passed before. `scripts/release-local.sh ci` runs the `unit` and `gated` tiers and the Kitchen's CI job the same way.
- **Stock images, no `sandcastle/base`.** Everything (auth-app, broker, tenant sidecars) runs on the stock upstream image `images:debian/13`, **pulled on demand from the public `images:` remote** — no custom image build and no manual `incus image copy` pre-caching required. (The appliance/sidecar launch code resolves `images:…`/`ubuntu:…` refs to a simplestreams pull; a bare alias or fingerprint still means a local image.) The Incus **server** just needs outbound access to `images.linuxcontainers.org`.
- **Host network listener — now automatic.** Provisioning turns the daemon's network listener on itself: `CreateToken` calls `ensureServerListening`, which sets `core.https_address=:8443` if unset (a fresh `incus admin init --minimal` host only has the unix socket). No manual `incus config set core.https_address :8443` is needed anymore; before this fix, provisioning failed at token issuance with `Can't issue token when server isn't listening on network`.
- **Client needs the `incus` CLI.** `sc login` shells out to `incus remote add` to enrol the tenant remote, so the client machine must have the Incus client installed (`apt-get install -y incus-client` on Debian/Ubuntu; `incus-client` is the lightweight client-only package). Without it, login provisions the tenant but fails at enrollment with `incus remote add: exec: "incus": executable file not found in $PATH`.
- **GitHub auth — two modes:**
  - **Simulated (no OAuth app, recommended for e2e):** deploy the auth-app with `--simulate-github-token <secret>`; log in with `sc login <auth-host> --simulate-token <secret> --as <username>`. No `GH_CLIENT_ID`/`GH_CLIENT_SECRET`, no browser, no network to GitHub. **Dev/e2e only.**
  - **Real OAuth app:** `.env.sc2` with `GH_CLIENT_ID`, `GH_CLIENT_SECRET`; the OAuth **callback URL is `https://<auth-host>/oauth/github/callback`** (note `/oauth/…`, not `/login/…`).
- `.env.sc2` at repo root (start from the tracked `.env.e2e.sample`) with: `PUBIC_URL=sc2.thieso2.dev`, `TAILSCALE_AUTH_KEY` (**reusable** — the client and every sidecar join with it; a single-use key fails at the sidecar with "API key … not valid"), and (real-OAuth only) `GH_CLIENT_ID`/`GH_CLIENT_SECRET`. (An optional `TAILSCALE_API_KEY` is useful only for the harness's own tenant-side route-approval scripting — the product has no API-key flag.) For **Phase 12** add `SANDCASTLE_E2E_CLOUDFLARE_TOKEN` and `SANDCASTLE_E2E_PUBLIC_DNS_ZONE` (a dedicated Cloudflare test zone the token can edit); without them Phase 12 is skipped, not failed.
- **The e2e test domain is `moyn-dev.net`** (registered 2026-11-25 for this, used for nothing else, its own Cloudflare zone). Use it as `SANDCASTLE_E2E_PUBLIC_DNS_ZONE` and put every run hostname one label below it: the Auth Hostname (`<run>.moyn-dev.net`), Phase 12's Project Domains (`e2e-<run>.moyn-dev.net`) and explicit names (`api-<run>.moyn-dev.net`), and Machine Tunnels (`tunnel-<run>.moyn-dev.net`). Cloudflare's free Universal SSL certificate covers `moyn-dev.net` and `*.moyn-dev.net` only, so a proxied name deeper than one label (or a subzone of another domain, as the first #239 runs used) fails at the edge with a TLS handshake failure. The token is scoped to this zone: `Zone:Read` + `DNS:Edit`, plus account-level `Cloudflare Tunnel:Edit` for the Cloudflare-ingress install and the Machine Tunnel phase. Teardown deletes the run's tunnels and records; the zone stays.
- **Tenant machine reachability (per-tenant tailnet, ADR-0017).** Every sandcastle is part of a tailnet by default — the tailnet is the main operation mode, and every access path (CLI, SSH, DNS, the Incus remote) rides it. The sidecar advertises the tenant `/24` as a subnet route; a client reaches tenant machines only once that route is **approved** and the client **accepts routes**. Every sidecar joins the tailnet tagged **`tag:sandcastle`** (`tailscale up --advertise-tags=tag:sandcastle`), so the **recommended zero-touch approval** is a Tailscale ACL `autoApprovers` rule that auto-approves any route advertised by that tag — no API key, no manual step. Add to the tailnet policy:
  ```jsonc
  "tagOwners":     { "tag:sandcastle": ["autogroup:admin"] },
  "autoApprovers": { "routes": { "10.0.0.0/8": ["tag:sandcastle"] } }
  ```
  (Scope the route prefix to your CIDR pool.) On the client side, `sc login` enables `--accept-routes` and **verifies the route actually egresses over the tailnet, halting with guidance if not** (a raw connect to the gateway is not trusted — it can leak via the client's own LAN). Alternative to the tag rule: approve each route manually in the Tailscale admin console.
- **CIDR pools must not overlap the host's own network.** Pick `/16`s clear of the host IP and of `incusbr0`/other bridges (e.g. broker `10.249.0.0/16`, auth-app `10.250.0.0/16`). The allocator only sees existing v2 tenants, not the host subnet — an overlap fails with `dnsmasq: Address already in use`.
- Public DNS: `sc2.thieso2.dev` → the host's public IP (`65.21.132.31`). *(On an IP-less host, front the auth-host via a Cloudflare tunnel + `sc-edge` instead — see `docs/handoff-sandcastle-e2e-tunnel.md`.)*
- `TENANT=e2etest` throughout.

```bash
cd /workspace/sandcastle-incus
export INCUS_CONF=~/.config/incus-admin
set -a; . ./.env.sc2; set +a
TENANT=e2etest
SSHKEY=$(cat ~/.ssh/sandcastle_ed25519.pub)
IMAGE=images:debian/13          # stock upstream image, pulled on demand
SIMULATE_TOKEN=e2e-simulate-$(head -c6 /dev/urandom | base64 | tr -dc a-z0-9)   # simulated-auth mode
```

---

## The two-VM protocol ✅ — bare server VM + bare client VM

**The canonical e2e shape** (validated live 2026-07-06, `e2eserver`/`e2eclient`
on `obelix`): the operator hands over **two bare Debian 13 VMs**. VM 1 becomes
the **sc server** (Incus + auth-app + broker + public ingress); VM 2 becomes the
**client**, where **all client functionality** is installed and tested. Nothing
is mocked and nothing is pre-installed — both machines start from a stock
`images:debian/13/cloud` (or any bare Debian 13 with SSH + sudo).

Operator-supplied inputs: a first-level public hostname on a Cloudflare zone +
either a Cloudflare **API token** (installer creates tunnel + DNS itself) or a
dashboard-created **tunnel token**; a **Tailscale auth key** (the tenant's own
tailnet); optionally a Tailscale **API key** for tenant-side route approval; a
random `SIMULATE_TOKEN` (simulated GitHub — no OAuth app).

**Credentials come from the operator's gitignored `.env*` file** (repo-root
`.env.default`, or a run-specific `.env.sc2` sourced in the prologue) so the
whole e2e runs unattended — the harness sources it (`set -a; . ./.env.default;
set +a`) and never prompts. The Tailscale side is already there
(`SANDCASTLE_E2E_TAILSCALE_AUTHKEY`, `SANDCASTLE_E2E_TAILSCALE_TAG`,
`SANDCASTLE_E2E_TAILSCALE_ROUTES_APPROVED`, plus `SANDCASTLE_TAILSCALE_AUTHKEY`
/ `SANDCASTLE_AUTH_TAILSCALE_AUTHKEY` for install-time keys); keep the
Cloudflare API token for `--cloudflare-api-token` next to them
(`SANDCASTLE_E2E_CLOUDFLARE_API_TOKEN`). Never commit these files.

**Test-lab access (unattended SSH, verified live 2026-07-07).** The lab VMs on
`big` are reachable through host port-forwards, passwordless with the
operator's standard key:

```bash
ssh -p 7001 sc@big.thieso2.dev   # → obelix
ssh -p 7002 sc@big.thieso2.dev   # → asterix
```

Additional passwordless per-VM keys are named `<host>_ed25519` and may live in
`~/.config/sandcastle/` (e.g. `obelix_ed25519`, `asterix_ed25519`,
`e2e-test_ed25519`) or in `~/` — pass one with `ssh -i` when the default key
isn't authorized.

**Unattended by default.** The e2e must run with no human in the loop, so the
server install **always** includes `--simulate-github-token "$SIMULATE_TOKEN"`
— even when real OAuth credentials are also configured: the two modes coexist
(the token-gated `/oauth/github/simulate` endpoint registers *in addition to*
the real OAuth handlers), so humans can still log in with GitHub while the
harness short-circuits OAuth with `sc login --simulate-token … --as <user>`.
The secret gates everything — treat it like a password, generate it fresh per
run, and never enable it on a production install you don't intend to test
against. An attended real-OAuth login is an optional extra verification, not
part of the default protocol.

### Multi-install coexistence + shared identity (validated from scratch 2026-07-07)

Several sandcastles share one Incus host via `--prefix` (e.g. `sc` +
`--prefix id`), each with its own hostname/tunnel, CIDR pool, and Tenant DNS
Suffix. Validated **from scratch** (purged host → `install-incus` → two
`sc-adm install` runs) side by side on one server + one client:

- **Server:** distinct appliances (`sc2-*` vs `id-*`); tunnel installs bind
  **no broker host port** (tenant plane = auth-app token-gated
  `POST /api/projects`), so with a Cloudflare tunnel the broker appliance is
  **not deployed at all** and **nothing binds `:9443` on the host**. Own-tenant
  lookup,
  `tenant.List`, and the DNS reconciler are all prefix-scoped (`meta.KeyV2Prefix`
  on the infra project), so same-named tenants of different installs are
  distinct and each auth-app only sweeps its own sidecars. This scoping covers
  **v1 tenants too**, more strictly: a `kind=tenant` project is **always** a
  legacy install's tenant — same-named or not, whatever the prefix — so its
  `/24` is **occupied**, never adopted as `PreferredCIDR` (the v1 bridge, with
  its dnsmasq on the gateway IP, may still be live; the v2 path never creates
  `kind=tenant` projects). Before this, a first login by a user who owned a v1
  tenant reused the v1 tenant's `/24` and the new install's bridge died with
  `dnsmasq: failed to create listening socket for <gw>: Address already in
  use`. Regression test: `TestProvisionReuseInputsNeverOwnsV1CIDR`. **e2e
  check:** on a host with a v1 `sc-<user>` tenant, first login by the same
  user to any v2 install provisions on a fresh `/24`.
- **Own appliance bridge:** each install creates and owns a NATed bridge
  `<prefix>-net` (`sc2-net`, `id-net`) when that fits Linux's 15-character
  interface-name limit; longer prefixes use a stable hashed `sc-<hash>-net`
  name. It has an Incus auto-picked subnet and puts
  its auth-app/broker on it — so the appliances share **no** network object with
  v1 or with another install (only the Incus daemon is shared). `--bridge`
  overrides to an existing bridge (e.g. `incusbr0`). Per-tenant bridges are
  unchanged — each tenant still owns its own `/24`. **e2e check:** after two
  installs, `incus network list` shows `sc2-net` and `id-net` as distinct
  managed bridges, and nothing binds `:9443` on the host.
- **Client — shared identity:** all enrollments live in ONE incus config dir
  (`~/.config/sandcastle/incus`) sharing ONE client keypair; each install is a
  plain remote — `sc-<tenant>` (default install), `sc-<prefix>-<tenant>`
  otherwise — so `incus remote switch sc-id-<tenant>` moves between sandcastles
  natively. Each remote is pinned to its install's default project (the shared
  cert's server-side default is ambiguous). Because Incus keys trust by
  fingerprint, `sc login` sends the client's existing cert and each install
  **unions** its projects into that one trust entry. Enrolling the *second*
  install can't redeem the join token (the daemon already trusts the keypair —
  `Client is already trusted`), so `sc login` falls back to a certificate-based
  `incus remote add … --auth-type=tls --accept-certificate --project
  <install-default>`. The explicit `--project` is load-bearing: without it
  `incus remote add` sees both installs' projects through the shared cert and
  **prompts interactively**, which EOFs and hangs the login. Regression test:
  `TestTrustedClientRemoteAddArgsPinsProject`.
- **Parallel logins to two installs on one daemon:** on a client with no
  client certificate yet, start `sc login https://<host-a>` and
  `sc login https://<host-b>` at the same time and approve both. **PASS:** one
  of them prints `login: another sc login on this computer is enrolling;
  waiting for it to finish`, both end enrolled, and `incus list
  <remote-a>:` and `incus list <remote-b>:` both answer, with no
  `User does not have permission for project …`. The lock
  `~/.config/sandcastle/login.lock` covers each poll through the enrollment,
  so the second login's approving poll sends the certificate the first one
  created. Regression test:
  `TestLoginWaitsForParallelEnrollmentAndSendsItsCertificate`.
- **Proven green:** native `incus launch sc-e2e:web` and `sc-id-e2e:api` both
  RUNNING from the one client; per-install DNS zones with **zero cross-zone
  bleed** (`web.default.e2e` resolves in the sc zone and is NXDOMAIN in the id
  zone, and vice-versa for `api.default.idefix`).

**One client, several sandcastles on the SAME Incus daemon (validated live
2026-07-07, prefixes `tc2` + `tc3`).** Every sidecar's Incus Reach proxies to
the *same* host Incus API, and the shared client cert's trust entry unions the
projects of every install the user enrolled in — so from the daemon's point of
view all of one user's remotes are interchangeable, and only the
`INCUS_PROJECT` pin separates the installs. The CLI therefore scopes every
tenant lookup to the install the **configured remote** belongs to: the remote
name encodes the install (`sc-<prefix>-<tenant>`, `sc-<tenant>` for the
default prefix; inverted by `installPrefixFromRemoteName`, regression test
`TestInstallPrefixFromRemoteName`). Without that scoping, `sc incus`,
`sc create`, and `sc connect` matched the first same-named tenant on the daemon
and silently operated on the *other* install's project.
- **Pools of a second install (#316, #227).** On a host carrying two installs
  (distinct `--prefix` and `--cidr-pool`, and a storage pool not named
  `default`), run `sc-adm tenant create <new> --dry-run -o json` against the
  second install with neither `--cidr-pool`/`--storage-pool` nor
  `SANDCASTLE_CIDR_POOL`/`SANDCASTLE_STORAGE_POOL`. **PASS:** stderr prints
  `CIDR pool: <second install's pool> (from <prefix>-auth-app:…)` and
  `Storage pool: <pool> (from …)`, and the plan's `privateCIDR` lies in the
  second install's pool and is no /24 of the first. Re-run `tenant create` for
  an existing tenant: it prints `CIDR pool: <its own /16> (from tenant …)`
  (also when its /24 lies outside the install's recorded range) and
  `Storage pool: <recorded> (from tenant …)`, and
  leaves `user.sandcastle.v2.pool` unchanged; with a different
  `--storage-pool` it is refused naming both pools and writes nothing; a pool
  the host lacks fails before any project is written. Go tests:
  `TestFirstTenantOfASecondInstallTakesItsOwnPools`,
  `TestSecondInstallWithoutRecordFollowsItsTenants`,
  `TestNoSubnetOfAnotherInstallIsAllocated`,
  `TestStoragePoolFlagAndEnvironmentWinOverTheRecord`,
  `TestRepeatedCreateKeepsTheTenantsPool`,
  `TestRepeatedCreateKeepsATenantOutsideTheRecordedRange`,
  `TestCreateTenantV2ChecksTheStoragePoolBeforeAnyWrite`,
  `TestRepeatedLoginKeepsTheRecordedStoragePool`,
  `TestBrokerCreateKeepsTheRecordedStoragePool`. The live run on a host without
  a `default` pool is open (needs a person).
- **Protocol:** install two sandcastles on one Incus host with distinct
  `--prefix`, distinct `--auth-hostname`, distinct `--cidr-pool`, and log the
  same GitHub user into BOTH from one client machine, choosing a different
  Tenant DNS Suffix per login (e.g. `sc login https://<host-a> --dns-suffix=tcA`,
  `sc login https://<host-b> --dns-suffix=tcB`). Switch installs with
  `sc remote switch <suffix>`. **PASS:** the nearest `.sandcastle.yml` selects the
  remote and project; the CLI's tenant and bearer identity follow that selection
  in memory. Global Sandcastle and Incus defaults are unchanged. Without a local
  file, existing global defaults are fallback; environment overrides still win.
  **Bearer identity follows the remote (#112):** login also records the CLI
  token and Broker URL per REMOTE (`remote_auth_tokens`/`remote_brokers`), so
  switching between two tenants of ONE install (same Auth Hostname — the
  hostname-keyed maps can't tell them apart) swaps the token/broker to the
  target tenant's. **e2e check:** log two users into the same install from one
  client, `sc remote switch` between their suffix remotes, and a token-backed
  command (`sc route list`, `sc project create`) must act as the CURRENT
  remote's tenant — no 403 `user <other> is not authorized`, no re-login.
  (Logins predating the per-remote maps fall back to last-login-wins.)
- **PASS:** with a machine created in only one install,
  `VERBOSE=1 sc incus ls` under each remote prints
  `INCUS_PROJECT=<that-install's-prefix>-<tenant>-default` and lists only that
  install's machines (the other install's view is empty — no cross-install
  bleed). `sc create`/`sc connect`/`sc delete` land in the install the current
  remote belongs to, and **`sc list` / `sc project list` / `sc status` show that
  same install** — a machine visible to `sc incus ls` but missing from `sc list`
  under the same remote is the name-only-match regression (see appendix). Each login installed its own resolver zone
  (`/etc/resolver/tcA`, `/etc/resolver/tcB` on darwin) pointing at its own
  tenant's CoreDNS, and each tenant got a /24 from its own install's pool.

**Tenant DNS Suffix e2e scenarios (`sc login --dns-suffix=…`).** The suffix is
chosen at first login, is **immutable** per tenant per install
(`TestPlanCreateV2DNSSuffix`), and the existing-suffix lookup is
prefix-scoped so the same user on two installs can (and should) use two
different suffixes (`ProvisionReuseInputs` tests). It can be supplied two ways
(ADR-0020): the **DNS suffix field on the browser device-approval page**, or the
`--dns-suffix` CLI flag; when both are present the **CLI flag wins**
(`effectiveDNSSuffix`, `TestEffectiveDNSSuffixPrecedence`). Run all three:

0. **Browser-chosen suffix.** On a fresh tenant, run `sc login https://<host-a>`
   with NO `--dns-suffix`, type a suffix (e.g. `tcweb`) into the DNS-suffix field
   on the device-approval page, approve, then `sc create dev`. **PASS:** the
   tenant is provisioned with suffix `tcweb` (remote `tcweb-default`,
   `/etc/resolver/tcweb`), exactly as if `--dns-suffix=tcweb` had been passed.

1. **Fresh suffix.** `sc login https://<host-a> --dns-suffix=tcA` on a fresh
   tenant, then `sc create dev`. **PASS:** the login installs
   `/etc/resolver/tcA` (darwin; `resolvectl` domain on linux) pointing at the
   tenant's CoreDNS; `dev.default.tcA` resolves to the machine's tenant IP from
   the client (`dscacheutil -q host -a name dev.default.tcA` / `getent hosts`),
   and `sc connect dev` works by name.
2. **Persistence + immutability.** Re-run `sc login https://<host-a>` with NO
   `--dns-suffix`. **PASS:** the suffix stays `tcA` (summary + resolver
   unchanged). Then `sc login https://<host-a> --dns-suffix=other` must fail
   fast with `the Tenant DNS Suffix is immutable: … already uses "tcA"` — no
   half-provisioned state, and the tcA zone keeps resolving.
3. **Two installs, one client, two suffixes.** With install A (`tcA`) and
   install B on the same Incus daemon: `sc login https://<host-b>
   --dns-suffix=tcB`. Suffixes MUST be distinct across installs — the client
   resolver path is per-suffix (`/etc/resolver/<suffix>`), so a shared suffix
   would clobber the other install's resolver. **PASS:** both resolver files
   coexist, each pointing at its own tenant's CoreDNS address (from its own
   install's CIDR pool); names in BOTH zones resolve simultaneously without
   switching remotes (DNS is per-suffix, not per-current-remote); cross-zone
   lookups fail both ways (`dev.default.tcA` absent from tcB's zone and vice
   versa). Asking a sidecar's CoreDNS for a name in the *other* install's suffix
   answers **REFUSED**, not NXDOMAIN (it is not authoritative for that zone) —
   verified on `majestix` 2026-07-09. NXDOMAIN is what you get for an absent
   name *within* a zone the server does own (e.g. `api.castle`, a short alias
   outside the default project).

**Suffix-as-remote-name + cross-install addressing (ADR-0020).** The Tenant DNS
Suffix is now also the **stem of the incus remote name** and a per-install
**uniqueness key**:

4. **Suffix uniqueness is enforced per install.** After a tenant claims a suffix
   on install A, a *second* tenant logging into the same install with the same
   `--dns-suffix` must be **rejected before provisioning** with
   `DNS suffix "<x>" is already claimed on this install` (the claim is reserved in
   the auth DB's `dns_suffix_claims` table before `V2Create`). **PASS:** the second
   tenant is not provisioned; the first tenant's claim row is intact. *(Validated
   live on `majestix` 2026-07-15: `sctest` claimed `sctest`; `sctest2` rejected in
   15 ms.)*
5. **Remote is named `<suffix>-<project>`.** After `sc login … --dns-suffix=tcA`,
   the enrolled remote is `tcA-default` (not `sc-<authhost>`); a per-project remote
   for project `web` is `tcA-web`. **PASS:** `incus remote list` shows the
   suffix-stemmed names.
6. **Cross-install connect.** `sc connect tcB:default:dev` from a client whose
   current install is A switches to install B's `tcB-default` remote and connects;
   naming an install/project with no local remote errors with enroll guidance
   (connect never auto-provisions). *(Built; validate against a two-install client
   — `majestix` has installs A+B.)*
7. **Lazy migration.** An existing tenant's next `sc login` renames its legacy
   remotes (`<tenant>-<project>`, `sc-<authhost>`) to `<suffix>-<project>`, scoped
   to that install's endpoint. **PASS:** old names are gone, new names present, and
   a same-named tenant on another install is untouched. *(Built; validate against a
   client holding legacy remotes.)*

**First-login initial project name (`sc login --default-project=…`, issue #93).**
At first login the user may name their one project instead of the hardcoded
`default`; the chosen name **replaces** `default` — it is the tenant's project,
not an extra one. It is supplied two ways: the **Initial project field on the
browser device-approval page** or the `--default-project` (alias
`--initial-project`) CLI flag; CLI wins (`effectiveInitialProject`,
`TestEffectiveInitialProjectPrecedence`). Unlike the suffix it is **not
immutable** — blank ⇒ `default`, re-login reuses the stored name. Needs **live
e2e on `home`** (DNS short-alias + tenant networking can't be fully unit-tested):

8. **Named initial project.** On a fresh tenant, `sc login https://<host-a>
   --dns-suffix=tcA --default-project=web`, then `sc create dev`. **PASS:** the
   enrolled remote is `tcA-web` (not `tcA-default`); the Incus project is
   `sc2-<tenant>-web`; `sc list` shows the project as `web`; the canonical name
   `dev.web.tcA` resolves to the machine's tenant IP AND the short alias
   `dev.tcA` resolves to the same IP (the short alias follows the renamed
   project, `TestRenderTenantShortNameFollowsRenamedDefaultProject`); `sc connect
   dev` works.
9. **Persistence, no duplicate.** Re-run `sc login https://<host-a>` with NO
   `--default-project`. **PASS:** the project stays `web` (summary + remote
   unchanged); crucially NO second `sc2-<tenant>-default` project is created and
   the remote is not re-pointed (`ProvisionReuseInputs` returns the stored `web`,
   `TestProvisionReuseInputsReturnsStoredDefaultProject`). A blank browser field
   on the same tenant likewise keeps `web`.

**Device-approval page adapts to the tenant.** The browser device-approval page
(`GET /device`) shows the DNS-suffix and initial-project **inputs only on first
login**; once the tenant exists it renders the immutable suffix and existing
projects **read-only** (`deviceApproveForm` looks the tenant up via
`findPersonalTenant`; `TestDeviceFormShowsInputsForFirstLogin`,
`TestDeviceFormHidesInputsForExistingTenant`). Live check on `home`:

13. **Fresh tenant shows inputs; re-login shows state.** On a fresh tenant, open
    the device-approval URL — **PASS:** the page has editable *DNS suffix* and
    *Initial project* fields. Approve, provision, then start a second
    `sc login` and open the approval page again — **PASS:** the fields are gone;
    the page instead shows the tenant's suffix (e.g. `castle`) and its projects
    (e.g. `default`, `web`) as read-only text, and approving still works with a
    single click (blank submit reuses the stored suffix/project, no duplicate).

**Current project stored on login + `sc info`.** Login writes the tenant's
project into `~/.config/sandcastle/config.yml` (`project:`) so bare machine
references resolve without `--project` — the fix for `project "default" not
found in tenant … (projects: <name>)` on a tenant whose one project isn't named
`default` (`applyLoginProjectDefault`, `saveProjectDefault`;
`TestLoginStoresSingleProject`, `TestLoginMultipleProjectsNonInteractiveDefaults`,
`TestLoginMultipleProjectsInteractivePrompt`, `TestLoginKeepsExistingValidProject`).
Unit-tested, but the connect resolution deserves a live pass on `home`:

10. **Bare connect resolves after login.** On the `--default-project=web` tenant
    from scenario 8, immediately after login run `sc config show`. **PASS:**
    `file.project: "web"` (login stored it; no manual `sc config set project`).
    Then `sc create dev` and `sc c dev` (no `project:` prefix, no `--project`)
    **PASS:** connects — no `project "default" not found` error.
11. **`sc info` shows context + projects.** Run `sc info`. **PASS:** prints
    `Tenant`, `Project` (`web`), `Remote`, and `Auth`, then `Projects in <tenant>:`
    listing the tenant's projects with the current one marked `*`. With the
    tenant unreachable it still prints the local config plus a
    `showing local config only` note and exits 0. `sc info --json` emits the same
    fields as JSON.
11b. **An unreachable remote says so, fast.** With the remote's Incus endpoint
    unreachable (drop the tailnet path to it, or point the remote at a blackholed
    address), run any tenant-scoped command — `sc incus ls`, `sc ls`, `sc c dev`.
    **PASS:** each fails within ~5s with
    `connect to Incus remote "<name>": <host>:8443 is not reachable within 5s …`,
    naming the remote and the address it dialled. **FAIL:** a ~20s silent block,
    or the old misreport `Sandcastle tenant <name> not found` — which is a claim
    about the tenant that the CLI never actually got an answer to. The probe
    budget is `SANDCASTLE_CONNECT_TIMEOUT` (default `5s`, `0` disables it).
12. **Multi-project selection.** Add a second project (`sc project create api`),
    then re-login. **PASS:** because the configured `project:` (`web`) is still
    valid, login keeps it and prints `Current project: "web".` (no prompt). Clear
    it (`sc config unset project`) and re-login on a TTY: login **prompts** for
    the default; a non-interactive login instead defaults to the tenant's current
    project and prints a `Change with: sc project switch <name>` note.
12b. **Re-login grants every existing project — new client.** With a multi-
    project tenant (≥2 projects), log in from a machine that has never enrolled
    (fresh client certificate). **PASS:** `sc project ls` on the new machine
    lists ALL the tenant's projects, same as an established client — the
    enrollment token (and the shared-certificate union for an existing cert) is
    scoped to every existing app project, default first
    (`PlanCreateV2.RestrictedProjects`, `ProvisionReuse.Projects`;
    `TestPlanCreateV2RestrictedProjectsUnionExisting`,
    `TestProvisionReuseInputsReturnsExistingProjects`). **FAIL:** the new
    client sees only the default project (the pre-fix behaviour: the token was
    scoped to the default project alone, and only certificates that lived
    through each `sc project create` had been extended project-by-project).
12c. **One pending enrollment token per login (#133).** Log in a new tenant
    without `--tailscale-auth-key`, and let the CLI wait at `Waiting for the
    sidecar to join the tailnet...` for a minute (it polls with
    `awaiting_tailnet` every 5 s). On the Incus host, `incus config trust
    list-tokens` **PASS:** shows exactly one token named
    `sandcastle-<prefix>-<tenant>` for this login, not one per poll. Finish the
    join; the login enrolls with that token and the list no longer shows it.
    Start a second login and abandon it after approval (Ctrl-C): once the
    login has expired (10 min after it started) and gone unpolled for
    `deviceTokenReapGrace` (15 min), the Auth App removes its token at its next
    one-minute pass (log line `auth-app device token reap: removed 1 unused
    enrollment token(s)`). Two logins of one tenant at the same time each get
    their own token and both enroll. Only tokens the Auth App recorded in
    `device_logins.token_operation` are ever removed, never `sc-adm` tokens.
    Go tests: `TestAwaitingTailnetPollsLeaveOnePendingToken`,
    `TestUnusedDeviceTokenIsRemovedAfterTheLoginEnds`,
    `TestParallelLoginsOfOneTenantBothEnroll`,
    `TestEnsureTokenReusesAPendingMatchingToken`. Not yet part of a live run.
13. **`sc project switch`.** With ≥2 projects, `sc project switch api` **PASS:**
    prints `Switched to project "api"` and the absolute `.sandcastle.yml` path,
    `sc config show` shows resolved `project: "api"`, and `sc project list`
    reports the same file and marks `* api`. `sc project switch ghost`
    **PASS:** errors `project ghost not found in tenant … (projects: …)` unless
    `--local-only` is passed (`newProjectSwitchCommand`;
    `TestProjectSwitchSetsCurrentProject`, `TestProjectSwitchRejectsUnknownProject`,
    `TestProjectListMarksCurrent`).

**Idempotent login skips the browser — cross-install.** Before opening the web,
`sc login <host>` reuses a still-valid saved login: token accepted + enrolled
remote responds + tailnet routing healthy. It resolves the token/remote for the
*requested* host from the `installs`/`auth_tokens` maps (not just the active
install), so it works even when another install is active — and switches to it
(`tryExistingLogin`, `enrolledRemoteForAuthHostname`, `adoptExistingInstall`;
`TestLoginSwitchesToExistingInstallWithoutBrowser`). Live check on this Mac (has
both `big` and `home` enrolled):

14. **Skip web + switch.** With `big` active, `sc login https://home.thieso2.dev`
    **PASS:** no browser opens; prints `Already logged in at https://home.thieso2.dev`
    (+ `Switched active install to …` when the prior install differed), the
    routing check passes, and `sc config show` now shows the home auth hostname,
    remote, and broker (self-healed). `--force` still runs a full device flow.

**One incus remote per install (ADR-0021).** The enrolled remote is named
`<suffix>` (not `<suffix>-<project>`); the project is an orthogonal pin.
`sc project switch` now selects the project locally; it leaves the raw Incus
pin unchanged (directory selection supersedes ADR-0021's switch write-through).
Login still collapses per-project remotes for the same install.

15. **Directory selection and isolated checkouts.** In checkout A, run
    `sc project switch h2`. **PASS:** it creates `.sandcastle.yml` with remote and
    project, prints its absolute path, and `sc incus ls` lists `h2`. Record the
    global Sandcastle and Incus config bytes before switching; **PASS:** unchanged
    afterward. Raw `incus` retains its existing project pin.
    In A's nested `src` directory, switch project again; **PASS:** updates A's
    file, creates no child file, and both list commands report A's path.
    Switch to another remote, select a project there, then switch back and forth;
    **PASS:** each remote's local project choice is restored and token-backed
    commands use that remote's tenant credentials. No credentials appear locally.
    In independent checkout B, **PASS:** A's selection has no effect; without a
    file B uses global fallback and says so. Its first switch creates B's file.
    Put an independent `.sandcastle.yml` in A/src; **PASS:** only that file is read.
    Export `SANDCASTLE_REMOTE`/`SANDCASTLE_PROJECT`; **PASS:** overrides win without
    changing files. Invalid YAML or missing required fields in the nearest file
    must fail with its path instead of using a parent/global fallback.
    `sc project list --json` **PASS:** valid JSON with `config_path`.
    With a `.sandcastle.yml` (or an old `.sandcastle` file) that selects a remote
    with no stored CLI Auth Token, `sc tenant list` **PASS:** fails naming that
    remote and the file's path, and says to log in to it, `sc remote switch`, or
    remove the file; with no selection file, with `SANDCASTLE_REMOTE` set, or for
    `sc ls /<install>` of another remote, it
    says `CLI Auth Token is required; run sc login` as before (#299,
    `TestMissingAuthToken*`).
    Regression coverage: `TestDirectorySwitchesAreIsolatedAndRememberProjects`,
    `TestDirectorySelectionWalkAndWrite`, `TestDirectorySelectionInvalidFileStopsLookup`.

Keep CIDR pools distinct across installs sharing a tailnet. Robustness fixes the
from-scratch run surfaced (all in `internal/incusx` + the auth-app): tolerate
the spurious "already running" on a cached-image create; wait for RUNNING
before configuring an appliance/sidecar; start an existing STOPPED sidecar on
re-provision; and — the big one for flaky edges — **provision on a detached
context** so a Cloudflare-tunnel poll timeout can't cancel tenant bring-up
mid-flight.

### Run logging — `logs/<machine-name>.log` (required)

Every install/test run keeps a **verbatim transcript per machine**: each command
that runs on a VM, followed by that command's full output, appended to
`logs/<machine-name>.log` (e.g. `logs/e2eserver.log`, `logs/e2eclient.log`) in
the run's working directory. Drive every remote command through this wrapper —
no untracked side-channel commands:

```bash
mkdir -p logs
# run <machine-name> <ssh-target> <command…> — echoes the command, appends
# command + combined output to logs/<machine-name>.log, and prints it live.
run() {
  local m="$1" t="$2"; shift 2
  { printf '\n$ %s\n' "$*"; ssh "$t" "$@" 2>&1; } | tee -a "logs/$m.log"
}
run e2eserver server sudo sc-adm install-incus            # example
```

**PASS:** after the run, `logs/` contains one log per machine, and every
command from the protocol below appears in the right log with its output —
the logs alone must be enough to replay or debug the run.

### VM 1 — the server

```bash
# from the workstation: the fat binary, then the four names
scp bin/linux-amd64/sandcastle server:/tmp/
ssh server 'sudo install -m0755 /tmp/sandcastle /usr/local/bin/sandcastle &&
  for n in sc sc-adm sandcastle-admin; do sudo ln -sf sandcastle /usr/local/bin/$n; done'

ssh server
sudo sc-adm install-incus                       # Zabbly repo + incus + minimal init
incus config set core.https_address=:8443
sc-adm install \
  --auth-hostname  "$E2E_HOSTNAME" \
  --simulate-github-token "$SIMULATE_TOKEN" \   # ALWAYS — unattended runs; coexists with real --github-* creds
  --admin-github-users thieso2 \
  --ingress cloudflare --cloudflare-api-token "$CLOUDFLARE_API_TOKEN" \
  --cidr-pool 10.254.0.0/16                     # clear of every other deployment on the tailnet
```

**PASS:** `systemctl is-active` reports `active` for `sandcastle-auth-app`,
`caddy`, `cloudflared` (in `sc2-auth-app`) and `sandcastle-broker` (in
`sc2-broker`); tunnel **Healthy**; `curl https://$E2E_HOSTNAME/healthz` → 200.

### VM 2 — the client (all client functionality)

```bash
# install: binary (as above) + the two client prerequisites
apt-get install -y incus-client                                  # sc login shells out to incus
curl -fsSL https://tailscale.com/install.sh | sh
tailscale up --auth-key "$TAILSCALE_AUTH_KEY" --accept-routes    # client must be a tailnet node

# 1. login — provisions the tenant, exercises --dns-suffix
sc login "https://$E2E_HOSTNAME" --simulate-token "$SIMULATE_TOKEN" --as e2edns \
  --tailscale-auth-key "$TAILSCALE_AUTH_KEY" --dns-suffix castle
#    approve the sidecar's advertised /24 (Tailscale admin console, API, or a
#    tag:sandcastle autoApprover)
# PASS: all four routing checks ✓; the tenant's stored suffix is the chosen one
#       (server: incus project get sc2-<tenant> user.sandcastle.v2.suffix)
cd ~ && sc ls && sc-adm public-dns-zone list
# PASS: both work from $HOME. The login's DNS setup leaves the directory ~/.sandcastle/ (dns.yaml); the
#       Directory Config is `.sandcastle.yml` (before 2026-11-26 it was `.sandcastle`, and every command under
#       $HOME failed with "read ~/.sandcastle: is a directory"). `cd ~ && sc project switch default` writes
#       ~/.sandcastle.yml beside the ~/.sandcastle/ directory; an old `.sandcastle` FILE elsewhere is still
#       read, and the next switch moves it to `.sandcastle.yml`.

# 2. projects + machines (flagless broker path, project-scoped refs)
sc create web --detach                       # default project
sc project create backend                    # NO flags: broker URL + cert from the login
sc create backend:api --detach
sc create backend:web --detach               # SAME machine name as default:web
sc ls -a -l                                  # FQDN column shows canonical names (plain `sc ls` prints names only, ADR-0030)
# PASS: EVERY machine created above appears in `sc list` immediately (list is
#       scoped to the current remote's install — a same-named tenant of another
#       install on the same daemon must never shadow this one)
# PASS: the IP column shows each machine's TENANT BRIDGE address (inside the
#       tenant CIDR) and is STABLE across repeated runs. On a machine running
#       Docker, `172.17.0.1` (docker0) must never appear: the address is picked
#       from the instance's Incus NIC devices, not from whichever interface Go's
#       map iteration surfaced first. Run `sc list` ~10x and diff the IP column.
# PASS: `backend:web` starts cleanly even though `default:web` already exists —
#       both projects share the tenant bridge, and the bridge carries
#       dns.mode=none so Incus does NOT reject the second `web` with
#       "Instance DNS name \"web\" already used on network". Their FQDNs stay
#       distinct: web.default.castle vs web.backend.castle.

# 2b. shared /workspace across the project (CT ↔ VM), and opt-in shared $HOME
sc create vm1 --vm --detach                  # a VM next to the CTs in default
#    wait for both to be RUNNING (sc list), then:
# NB: `sc incus exec` runs as ROOT inside the machine, so $USER expands to "root"
# and /home/root does not exist. Use the login user's home explicitly (default: sc).
# NB: `sc c <machine> -- sh -c '<script>'` works (fixed in #53 — `remoteCommandLine`
# shell-quotes argv before it reaches ssh). A LONE argument still passes through raw
# as a shell snippet, so `sc c web -- 'ls -l /tmp'` is also correct. The steps below
# use `sc incus exec` because they need ROOT, not because `sc c` cannot run them.
sc incus exec web -- sh -c 'echo from-ct > /workspace/marker'
sc incus exec vm1 -- sh -c 'cat /workspace/marker'   # → from-ct
sc incus exec vm1 -- sh -c 'echo from-vm >> /workspace/marker'
sc incus exec web -- cat /workspace/marker   # → from-ct then from-vm
# PASS: the VM reads what the CT wrote on /workspace and vice-versa (one shared
#       workspace volume per project, security.shifted); the login user can
#       write /workspace. /home is NOT shared here: web and vm1 were created
#       without --home-share, so each has its own machine-local /home.

# 2b'. `sc incus exec` output arrives whole (issue #250). Piped, the exec runs natively
# in sc; the incus CLI used to cut a large stdout to its first ~12-150 KB about one
# run in three over a link with latency, and still exit 0.
for m in web vm1; do
  for i in $(seq 10); do sc incus exec $m -- head -c 2000000 /dev/zero </dev/null | wc -c; done | sort | uniq -c
  sc incus exec $m -- sh -c 'head -c 500000 /dev/zero >&2' 2>&1 >/dev/null | wc -c
  sc incus exec $m -- sh -c 'exit 3'; echo "rc=$?"
done
# PASS: every count is 2000000 (10 of 10) and the stderr count is 500000, for the CT and
#       the VM; `exit 3` prints `exit status 3` and rc=1. A cut stream fails with
#       `incus exec: stdout stream from <m> ended early, output is incomplete`, never
#       a short count and exit 0.

# 2c. --home-share: the opt-in shared /home (homeshare profile)
sc create hs1 --home-share --detach
sc create hs2 --home-share --vm --detach
#    wait for both, then:
sc incus exec hs1 -- sh -c 'echo home-ct > /home/sc/hmarker'
sc incus exec hs2 -- sh -c 'cat /home/sc/hmarker'          # → home-ct
sc incus exec web  -- sh -c 'cat /home/sc/hmarker'          # PASS: No such file
sc incus profile show homeshare                             # only a `home` disk device
# PASS: hs1/hs2 list profiles `default,homeshare` (`sc incus config show hs1`)
#       and share one /home across CT + VM; `web` (default only) does not see it.
#       `sc c <new-machine> --home-share` does the same when connect creates it.

# 2d. cache-backed `sc ls` (event-bus resource cache, admin-server config toggle)
# The admin server's Incus resource cache is on by default (opt-out toggle —
# see the auth-app admin docs for the env var). Right after `auth-app serve`
# starts, the cache has not finished its initial sync yet.
sc ls -a                                     # PASS: identical machine list/columns
#       to a pre-cache `sc ls -a`, whether or not the cache is ready — the
#       fallback (still-syncing cache, dropped event-bus connection, or the
#       toggle explicitly disabled) is silent, with no error and no visible
#       difference in output. Run with VERBOSE=1 to see which path was used:
VERBOSE=1 sc ls -a 2>&1 | grep -i 'cache-backed\|incus api'
# PASS (cache not ready / toggle off): a "[verbose] incus api: sc ls
#       cache-backed endpoint unavailable (…), falling back to live
#       per-project query" line, followed by the same "[verbose] incus api:
#       GetInstancesFull project=… " trace as before this wish, one call per
#       project.
# PASS (cache ready): no live per-project GetInstancesFull calls at all —
#       `sc ls -a` returns near-instantly instead of the multi-second
#       sequential pattern a many-project tenant showed before this wish.
sc ls -a --networks --storage-pools --storage-volumes --profiles --images
# PASS (cache ready): additional NETWORKS / STORAGE POOLS / STORAGE VOLUMES /
#       PROFILES / IMAGES sections appear, scoped to the same tenant/project
#       filters as the machine table.
# PASS (cache not ready, or toggle off): the same flags are silent no-ops —
#       output is machines-only, exactly like plain `sc ls -a` before this
#       wish; the extra resource types only ever come from the cache path.
# NOTE: `sc-adm list` / `sc admin list` are explicitly out of scope for this
#       cache — they keep querying Incus live, unaffected by the toggle.

# 2d-ii. cache-first `sc connect` (same resource cache, plus a keyscan)
# On the happy path — the machine is cached as running with an address, and
# ~/.ssh/known_hosts already pins the host key its sshd presents — `sc c`
# resolves everything from ONE auth-app request plus ONE ssh-keyscan against
# the machine, instead of the ~10 sequential live Incus API calls of the full
# dial (project probe, profile read, instance/state reads, cloud-init gate,
# three host-key fetches).
VERBOSE=1 sc c <project>:<machine> -- true 2>&1 | grep 'connect cache'
# PASS (hit): a "[verbose] connect cache: hit — <project>/<machine> at <ip>
#       (skipping live Incus resolution)" line, NO "[verbose] incus api:" trace
#       lines, ssh opens with StrictHostKeyChecking=yes, and the session is
#       noticeably faster than the live path.
# PASS (miss): a "[verbose] connect cache: falling back to live resolution
#       (<reason>)" line and the live trace. Misses are anything short of
#       certainty: first connect to a machine (no pinned host key yet),
#       machine stopped or absent (connect must create/start it), bare
#       machines, globbed/dotted/remote-prefixed references, cache
#       unreachable, login token rejected, or the host key on port 22
#       disagreeing with known_hosts (a REBUILT machine must take the live
#       path so its key gets re-read authoritatively and repaired — the cache
#       path must never pin around a changed identity).
# Client-side kill switch: SANDCASTLE_CONNECT_CACHE=0 forces the live path.
# `sc fix` always resolves live — it exists to repair, not to be fast.

# 2d-iii. a miss is announced, and the live path is short for a pinned machine
# Every miss prints ONE stderr line without VERBOSE=1.
SANDCASTLE_AUTH_TOKEN=not-a-token sc c <project>:<machine> -- true
# PASS: stderr has exactly one line
#       "sc: slow connect (<auth-host> rejected the stored login token); run: sc login <auth-host>"
#       and the session still opens.
SANDCASTLE_AUTH_TOKEN= sc c <project>:<machine> -- true    # on a user with no stored login
# PASS: stderr has exactly one line
#       "sc: slow connect (no Auth App login is stored for this remote); sc login <auth-host> enables the fast path; SANDCASTLE_CONNECT_CACHE=0 silences this line where no login is possible"
#       and the session still opens. A user with a stored login takes the
#       fast path here and prints no line: run it as a service user, for
#       example `sudo -u kitchen -H sc connect -q <box> -- true` on the
#       Kitchen Machine.
SANDCASTLE_CONNECT_CACHE=0 sc c <project>:<machine> -- true
# PASS: no "sc: slow connect" line (the user turned the cache off).
# Other reasons name what to expect: "did not answer within 2s" (the connect
# budget; SANDCASTLE_LS_CACHE_TIMEOUT overrides it), "no recorded host key
# for <name>; this connect pins it, the next one is fast", "machine <m> is
# not running; it is started first".
#
# With the machine running and its host key already in known_hosts:
SANDCASTLE_CONNECT_CACHE=0 VERBOSE=1 sc c <project>:<machine> -- true
# PASS: a "[verbose] host key: <name> presents the pinned key at <ip>;
#       skipping the cloud-init wait and the authoritative read" line. The
#       trace shows ONE "GET /1.0/instances/<machine>" and one
#       "GET /1.0/profiles/default", NO ".../state" request while the Machine
#       Private Hostname resolves locally, NO ".../files" requests, and NO
#       "known_hosts:" line. ssh opens with StrictHostKeyChecking=yes.
# After removing the machine's line from ~/.ssh/known_hosts (or on a rebuilt
# or just-started machine), the same command takes the full path:
# PASS: one ".../state" request, the cloud-init and host-key ".../files"
#       reads, and "known_hosts: add" lines ONLY for key types
#       `ssh-keyscan <ip>` reports. Running it again prints no
#       "known_hosts: add" line.
# An unknown or expired CLI token is answered 401 with the body
# "invalid or expired CLI token":
curl -s -o /dev/stderr -w '%{http_code}\n' -H 'Authorization: Bearer nope' "https://<auth-host>/api/resources?tenant=<tenant>"
# PASS: prints "invalid or expired CLI token" and 401.

# The request must ask only for what it will print — a plain `sc ls` that
# ships four unrendered resource types is what pushed a real install's
# response to 79 KB and lost the cache to a timeout. Read the endpoint
# directly (token from ~/.config/sandcastle/config.yml auth_tokens):
curl -s -o /dev/null -w '%{size_download}\n' -H "Authorization: Bearer $TOKEN" \
  "https://<auth-hostname>/api/resources?tenant=<tenant>&include=machines"
curl -s -o /dev/null -w '%{size_download}\n' -H "Authorization: Bearer $TOKEN" \
  "https://<auth-hostname>/api/resources?tenant=<tenant>"
# PASS: include=machines returns a body with a "machines" array and no
#       networks/storagePools/storageVolumes/profiles/images keys, and is
#       substantially smaller than the no-include= request (which still
#       returns every kind — that back-compat is what keeps an older `sc ls`
#       working against a current appliance).
# PASS: an unknown kind is ignored, not rejected —
#       include=machines,quantum-widgets still answers 200 with machines.
# PASS: `sc ls --storage-pools` shows STORAGE POOL/DRIVER/STATUS and
#       `sc ls --profiles` shows PROJECT/PROFILE/USED BY — the trims that
#       drop pool used_by and profile config/devices from the wire must not
#       cost a rendered column.
SANDCASTLE_LS_CACHE_TIMEOUT=10s VERBOSE=1 sc ls -a
# PASS: the cache budget is overridable — useful on a tunnelled Auth
#       Hostname where a cold TLS handshake alone can cost seconds. A junk
#       or non-positive value is ignored and the 5s default applies.

# 2e. a fresh machine's IP must appear immediately (cache miss on a blank
# address). Nothing on the Incus event bus fires when a guest picks up its
# DHCP lease, so the cache keeps the empty address it read at
# instance-started until some unrelated event touches the same project. A
# cache-backed `sc ls` must never report that blank as fact.
sc create dev                                # in a fresh project
# Capture ONE listing and assert everything from it. Running `sc ls` twice is
# not a valid check here: any lifecycle event landing in between re-reads that
# project, so a second run can be a cache hit that hides what the first did.
VERBOSE=1 sc ls > /tmp/first-ls.txt 2>&1     # IMMEDIATELY, no sleep
cat /tmp/first-ls.txt
sc-adm incus list <remote>: --project <prefix>-<tenant>-<project> -c ns4
# PASS: the IP column in /tmp/first-ls.txt shows the machine's tenant address
#       on the FIRST `sc ls` after create — never blank-then-populated-later —
#       and it matches the live `sc-adm incus list` output above.
grep -i 'cache-backed' /tmp/first-ls.txt
# PASS (cache still holds the pre-lease snapshot): that SAME captured run
#       carries a "[verbose] incus api: sc ls cache-backed endpoint
#       unavailable (cached machine <project>/<name> is running with no
#       address), falling back to live per-project query" line — the listing
#       was served live and correct, one per-project GetInstancesFull slower.
#       This is the intended trade: ADR-0023 decision 3 accepts a silently
#       stale cache, and `sc ls` refuses to pass that staleness on when it is
#       detectable in the answer itself.
# PASS: no such line is ALSO fine — it means the cache happened to be current
#       for that project. What must never appear is a blank IP column,
#       whichever path served the listing.
# NOTE: `sc create` polls for the lease itself, bounded by v2MachineIPTimeout
#       (45s container / 90s VM, internal/incusx/machine_create_v2.go), and can
#       still return with an empty PrivateIP on timeout. That is a different
#       failure — a machine that really has no address — and it shows up as a
#       blank IP in the LIVE `sc-adm incus list` output too, which is what
#       distinguishes the two.
# PASS: a STOPPED machine with no address does NOT trigger the fallback —
#       blank there is the truth, and treating it as a miss would bypass the
#       cache for every listing that includes a stopped machine.

# 3. the ADR-0018 DNS battery (sidecar CoreDNS = tenant CIDR .3)
DNS=10.254.0.3
dig +short web.default.castle      @$DNS     # canonical            → machine IP
dig +short web.castle              @$DNS     # default short alias  → same IP
dig +short app1.web.default.castle @$DNS     # wildcard             → same IP
dig +short api.backend.castle      @$DNS     # canonical, 2nd proj  → machine IP
dig +short api.castle              @$DNS     # PASS = NXDOMAIN (no short outside default)
# guest identity + guest resolver (via the server admin socket):
#   incus exec web --project sc2-<tenant>-default -- hostname -f   → web.default.castle
#   incus exec api --project sc2-<tenant>-backend -- getent hosts web.default.castle

# 4. lifecycle + error UX
sc c web -- hostname                         # ensure/start/ssh
sc delete backend:api --yes
sc create nosuch:box        # PASS: "project \"nosuch\" not found in tenant … (projects: …)"
sc delete api:backend --yes # PASS: swapped-reference hint: did you mean "backend:api"?

# 4a. duplicate machine names across projects
# The tenant bridge carries dns.mode=none (see step 2 above), so a second "web"
# in another project starts CLEANLY with its own IP — the old "Instance DNS name
# already used on network" refusal is gone (validated on majestix 2026-07-17;
# both webs RUNNING, distinct FQDNs web.default.castle / web.backend.castle).
# What remains is the REFERENCE ambiguity when a bare name matches two projects.
# A bare name means the CURRENT project first (resolveV2MachineTarget): from
# `default`, `sc start web` is default:web and asks nothing. The question only
# comes from a project that has no `web` of its own:
sc create backend:web       # PASS: created AND running, own IP, FQDN web.backend.castle
sc ls -a -l                 # PASS: both webs listed, both running
sc start web                # PASS: from default, acts on default:web (no question)
sc project create third && sc project switch third
sc start web                # PASS (no tty): "machine \"web\" exists in 2 projects (backend:web, default:web); name the one you mean as project:machine"
                            # PASS (tty): numbered prompt "Which one? [1-2]"
sc project switch default && sc project delete third --yes
sc delete backend:web --yes # PASS: qualified reference deletes without asking
sc delete web               # PASS (tty): confirm names it "default:web", not "web"

# 5. suffix immutability
sc login "https://$E2E_HOSTNAME" --simulate-token "$SIMULATE_TOKEN" --as e2edns \
  --force --dns-suffix other
# PASS: "the Tenant DNS Suffix is immutable: tenant … already uses \"castle\""

# 6. verbose service logging + Activity Log (per-user scoping)
#    a) server VM: every request + work span carries a timestamp and duration.
#       journalctl -u sandcastle-auth-app -n 50 --no-pager
#       journalctl -u sandcastle-broker  -n 50 --no-pager
#       PASS: lines like "… auth-app request POST /api/device/poll status=200 dur=…"
#             and spans "… span provision.personal_tenant dur=… user=<tenant>".
#    b) auth-app /logs UI, signed in as a regular (non-admin) user:
#       PASS: the page shows THIS user's requests/spans with timestamps + durations,
#             and shows NO other user's rows and NO system rows.
#    c) auth-app /logs UI, signed in as a Sandcastle Admin:
#       PASS: the page shows ALL users' rows plus system rows (empty user);
#             the ?q= filter narrows in place; a non-admin cannot reach another
#             user's rows even with ?q=.
```

Registration is event-driven: records appear **within seconds** of
`incus launch`/`sc create` (5-minute reconcile loop as backstop). The admin-plane
counterpart of this protocol is automated in `scripts/e2e-v2.sh` (run it on the
server VM once the stack is up — it refuses to run without the auth-app).

**Teardown:** delete both VMs; remove the tenant sidecar + client devices from
the tailnet; delete the run's Cloudflare tunnel + DNS record.

> Gotcha from the validated run: mid-run binary swaps on the server do NOT
> retro-apply to an already-provisioned tenant — the suffix is immutable, so a
> tenant provisioned before a fix keeps its original suffix. Use a fresh
> `--as <user>` per attempt.

---

## Hermetic harness — a fresh sc2 per run, torn down after 🚧
The real e2e provisions a **throwaway sc2 host** as a VM on `big`, with its **own
nested Incus** and its own sc2 stack (edge + broker + auth-app), and routes a fresh
public hostname to it through the **outer** `sc-edge`. Each run is fully isolated and
leaves nothing behind — no shared appliances, no leftover tenants.

Why it works: **`*.scdev.thieso2.dev` is a public wildcard CNAME to the outer
`sc-edge`.** So a run can claim `<run>.scdev.thieso2.dev`, point the outer sc-edge at
the run's VM, and the whole flow (LE cert, GitHub OAuth, login, machines) happens
against a hostname that resolves publicly and terminates at a **fresh, disposable**
sc2 — a genuine end-to-end path, not a mock.

```bash
RUN=e2e-$(date +%s)                 # unique id per run
HOST=$RUN.scdev.thieso2.dev         # resolves (publicly) to the outer sc-edge

# 1) fresh VM on big with nested virtualization → it becomes its own Incus host
incus launch images:debian/13/cloud big:sc2-$RUN --vm \
  -c security.secureboot=false -c limits.cpu=4 -c limits.memory=8GiB \
  -c security.nesting=true
# wait for cloud-init + agent, capture the VM's bridge IP
for i in $(seq 1 60); do VMIP=$(incus ls big:sc2-$RUN -c4 --format csv 2>/dev/null | grep -oE '10\.[0-9.]+' | head -1); [ -n "$VMIP" ] && break; sleep 3; done

# 2) inside the VM: install Incus + push this fat binary + stand up the sc2 stack.
#    The run's sc2 uses $HOST as its Auth Hostname (so LE + OAuth callback match).
incus exec big:sc2-$RUN -- bash -c 'apt-get update -qq && apt-get install -y -qq incus'
incus file push bin/linux-amd64/sandcastle big:sc2-$RUN/usr/local/bin/sandcastle --mode 0755
#    … init incus, deploy sc-edge/broker/auth-app inside the VM (Phases 1–3 run *in* the VM),
#    with the inner auth app fronted by the inner sc-edge for $HOST.

# 3) route <RUN>.scdev.thieso2.dev → the run's VM via the OUTER sc-edge.
#    SNI passthrough so the VM's inner edge owns the TLS (does its own LE for $HOST):
incus exec big:sc-edge --project infrastructure -- bash -c "
  # add a layer4 SNI-passthrough for $HOST → $VMIP:443, then reload
  systemctl reload caddy"
```

**Teardown (always, even on failure):**
```bash
incus delete -f big:sc2-$RUN                       # removes the whole disposable sc2
incus exec big:sc-edge --project infrastructure -- \
  sed -i "/$HOST/d" /etc/caddy/Caddyfile           # drop the run's route
incus exec big:sc-edge --project infrastructure -- systemctl reload caddy
```

🚧 **To build:** the nested-Incus VM image + an automated inner-stack deploy
(`Phases 1–3` executed *inside* the VM against `$HOST`), and the outer sc-edge
SNI-passthrough entry. Until then, the phases below run against the **persistent**
sc2 on `big` (edge/broker/auth-app + a throwaway `e2etest` tenant) — same flow, but
sharing the long-lived appliances. The hermetic harness makes every run disposable.

> ✅ **Full from-scratch validation incl. routes (2026-07-17, `majestix`, run id
> `74764b9d`):** Phase 0 teardown of a live dual-install stack → two `sc-adm
> install`s (cloudflare tunnels, prefixes `sc2`+`id`, pools 10.61/10.62) → the
> whole client battery (suffix scenarios 1-6/8-11/14-15, machines, DNS incl.
> tailnet-IP + reverse-REFUSED, shared volumes, 7c/7d/7e, 8b incl. the distrust
> window, 8c, 8d), `scripts/e2e-v2.sh` GREEN, multi-install coexistence + the
> new addressing features (`sc remote list/switch`, `castle:`-refs,
> cross-install connect), and **Phase 7f routes**: redeploy-coexistence onto the
> tunnelled login host, `scripts/e2e-route.sh` ALL PASS (hermetic
> `--route-tls internal`), the `sc route` CLI end-to-end, auto-prune self-heal
> (~10 s), and the 501 no-route-ingress precondition. Four defects caught live
> and fixed in the same run (shared-client-keypair `sc project create` 500,
> `sc route delete --yes` ignored, appliance redeploy ETXTBSY, e2e-route.sh
> robustness) — see the appendix rows dated 2026-07-17.

> ✅ **Second full validation (2026-07-04 evening, `testzone-vm1`):** the whole
> protocol re-ran from scratch on another fresh isolated VM — including the new
> **Phase 7c** (`sc c` create/start/SSH lifecycle from the client), the **login
> tailnet precheck** (verified refusing on the tailscale-less host), the
> **layered routing diagnosis** (all ✓ on the client node), and **idempotent
> re-login** (`Already logged in …`). The run caught and fixed three real bugs
> (shared-volume idmap shift breaking VM sshd, enroll not saving local
> defaults, `/api/tenants` blind to v2 tenants) — see the appendix. Deliberate
> deviation: distinct CIDR pools (broker `10.251/16`, auth-app `10.252/16`) so
> the run's tailnet routes can't contend with the live `igel` deployment.

> ✅ **Pattern validated by hand (2026-07-04, `sc2iso-vm2`):** the full protocol was
> executed on a fresh, fully isolated Debian 13 VM — own Incus 7.2 (Zabbly), own
> sc-edge (**Cloudflare-tunnel mode**, `PUBLIC_PORTS=0`, API-created tunnel +
> first-level hostname `sc2iso2-<rand>.thieso2.dev`), own auth-app + broker, a
> nested client CT driving everything. All phases green except 8b (unchanged ⚠️).
> In tunnel mode Cloudflare's edge serves a real LE cert, so the Phase 2/7b issuer
> checks pass verbatim; the inner Caddyfile is plain `http://<host>:8080` vhosts.
> What remains 🚧 is only the *automation* of this setup.

> ⚠️ **The real e2e needs TWO VMs, and BOTH must be genuine tailscale nodes**
> — the runnable protocol is [The two-VM protocol](#the-two-vm-protocol---bare-server-vm--bare-client-vm) above.
> `sc login` now refuses to start the device flow on a machine that is not itself
> a tailnet node (see Phase 9 notes), because in a tailnet **subnet-to-subnet does
> not route**: a machine that is merely *resident* in a subnet some other router
> advertises (e.g. a VM on `big` reached via big's subnet routes) can never reach
> the tenant `/24` behind the sidecar's route — and making such a machine a node
> breaks its old inbound path (asymmetric routing: replies leave via its own
> tailscale0 and get dropped by the caller). So the harness topology is:
> **VM 1 = the sc2 host** (Incus + edge + auth-app + broker; the *sidecar* is its
> tailnet presence) and **VM 2 = the client**, a clean machine whose ONLY sandcastle
> path is its own `tailscale up --accept-routes` membership — not a machine that
> other infrastructure already routes to by subnet.

---

## Phase 0 — Teardown (idempotent reset) ✅
Remove any prior test-tenant server state + local client config so the run starts clean.

> ✅ **v2 tenants now have a product teardown path:**
> `sc-adm tenant delete <tenant> --yes --purge` (scope a prefixed install with
> `SANDCASTLE_INCUS_PROJECT_PREFIX=<prefix>`) deletes the app projects
> (machines, images, shared home/workspace volumes, profiles), the infra
> project (sidecar), and the tenant bridge — the manual loop below remains for
> partial states. Without `--purge` a v2 tenant is refused
> (all-or-nothing). The sidecar's tailnet device is NOT removed (BYO tailnet —
> no server-side API key by design): delete it in the Tailscale admin console
> or use ephemeral keys. **PASS:** after the purge, `incus project list | grep
> <prefix>-<tenant>` and `incus network list | grep <prefix>-<tenant>` are both
> empty, and a same-named tenant of ANOTHER install on the daemon is untouched.
> The purge also sweeps the tenant's **trust entries** (#113): `incus config
> trust list` shows no restricted client cert named
> `sandcastle-[<prefix>-]<tenant>` left with an empty project list — while a
> shared-identity cert under that name that still grants ANOTHER tenant's
> projects survives (one keypair can serve several tenants). *(Validated live
> on `majestix` 2026-07-17: fresh-keypair tenant `trashcan` enrolled, purged —
> entry gone, shared `sandcastle-e2edns` entry untouched.)*

```bash
# server: delete the test tenant's instances + images + custom profiles + projects + bridge.
# NB: v2 projects have their own image store (features.images=true) and a custom
# `sidecar` profile; a project won't delete until BOTH are cleared, so purge them too.
for p in sc2-$TENANT-default sc2-$TENANT; do
  incus list big: --project $p -c n --format csv 2>/dev/null | while read -r n; do
    [ -n "$n" ] && incus delete -f big:$n --project $p 2>/dev/null; done
  incus image list big: --project $p --format csv -c f 2>/dev/null | while read -r fp; do
    [ -n "$fp" ] && incus image delete big:$fp --project $p 2>/dev/null; done
  # shared home/workspace volumes: detach from the profiles FIRST, then delete.
  # `workspace` hangs off `default`, `home` off the opt-in `homeshare` profile.
  incus profile device remove big:default workspace --project $p 2>/dev/null
  incus profile device remove big:homeshare home --project $p 2>/dev/null
  for v in home workspace; do
    incus storage volume delete big:default $v --project $p 2>/dev/null
  done
  incus profile list big: --project $p --format csv -c n 2>/dev/null | while read -r pr; do
    [ -n "$pr" ] && [ "$pr" != "default" ] && incus profile delete big:$pr --project $p 2>/dev/null; done
  incus project delete big:$p 2>/dev/null || true
done
incus network delete big:sc2-$TENANT 2>/dev/null || true
# client: wipe the generated local incus config
rm -rf ~/.config/sandcastle/$TENANT
```
**PASS:** no `sc2-e2etest*` projects remain (`incus project list big: | grep e2etest` is empty).

> ⚠️ Purging a v2 project's image store deletes its **only local copy** of the stock
> base image if that image lives solely inside the tenant project. If a later run
> reports `Image not provided for instance creation`, re-cache it into the shared
> store: `incus image copy images:debian/13 big: --project default` (restores
> fingerprint `d31c34fadc08`, which infra projects share via `features.images=false`).

---

## Phase 1 — Deploy the Auth App appliance ✅
The sc2 web API. No host port (fronted by `sc-edge`). Copies the fat binary in.
Stock image is the default (`--base-image images:debian/13`, pulled on demand — no `--base-image` needed).

> ✅ **Host prep is one command too (2026-07-05):** `sudo sc-adm install-incus`
> installs the latest Incus from the Zabbly stable repo on any Debian-based
> host (repo + apt + `incus admin init --minimal` + incus-admin group),
> idempotently — replaces the hand-rolled Zabbly setup script.

> ✅ **One-command install (2026-07-05).** `sc-adm install` now deploys the
> auth-app AND the broker in one shot with a shared `--cidr-pool` (optional,
> default `10.248.0.0/16` — keep pools distinct across installations sharing a
> tailnet) and a `--prefix` (default `sc`) that scopes the whole installation.
> It **refuses to run when an installation under the same prefix already
> exists** (listing what it found) and warns when the pool overlaps a host
> address. Phases 1+3-broker collapse to:
> ```bash
> sc-adm install --auth-hostname "$PUBIC_URL" \
>   --simulate-github-token "$SIMULATE_TOKEN" --admin-github-users thieso2 \
>   --cidr-pool 10.252.0.0/16
> ```
> `--ingress cloudflare|acme|none` builds the public edge INTO the auth-app
> appliance (caddy + cloudflared inside the same container, proxying
> localhost:9444): `--cloudflare-api-token` creates the tunnel + DNS fully
> automatically (validated live 2026-07-05 — healthz 200 over an
> installer-created tunnel); `--cloudflare-tunnel-token` uses a
> dashboard-created tunnel; `acme` binds host :80/:443 with Let's Encrypt.
> The standalone sc-edge recipe is no longer needed for the auth hostname.
> First-login provisioning must succeed on its **first pass** — a
> `Personal Tenant provisioning failed: write /etc/resolv.conf to sidecar: Not
> Found` message is a regression (the sidecar's `/etc/resolv.conf` is a symlink
> on the stock image; file pushes must clear it first).
> The **interactive `login.tailscale.com` URL is the primary join path**: the
> tenant logs in with no key, `sc login` prints the sidecar's URL and **waits**
> for the join, then finishes enrollment automatically.
> (`--tailscale-auth-key tskey-…` at login is for unattended/CI runs only.)
> The URL is durable: the sidecar keeps its pending `tailscale up` (and the URL)
> across awaiting-tailnet polls and across `sc login` re-runs, re-mints a fresh
> URL if the recorded one is lost or stale, and login re-prints whenever the URL
> changes. **PASS:** with no auth key, `sc login` prints a
> `https://login.tailscale.com/…` URL; Ctrl-C + `sc login --force` prints a URL
> again (same one while the pending join is healthy); awaiting polls cycle in
> seconds, not minutes; opening the URL and approving the route lets the waiting
> login complete enrollment on its next poll. The CLIENT must already be a
> tailnet node for this: without `tailscale up` the tailnet precheck (Phase 9)
> refuses before the device flow, and `--skip-setup` enrolls without waiting and
> prints no URL ("its sidecar is waiting to join your tailnet"); the URL is then
> only in the sidecar's `tailscale status` (server: `incus exec --project
> sc2-<tenant> sidecar -- tailscale status`). The old separate
> `auth-app deploy` + `bootstrap` commands still exist for piecewise installs.

**Simulated GitHub (recommended for e2e — no OAuth app):**
```bash
sc-adm auth-app deploy \
  --auth-hostname "$PUBIC_URL" \
  --simulate-github-token "$SIMULATE_TOKEN" \
  --admin-github-users thieso2 \
  --tailscale-auth-key "$TAILSCALE_AUTH_KEY" \
  --acme-directory https://acme-staging-v02.api.letsencrypt.org/directory
```
> `--acme-directory` (ADR-0027, also on `sc-adm install`) is the ACME directory
> the Auth App orders Machine Certificates from for Public DNS Zone projects
> (Phase 12). e2e ALWAYS deploys with the Let's Encrypt
> **staging** URL so no production budget is spent; the default is production.
> PASS: the appliance's `/etc/sandcastle/auth-app/env` carries
> `SANDCASTLE_AUTH_ACME_DIRECTORY='https://acme-staging-v02.api.letsencrypt.org/directory'`
> and the auth-app journal logs `machine certificates: acme directory
> https://acme-staging-v02.api.letsencrypt.org/directory` at startup. An
> invalid value (not an absolute http(s) URL) is refused by deploy before any
> appliance work.

**Real OAuth app (alternative):**
```bash
sc-adm auth-app deploy \
  --auth-hostname "$PUBIC_URL" \
  --github-client-id "$GH_CLIENT_ID" \
  --github-client-secret "$GH_CLIENT_SECRET" \
  --admin-github-users thieso2
```
> Note (⚠️): running the wrapper against a multi-address remote can mangle the
> address list. Deployed here by hand into `d31c34fadc08` in project
> `infrastructure` as `sc2-auth-app` (systemd unit `sandcastle-auth-app`,
> listening `:9444`). Both paths yield the same appliance.

**PASS:** `incus exec big:sc2-auth-app --project sc2-infra -- systemctl is-active sandcastle-auth-app` → `active`, listening `:9444`.

---

### Phase 1b — Auth App idle load on the Incus host (HANDOFF-incusd-polling) 🚧 not yet run

Read-only check on a running install with tenants and machines. PASS: while
no machine is created or started, `incus monitor <remote>: --type=logging
--format=json` over 90 s shows **fewer than 10** `Handling API request`
entries for `/1.0/instances?…recursion=2` from the auth-app and no periodic
burst of `instance-file-retrieved` events; `incusd` sits below 0.2 cores.
After `sc create`, the machine's record and certificate still converge
within seconds (event-driven), and the 5-minute pass lists the fleet
**once** (one all-projects request, or none when the resource cache is
ready).

## Phase 2 — Front it on `sc-edge` (public HTTPS, LE cert, no client certs) ✅
Add a terminate vhost so `https://sc2.thieso2.dev` reverse-proxies to the auth app.

```bash
AUTH_IP=$(incus exec big:sc2-auth-app --project sc2-infra -- \
  ip -4 -o addr show eth0 | grep -oE '10\.196\.38\.[0-9]+' | head -1)
incus exec big:sc-edge --project infrastructure -- bash -c "
  grep -q '$PUBIC_URL' /etc/caddy/Caddyfile || printf '\n%s {\n    reverse_proxy http://%s:9444\n}\n' '$PUBIC_URL' '$AUTH_IP' >> /etc/caddy/Caddyfile
  caddy validate --config /etc/caddy/Caddyfile && systemctl reload caddy"
```
**PASS (all ✅ validated):**
```bash
curl -s --resolve $PUBIC_URL:443:65.21.132.31 https://$PUBIC_URL/healthz -o /dev/null -w '%{http_code}\n'   # 200
# simulated mode: a valid token mints a session (200); a wrong token → 403; unset → 404 (route unregistered)
curl -s --resolve $PUBIC_URL:443:65.21.132.31 -o /dev/null -w '%{http_code}\n' \
  "https://$PUBIC_URL/oauth/github/simulate?token=$SIMULATE_TOKEN&username=thieso2"   # 200
# real-OAuth mode instead: /login/github → 302 to github.com; callback lands at /oauth/github/callback
echo | openssl s_client -servername $PUBIC_URL -connect 65.21.132.31:443 2>/dev/null | openssl x509 -noout -issuer   # issuer=… Let's Encrypt
```

---

## Phase 3 — Provision the tenant (v2, stock Debian sidecar) ✅
Runs inside the broker appliance (has the host socket). Installs CoreDNS (binary) +
Tailscale (apt) on a **stock** Debian sidecar — no `sandcastle/base`. `TAILSCALE_AUTH_KEY`
answers the tailnet question; `--ssh-key` bakes the key into the default-project profile.

```bash
# ensure the broker runs the current fat binary
incus exec big:sc2-broker --project sc2-broker -- systemctl stop sandcastle-broker
incus file push bin/linux-amd64/sandcastle big:sc2-broker/usr/local/bin/sandcastle-admin --project sc2-broker --mode 0755
incus exec big:sc2-broker --project sc2-broker -- systemctl start sandcastle-broker

# create the tenant; capture the enrollment token
OUT=$(incus exec big:sc2-broker --project sc2-broker -- \
  /usr/local/bin/sandcastle-admin tenant create $TENANT \
  --sidecar-image $IMAGE --ssh-key "$SSHKEY" --tailscale-authkey "$TAILSCALE_AUTH_KEY")
TOKEN=$(echo "$OUT" | grep -oE 'token=[A-Za-z0-9+/=]+' | head -1 | cut -d= -f2-)
echo "token len: ${#TOKEN}"
```
**PASS:**
- Projects `sc2-e2etest` (infra) + `sc2-e2etest-default` created; bridge `sc2-e2etest` = `10.249.0.0/24`; sidecar `sc2-e2etest` at `10.249.0.3`. ✅
- CoreDNS: `incus exec big:sc2-e2etest --project sc2-e2etest -- /usr/local/bin/coredns -version` → `CoreDNS-1.14.3`, service `active`. ✅
- `$TOKEN` non-empty (~640 chars). ✅
- ⚠️ **Tailscale readiness race:** the automated `tailscale up` during create can land before `tailscaled` is ready → sidecar shows `Logged out`. Manual `tailscale up --auth-key=$TAILSCALE_AUTH_KEY --advertise-routes=10.249.0.0/24` **succeeds** (joins as `sc2-e2etest`). **Fix pending:** add a `tailscaled` readiness wait/retry in `v2TailscaleUp`.
- **`sc tailscale` repair (#370, operator):** with the admin remote, `sc --remote <admin-remote> tailscale status $TENANT` reports `Running`, the sidecar's tailnet IP and the advertised `/24`; `sc --remote <admin-remote> tailscale up $TENANT --auth-key "$TAILSCALE_AUTH_KEY"` succeeds on an already-joined sidecar (no "mention all non-default flags" refusal) and leaves its tailnet hostname, `--accept-dns=false`, `tag:sandcastle` and the accept-routes value of the tenant's tailnet egress unchanged (`incus exec --project sc2-$TENANT sidecar -- tailscale debug prefs`). With a tenant's restricted remote, each of `up`/`status`/`down` fails and says operator (admin Incus) access is needed. Unit-covered (`TestPlansTargetTheSidecarInTheInfraProject`, `TestPlanUpPassesTheConvergeSettings`); the live run needs a person.

---

## Phase 4 — Client enrollment: local incus config from scratch ✅
Wipe the local config and regenerate it from the token.

```bash
rm -rf ~/.config/sandcastle/$TENANT
./bin/sc enroll $TENANT --token "$TOKEN"       # NB: add --incus-endpoint https://<host>:8443 when the Incus host is not big
DIR=~/.config/sandcastle/$TENANT/incus
ls "$DIR"                                   # client.crt client.key config.yml servercerts/
INCUS_CONF="$DIR" incus remote list | grep $TENANT
```
**PASS (✅ validated):** `$DIR` recreated with `client.crt`/`client.key`/`config.yml`; two cert-pinned remotes — `e2etest` (base) and `e2etest-default` (project).

**PASS (restricted-cert scope):** the tenant's restricted user certificate reaches
**exactly** the infra project (`sc2-$TENANT`) plus `sc2-$TENANT-default` and no
other project — `sc-adm tenant grant $TENANT <user>` grants precisely that pair
(verify with `sc-adm tenant users $TENANT`). Any other Incus project on the daemon
(another install's, or a second app project the user was never granted) is denied
over this cert.

---

## Phase 5 — `incus remote switch <project>` works ✅
```bash
export INCUS_CONF=~/.config/sandcastle/$TENANT/incus
incus remote switch $TENANT-default
incus list                                  # empty table (no machines yet), no auth error
export INCUS_CONF=~/.config/incus-admin
```
**PASS (✅ validated):** switch succeeds; `incus list` returns cleanly over the cert-pinned remote.

---

## Phase 6 — Default-project profile: SSH key + user + cloud-init ✅
```bash
incus profile show big:default --project sc2-$TENANT-default
```
**PASS (✅ validated):** `cloud-init.user-data` contains the login user with
`shell: /bin/bash` and `ssh_authorized_keys: [ <your keys> ]`, installs
`openssh-server` only, and `runcmd: [systemctl, enable, --now, ssh]`;
devices include the shared **`workspace`** (→ `/workspace`), **`sc-platform`**
(→ `/.sc/platform`, `readonly: "true"`) and **`sc-local`** (→ `/.sc/local`)
volumes — and **no `home` device**: the shared `/home` moved to the separate
opt-in profile. `incus profile show big:homeshare --project sc2-$TENANT-default`
carries exactly one device, `home` (→ `/home`), attached only to machines
created with `--home-share`.

> **`/.sc` shared-scripts volume (ADR-0022, spec #127).** Machines carry only
> *stable shims*: the profile writes `/etc/ssh/sshrc` and appends a block to
> `/etc/zsh/zshrc` + `/etc/bash.bashrc`, each sourcing
> `/.sc/platform/<x>` then `/.sc/local/<x>` behind `[ -r … ] &&` guards (a
> missing payload fails safe — never a lockout). The script *bodies* — the
> forwarded-agent republish (`ssh/sshrc`) and consume (`shell/rc.sh`) logic,
> plus the boot-time `sbin/machine-generalize` and `sbin/caddy-setup` (run via
> stable shims at `/usr/local/sbin/sandcastle-{generalize,caddy-setup}`) —
> live in the **platform payload** on the shared `sc-platform` volume, written
> at tenant/project provisioning and updatable centrally with
> `sc-adm tenant payload-sync <tenant>` — or, tenant self-service, with
> `sc payload-sync` (no tenant argument, no install prefix: the restricted
> certificate lists only the caller's own projects and may write the volume
> inside them). Either way it is once per project, never per machine; running
> machines pick it up on next shell/SSH use. `/.sc/platform/VERSION`
> carries the content-derived payload version. **PASS:**
> - `incus exec <m> -- cat /.sc/platform/VERSION` prints `sc-payload-…` and
>   matches on every machine of the tenant;
> - `/.sc/platform` is **read-only in machines**: `incus exec <m> -- sh -c
>   'touch /.sc/platform/x'` fails (`Read-only file system`); as the login user
>   a write to `/.sc/local/` **succeeds** and the file is visible from every
>   other machine in the project;
> - a broken `/.sc/local/shell/rc.sh` (e.g. `exit`-free garbage) leaves login
>   shells and SSH working (guarded shims fail safe);
> - **central update reaches a running machine without re-create:** append a
>   marker line to `/.sc/platform/shell/rc.sh` via
>   `incus storage volume` (or run `payload-sync` from a binary with a changed
>   payload) and observe the change on an already-running machine's next
>   login; `sc-adm tenant payload-sync <t> --check` then reports the drifted
>   version, and a re-run restores (rollback = older binary's sync);
> - **the tenant can do it themselves:** logged in as a normal tenant user
>   (restricted cert, no admin remote, no prefix env), `sc payload-sync
>   --check` lists every app project of the current tenant with its payload
>   version, and `sc payload-sync` converges them — same result as the admin
>   command scoped to that tenant. With no tenant configured it fails asking
>   for `SANDCASTLE_TENANT`; a tenant whose projects the certificate cannot
>   see fails with "no app projects visible to this certificate".
>
> **Forwarded SSH agent survives multiplexers** — served from the payload:
> `/.sc/platform/ssh/sshrc` republishes each session's forwarded agent at the
> stable path `~/.ssh/ssh_auth_sock`; `/.sc/platform/shell/rc.sh` exports it.
> This keeps `ssh -A` working inside a `herdr`/`tmux` pane whose server
> outlives the ssh session that seeded `SSH_AUTH_SOCK`. Verify on a machine
> with `herdr pane split` → `ssh-add -l` → `herdr pane close`. Two guards are
> load-bearing: sshrc re-points on **every** session (heals a link left
> dangling by a closed one), and the shell consumes via `-h` (symlink
> present), **not** `-S` (live socket), so a pane opened while the link
> dangles still follows it and heals in place. This mechanism is
> image-agnostic (the shim lands via the profile/payload, not the image) and
> so also covers the Dev Image (Phase 8e) — same PASS criterion, no separate
> mechanism.
>
> **Onboarding older machines.** cloud-init runs only at first boot, so a
> machine built before /.sc shipped still has the old inline scripts (or
> nothing). `sc fix <machine>` bootstraps it: converges the project's shared
> payload over the Incus API and installs the stable shims over SSH
> (idempotent; `--check` reports shim + payload-version status without
> changing anything); `scripts/fix-agent-forwarding.sh --remote <r>:
> --project <p>` installs the shims across a whole project over `incus exec`.
> **PASS:** on an older machine, `sc fix <m> --check` prints
> `agent-forwarding: NEEDS FIX`, then `sc fix <m>` followed by
> `sc fix <m> --check` prints `agent-forwarding: OK` (payload line shows
> `current`). Projects that predate /.sc are onboarded by the sync itself:
> `sc-adm tenant payload-sync` (and `sc fix`) create the missing volumes and
> additively merge the profile's `sc-platform`/`sc-local` devices — running
> containers **and** VMs pick the new mounts up live (validated on Incus 7.2);
> a machine without zsh gets the shim only in `/etc/bash.bashrc` (`/etc/zsh/`
> is skipped, not pre-created).
>
> **Unprivileged ping.** cloud-init writes
> `/etc/sysctl.d/99-sandcastle-ping.conf` (`net.ipv4.ping_group_range = 0
> 65535`) and applies it at first boot, on the default profile (with and
> without Caddy ingress) and the Dev Image. **PASS:** on a fresh machine the
> login user's `ping -c1 1.1.1.1` succeeds without `sudo`; on an older machine
> `sc fix <m> --only ping --check` prints `ping: NEEDS FIX`, and after
> `sc fix <m> --only ping` plain `ping` works and the check prints `ping: OK`.

> **Login user + key provenance.** `sc login` prepares the SSH key itself —
> it uses `~/.ssh/id_ed25519.pub` when present, otherwise generates
> `~/.ssh/sandcastle_ed25519` — and uploads it during the device poll; the
> auth-app stores it on the user and bakes it into this profile on every
> (re-)login. A re-login is **additive**: its key goes first and every key the
> tenant already stores stays (a login from another host must not lock the
> owner out), so `sc login --force` adds a rotated key but does not remove the
> old one; removing a key is `sc-adm tenant create <t> --ssh-key …` with the
> full list. The profile's
> login **username** is the client's Unix user from device login (`$USER`),
> falling back to the deployment's `--default-unix-user`, then `dev`
> (`root` and invalid names are skipped, not errors). That choice is made on
> the tenant's **first** login only: a re-login (from any host, whatever its
> `$USER`) keeps the stored `user.sandcastle.v2.user`, and only
> `sc-adm tenant create <t> --unix-user <u>` changes it. **PASS:** `sc login`
> again as an existing tenant from a host with a different `$USER` leaves
> `incus project get <prefix>-<t> user.sandcastle.v2.user` unchanged, and
> `user.sandcastle.v2.sshkey` gains that host's key above the old ones.
> Broker-created tenants
> (`tenant create`) take `--ssh-key` explicitly and default to `dev`.
>
> **`sc fix <m> --only ssh-key` is additive and lists what is enrolled.** It
> runs over the Incus API (works when SSH is locked out) and never removes or
> replaces a line of the login user's `authorized_keys`: a hand-added key and an
> older CLI key both survive; the current CLI key is appended only when missing,
> inside the `# sandcastle user ssh key begin/end` block. A revoke removes a
> key by its material, inside the block or not (Phase 13R). **PASS:** add a foreign line
> `ssh-ed25519 AAAA… foreign` to `authorized_keys` on a machine, run
> `sc fix <m> --only ssh-key` twice: the foreign line and every pre-existing key
> are still there, the current key appears exactly once, the output prints
> `authorized_keys on <m>:` with one `ssh-keygen -l` line per key and
> `<- current CLI key` on the CLI key, and the file is byte-identical between the
> two runs. The same run puts a `# sandcastle machine <remote>:<p>:<m> begin/end`
> block at the top of the local `~/.ssh/config` (`Host <fqdn> <public names>
> <ip>` with `User`, `IdentityFile` = the CLI key, `IdentitiesOnly yes`,
> `HostKeyAlias <fqdn>`): a bare `ssh <fqdn> true` and `ssh <ip> true` succeed
> with no password prompt, the user's own lines (e.g. a `Host *` with
> `IdentityAgent`) are untouched, the second run reports `~/.ssh/config:
> current` and `--check` reports `NEEDS FIX` only before the first apply.
> `VERBOSE=1 sc c <m> -- true` prints `[verbose] ssh command: ssh -o
> IdentitiesOnly=yes -i … -o HostKeyAlias=<fqdn> … <user>@<ip> true` on stderr. The remaining fixups need the login user's NOPASSWD sudo rule; a
> sudo-rs machine (Ubuntu 25.10+) without it prints
> `sudo: I'm sorry <user>. I'm afraid I can't do that` and the fixup is reported
> failed — `ssh-key` still succeeds because it never goes through SSH. The
> `sudo` fixup repairs exactly that, over the Incus API. **PASS:** on a
> machine, as root, `rm /etc/sudoers.d/90-cloud-init-users; gpasswd -d <user>
> sudo`; `sc fix <m> --check` prints `sudo: NEEDS FIX (<user> is not in group
> sudo; /etc/sudoers.d/90-cloud-init-users lacks '<user> ALL=(ALL)
> NOPASSWD:ALL')`; `sc fix <m>` prints `sudo: installed (added <user> to group
> sudo; wrote … )` and then every SSH fixup runs (no `I'm sorry` line);
> `sc fix <m> --check` prints `sudo: OK`; the file is mode 0440, contains the
> rule exactly once after a second run, and `sudo -n true` succeeds as the user
> over `sc c <m> -- sudo -n true`.
>
> **Key reconcile is best-effort and runs after the login answers.** Writing
> the (re-)login key into EXISTING machines can fail on a machine that lacks
> the tenant's Unix user (e.g. one launched from a stock `images:` image
> without the Sandcastle profile), and on an install with a few dozen machines
> it takes longer than a proxy waits (Cloudflare answers 524 after about
> 100 s). So the device poll stores the key, issues the CLI token and answers
> `approved` first. The Auth App then writes the key to the existing machines
> of the Personal Tenant and of every Shared Tenant the user is a member of,
> once per device code, with its own 8 minute limit. A second login of the
> same user waits for the first run to end and then distributes its key.
> **PASS (token first):** on an install where the user reaches several dozen
> running machines, `sc login --force` completes without `524`, and
> `journalctl -u sandcastle-auth-app` shows the
> `request POST /api/device/poll status=200` line of the approving poll with
> `dur=` far under 100 s, followed by a
> `span login.ssh_key_distribution dur=… user=<user>` line. `sc c <m> -- true`
> works on an existing machine once that span line is there.
> **PASS (where a failure shows):** with a machine that lacks the Unix user
> running in some project, `sc login --force` still completes enrollment. The
> failure is the `ERROR … span login.ssh_key_distribution` line in the journal
> and in the Activity Log (`https://<auth-hostname>/logs`), naming the tenant
> and the machine, for the Personal Tenant and for a Shared Tenant alike. The
> response that carries the token can no longer carry it. The CLI prints
> `Warning: SSH key was saved but not written to every existing machine: …`
> on stderr only when it polls the same device code again after the run
> ended, which it does while it waits for an interactive tailnet join.
> Stopping the machine (or creating the user in it) makes the next login's
> span line plain `INFO`. `sc fix <m> --only ssh-key` writes the key to one
> machine at any time.
> **FAIL:** `sc login` ends with `524`, or the approving poll's `dur=` grows
> with the number of machines.
> **PASS (`--no-ssh-key`):** `sc login <auth> --force --no-ssh-key` prints no
> `SSH key:` line, creates no `~/.ssh/sandcastle_ed25519`, and the journal has
> no `login.ssh_key_distribution` span for that login; enrollment completes.
> `sc fix <m> --only ssh-key` then puts the CLI's key on `<m>` and
> `sc c <m> -- true` works. With `--ssh-public-key` as well, `sc login` refuses
> before it starts a device login. This is how a client signs in to an Auth App
> from before the token-first poll, which writes the key while the poll waits
> and so ends in `524` behind Cloudflare once the user reaches enough machines.
>
> **And best-effort is per-project, not first-failure-aborts.** A project whose
> running machines all lack the login user must not block key distribution to
> the projects reconciled after it: with a broken project AND a healthy
> multi-machine tenant, `sc login --force` **PASS:** the `login.ssh_key_distribution` error line names only the
> broken project's machine(s), and `ssh <user>@<machine>` works against every
> healthy project — including ones ordered after the broken one
> (`reconcileV2` collects per-project failures with `errors.Join` instead of
> returning early; `TestMachineSSHKeyReconcilerV2ContinuesPastBrokenProject`).
> **FAIL:** machines in projects after the broken one still hold only the old
> key (the pre-fix early return, observed live on obelix 2026-08-22).

---

## Phase 7 — Launch a CT **and** a VM via `incus launch`, verify DNS + SSH ✅
The tenant launches machines into their default project. **Use the `/cloud` image
variant** — cloud-init applies the default-project profile (user `dev` + SSH key +
`openssh-server` + `systemctl enable --now ssh`). The plain image has **no cloud-init**,
so there'd be no `dev` user and SSH would be refused.

```bash
Pd="--project sc2-$TENANT-default"
incus launch images:debian/13/cloud big:ct1 $Pd          # container
incus launch images:debian/13/cloud big:vm1 $Pd --vm     # virtual machine
# wait for cloud-init (dev user + sshd) and capture IPs
declare -A IP
for m in ct1 vm1; do
  for i in $(seq 1 45); do
    a=$(incus exec big:$m $Pd -- sh -c 'ip -4 -o addr show | grep -oE "10\.249\.0\.[0-9]+" | head -1' 2>/dev/null)
    r=$(incus exec big:$m $Pd -- sh -c 'id dev >/dev/null 2>&1 && ss -ltn | grep -q ":22 " && echo ready' 2>/dev/null)
    [ "$r" = ready ] && { IP[$m]=$a; break; }; sleep 6
  done
  echo "$m = ${IP[$m]}"
done
# register A-records in the sidecar CoreDNS (now auto-registered by the auth-app reconciler within seconds of the lifecycle event (5-minute backstop); manual step optional)
incus exec big:sc2-$TENANT --project sc2-$TENANT -- bash -c "
  Z=/etc/coredns/zones/db.$TENANT
  grep -q '^ct1 ' \$Z || echo 'ct1 IN A ${IP[ct1]}' >> \$Z
  grep -q '^vm1 ' \$Z || echo 'vm1 IN A ${IP[vm1]}' >> \$Z
  sed -i 's/hostmaster.$TENANT. [0-9]*/hostmaster.$TENANT. 3/' \$Z; systemctl restart coredns"
```
**PASS (✅ validated):**
```bash
# DNS via CoreDNS resolves both
incus exec big:sc2-$TENANT --project sc2-$TENANT -- sh -c 'for n in ct1.'$TENANT' vm1.'$TENANT'; do echo "$n -> $(dig @127.0.0.1 $n +short)"; done'
#   ct1.e2etest -> 10.249.0.89   vm1.e2etest -> 10.249.0.195
# SSH into BOTH as dev with the profile-baked key (sc-dev reaches the tenant bridge via host routing)
ssh -i ~/.ssh/sandcastle_ed25519 dev@${IP[ct1]} 'echo OK $(whoami)@$(hostname) $(uname -r)'   # OK dev@ct1 7.0.x  (container)
ssh -i ~/.ssh/sandcastle_ed25519 dev@${IP[vm1]} 'echo OK $(whoami)@$(hostname) $(uname -r)'   # OK dev@vm1 6.12.x (VM kernel)
```

**Shared `/workspace` across the project (CT ↔ VM) ✅** — machines in the same
project share `/workspace` **by default** (a per-project storage volume), so a
file written on the CT is visible on the VM and vice-versa. `$HOME` is **not**
shared unless the machine was created with `--home-share`:
```bash
# write on the CT, read on the VM (and the reverse) — same project, shared volume
incus exec big:ct1 $Pd -- sh -c 'echo from-ct > /workspace/marker'
incus exec big:vm1 $Pd -- sh -c 'cat /workspace/marker'                          # → from-ct
ssh -i ~/.ssh/sandcastle_ed25519 dev@${IP[vm1]} 'echo from-vm >> /workspace/marker'
incus exec big:ct1 $Pd -- cat /workspace/marker                                   # → from-ct then from-vm
```
**PASS (✅ validated on Incus 7.2):** the VM reads `from-ct` written by the CT, and the
CT sees the VM's append — `/workspace` is one shared volume per project.
✅ **Built:** `CreateTenantV2` (and `CreateProjectV2` for later app projects) creates
per-project custom **filesystem** volumes — `workspace` (→ `/workspace`), `home`
(→ `/home`), plus the `/.sc` script layers `sc-platform` (→ `/.sc/platform`,
read-only in machines) and `sc-local` (→ `/.sc/local`) — and attaches them as
`disk` devices: everything except `home` on the `default` profile, `home` alone
on the opt-in **`homeshare`** profile. The
same fs volume attaches to a CT **and** a VM simultaneously (incus shares it via
virtiofs to the VM), so files written on any machine in the project are visible on the
others. With `--home-share` that extends to the login user's whole home directory
(cloud-init creates it with the authorized key on the first such machine; every later
one sees the same `$HOME`); without it each machine keeps a private `/home` from its
own image, which is the default because one shared home means one dotfile/state tree
for the whole project.
Validated 2026-07-04 on `igel` (tenant `hometest`, when `/home` was still on the
default profile): a CT-written `/home/dev/marker` read+appended on a VM and back,
`authorized_keys` living on the shared volume, `ssh` active on both — the same check
now applies to a pair created with `--home-share`.

> ✅ **Auto-registration is now automatic.** A background reconciler in the auth-app
> registers every running machine (incl. freeform `incus launch`) into the sidecar
> CoreDNS zone as `<name>.<suffix>` (within seconds; 5-minute backstop). Manual A-record steps below are no longer
> required — query CoreDNS by IP to verify (`dig @<sidecar-ip> <name>.<suffix>`).
> The reconciler compares against the sidecar's **live** zone (not just an in-memory
> cache), so if a sidecar restarts and loses its zone the next pass re-writes it.
> The plain image has no cloud-init → no `dev` user / sshd; always use `images:debian/13/cloud` for tenant machines.
>
> ✅ **Client name resolution is automatic (no Tailscale Split DNS needed).** `sc login`
> gives each Tenant DNS Suffix its **own systemd-resolved link scope** on Linux: a
> persistent unit (`/etc/systemd/system/sandcastle-dns-<suffix>.service`) runs the
> **`sc dns-proxy` daemon**, which creates a dummy link `scdns-<hash>` with a 169.254/16
> link-local address (resolved only activates a link's DNS scope once it carries an
> address), listens on that address (UDP+TCP :53), pins `DNS=<that address>`
> `Domains=~<suffix>` to the link, and forwards every query to the tenant CoreDNS.
> The scope's server must be **on the dummy link itself**: resolved binds a link
> scope's UDP sockets to the link, so pointing the scope straight at the (off-link)
> tenant CoreDNS blackholed UDP — resolved silently degraded that server to TCP and
> then failed ONE lookup after every ~5-min idle period when it re-probed UDP (caught
> live on majestix 2026-07-08; see appendix). macOS uses `/etc/resolver/<suffix>`
> (natively per-domain, no daemon).
> Per-domain DNS routing in systemd-resolved only works ACROSS link scopes — the earlier
> global resolved.conf.d drop-in merged every tenant's server into one flat list where
> only the rotating "current server" is asked, so with two installs one zone always died
> (see appendix). The unit is `PartOf=systemd-resolved.service`, so a resolved restart
> re-applies the scope automatically. **PASS:** after `sc login`,
> `getent hosts <machine>.<project>.<suffix>` returns the machine's private IP with no
> manual config — **for every enrolled suffix simultaneously** — public names still
> resolve, `getent hosts <machine>.<project>.<other-suffix>` is NXDOMAIN (per-install
> isolation), and the FIRST lookup still succeeds both right after
> `systemctl restart systemd-resolved` (wait for the unit to be active again) and after
> a 10-minute DNS-idle period (the resolved re-probe window that used to fail).
> A **Tailscale Split DNS** entry (route `<suffix>` → the sidecar's tailnet IP) remains a
> valid fallback (e.g. if the client can't run privileged resolver setup).

> ✅ **The `sc` CLI now speaks the v2 topology (2026-07-04, validated on `igel`).**
> From an enrolled client, `sc list` shows every instance across the tenant's v2
> projects (flat FQDN `<machine>.<suffix>`, live DHCP IP; freeform `incus launch`
> machines included), `sc create dev` launches `images:debian/13/cloud` into the
> tenant's app project via the default profile (`--vm` for a VM, `--image` to
> override; prints IP + SSH hint, no auto-connect), lifecycle commands
> (`sc delete/start/stop/restart`) act on the freeform instances, and
> `sc incus` scopes to the v2 app project (`sc incus-infra` → the
> infra project).

### Phase 7c — `sc` CLI v2 machine lifecycle (from the enrolled client) ✅
Run the whole machine lifecycle through the `sc` CLI — this is the regression net
for the tenant-topology support (each step below failed at least once before being
fixed; see the appendix).

```bash
sc c lc1 -- hostname                           # connect CREATES a missing machine: asks first, waits for sshd, SSHes
                                               #   answer `n` once → "create canceled", nothing created, then re-run and answer `y`
                                               #   (unattended: `sc c --yes lc1 -- hostname`)
sc list                                        # lc1 with flat FQDN lc1.<suffix> + live IP
sc incus exec lc1 -- sh -c '
  su - $LOGIN_USER -c "touch /workspace/ok"    # /workspace writable by the login user
  ls /home/$LOGIN_USER/.ssh/authorized_keys'   # $HOME (machine-local unless --home-share) with the key
sc stop lc1
sc c lc1 -- hostname                           # connect STARTS a stopped machine, then SSHes
sc delete lc1 --yes
sc list                                        # lc1 gone
```
**PASS (✅ validated on `igel` 2026-07-04):**
- `sc list` resolves the v2 tenant (no `Sandcastle tenant … not found`) and shows
  machines with `<name>.<suffix>` FQDNs and live IPs.
- The profile's login user (your client Unix username) exists in the machine, can
  **write `/workspace`**, and has `~/.ssh/authorized_keys` (on the machine's own
  `/home`; on the shared `/home` volume when created with `--home-share`).
- `sc c <machine>` creates a missing machine, starts a stopped one, waits for
  sshd, and lands an SSH session as the profile login user. Creating one is
  **confirmed first**: `Machine <tenant>@<remote>:default:lc1 does not exist. Create
  it? [y/N]`, and anything but `y`/`yes` cancels with `create canceled` and
  creates nothing. `--yes` skips the prompt; with no terminal the missing
  `--yes` is an error (`… pass --yes to create it`), not a silent create.
  Starting a stopped machine is **not** prompted — nothing is provisioned.
- `sc delete <machine> --yes` deletes the freeform instance (force-stops first);
  start/stop/restart work; `sc incus` targets the right project.
- `sc incus` **requires a live v2 tenant**: it reads the app project name off the
  tenant summary (it no longer derives it from the tenant name), so with no v2
  tenant for the current remote it fails with a clear error instead of targeting a
  guessed project.

#### Phase 7c-glob — wildcard machine references

The project and machine parts of a reference are globs, on both the listing and
the lifecycle commands. Quote the patterns so the shell does not expand them.

```bash
sc c --yes lc1 -- true && sc c --yes lc2 -- true && sc c --yes web-a -- true   # three machines in the current project

sc ls ':lc*'                    # machine glob within the current project
sc ls -a '*:lc*'                # …across every project: first line is the Current Position path, then project/machine names
sc ls -l -a '*:lc*'             # the table; RENDERED column = the release whose profile each machine booted with (the running release for machines created now; '-' for machines predating the stamp or Freeform Machines)
sc ls -a 'zz*:*'                # project glob matching nothing → empty listing, exit 0
sc ls 'zzznope:*'               # literal project that does not exist → error, exit 1

sc stop 'lc*'                   # acts on lc1 AND lc2, one report line each
sc ls -a '*:lc*'                # both stopped
sc start 'lc?'                  # ? matches exactly one character
sc restart '[lw]*'              # character class: lc1, lc2, web-a

sc delete 'lc*' --yes           # deletes both; without --yes the prompt NAMES both
sc delete 'zz*'                 # no match → error, exit 1
sc delete web-a --yes
```

**PASS:**
- `sc ls` filters on both parts: `-a 'g*:d*'` lists the `d*` machines of every
  project matching `g*`, and the header echoes the filter
  (`projects matching "g*", machines matching "d*"`).
- A leading part is read as a **remote** only when it names an enrolled one, so
  `sc ls 'g*:d*'` filters projects/machines and `sc ls obelix:home` still
  addresses the other install. `sc ls obelix:` still means that install's
  default project.
- A **project glob** matching nothing lists nothing and exits 0; a **literal**
  project that does not exist is an error naming the tenant's projects.
- The project filter is resolved against the tenant summary **before** any Incus
  call, so only the matching projects are queried. Check with `VERBOSE=1`:
  `sc ls -a 'g*:d*'` on a 7-project tenant must emit **one**
  `GetInstancesFull`, and a glob matching no project must emit **none**.
- Lifecycle commands act on **every** match, concurrently, reporting one line
  per machine (`stop gbrain:dev`). A failure on one machine does not stop the
  others; the command exits non-zero with `… failed on N of M machines`, and the
  successful machines are still reported as done.
- A wildcard that matches nothing is an **error** (`no machines match "lc*" …`),
  never a silent no-op. A wildcard never creates a machine — only `sc c <name>`
  with a literal name does, and only after confirming (or `--yes`).
- `sc delete '<pattern>'` interactively prompts once, naming every machine
  (`Delete 2 machines (default:lc1, default:lc2)?`); non-interactively it still
  refuses without `--yes`.
- `--json` keeps the historical `{action, tenant, project, machine}` object for a
  literal reference and returns `{action, tenant, selector, results[]}` for a
  wildcard.
- Single-target commands (`sc c`, `sc fix`, `sc route add`, `sc image save`)
  accept a glob that narrows to exactly one machine; an ambiguous glob asks
  which one (tty) or errors listing the candidates.
- A malformed pattern is rejected up front (`sc ls 'gbrain:[abc'` →
  `invalid machine pattern "[abc": syntax error in pattern`) rather than
  silently matching nothing.
#### Phase 7c-glob-installs — wildcards across enrolled installs

Requires **two enrolled installs** (see *Multi-install coexistence*). The
install part of `[[remote:]project:]machine` globs too, and then the command
sweeps every enrolled install whose name matches.

```bash
sc remote list                  # both installs enrolled; note their names

sc ls -a '*:*:*'                # every machine on every install
sc ls -a '*:*:dev'              # the dev machine of every project of every install
sc ls -a 'i*:*:*'               # only the installs matching i*
sc ls -a 'zz*:*:*'              # no install matches → error naming the enrolled ones

sc stop '*:*:dev'               # …acts on all of them, one report line each
sc c '*:*:dev'                  # ambiguous across installs → asks / errors with candidates

# Installs legitimately have different project sets:
sc ls -a '*:<project-only-on-one-install>:*'   # lists it, no error for the other install
sc stop '*:nosuchproject:api'                  # no install has it → project-not-found error
```

**PASS:**
- `sc ls -a '*:*:*'` sweeps **both** installs, gains a `REMOTE` column, and
  each row's FQDN carries **its own install's DNS suffix**
  (`wildschwein.home.idefix` vs `wildschwein.work.obelix`) — a shared summary
  would mislabel them.
- Globbing installs requires **all three parts**. `sc ls 'g*:d*'` still filters
  projects and machines, and `sc ls obelix:home` still addresses the install.
- An install pattern matches only the names `sc remote list` shows, so `*`
  never reaches system incus remotes (`images`, `local`).
- A pattern matching no install errors with
  `no enrolled Sandcastle remote matches "zz*"; enrolled remotes: …`.
- **Different project sets are normal.** `'*:<project>:<machine>'` skips an
  install that has no such project instead of failing the run; a project that
  NO install has is still a project-not-found error.
- **Unreachable install:** a lifecycle verb refuses the whole run naming the
  install (`idefix: connection refused`) rather than acting on a partial sweep
  — for `delete` that is unrecoverable. `sc ls` does the opposite: it prints
  `warning: idefix: …` and still shows the installs that answered.
- Installs are swept **sequentially** (INCUS_CONF picks the restricted
  certificate and is process-wide); the per-project and per-machine work inside
  each install is still concurrent.
- Cross-install results name their install everywhere: `stop obelix:work:dev`,
  the delete confirmation, the ambiguity candidates, and a `remote` field on
  each JSON result.
- A same-install reference never grows a remote prefix in its output, and the
  `--json` scalar payload for a literal reference is unchanged.

To verify no scope leaks: after any cross-install command, `sc ls` with no
argument must still list the **original** current install (the INCUS_CONF
binding is undone per scope).

### Phase 7e — SSH host keys are authoritative, marked, and self-healing (ADR-0020) ✅
`sc c` reads each machine's host keys **over the Incus API** (`GetInstanceFile`),
records them in `~/.ssh/known_hosts` keyed by the Machine Private Hostname (via
`-o HostKeyAlias`), and connects with `StrictHostKeyChecking=yes`. Every line it
writes is tagged `# sandcastle:<remote>/<tenant>`. There is **no** per-tenant
known_hosts file for v2, and **no** IP-keyed entry is ever written.

```bash
M=hk1
sc c --yes $M -- true                          # creates hk1; records ALL host key types, tagged
grep "^$M\." ~/.ssh/known_hosts                # one tagged line per key type

# the reported bug: rebuild the machine, its host key changes
sc delete $M --yes && sc c --yes $M -- true    # must NOT warn; must reclaim the stale name

# first boot: cloud-init deletes and regenerates every host key AFTER sshd is up
sc delete $M --yes
sc c --yes $M -- true                          # create+connect in one shot; must NOT warn
ssh -o BatchMode=yes $M.default.$SUFFIX true   # bare ssh works, by name
ssh -o BatchMode=yes $M.$SUFFIX true           # short alias too (default project, ADR-0018)

# convergence: bare ssh's UpdateHostKeys must find nothing to add
sc c $M -- true                                # silent — no known_hosts output at all

# maintenance
sc ssh-key purge --dry-run                     # reports, never writes
sc ssh-key purge --yes                         # drops tagged orphans + recycled-IP debris
```
**PASS (✅ validated on `obelix` 2026-07-09):**
- The connect prints `known_hosts: update <fqdn> … was <type> SHA256:…` exactly once
  after a rebuild, then connects. No `REMOTE HOST IDENTIFICATION HAS CHANGED`.
- `~/.ssh/known_hosts` holds **one tagged line per host key type**
  (`ssh-ed25519`, `ecdsa-sha2-nistp256`, `ssh-rsa`), each listing both names:
  `<m>.<project>.<suffix>,<m>.<suffix> … # sandcastle:<remote>/<tenant>`.
- Bare `ssh <m>.<project>.<suffix>` and `ssh <m>.<suffix>` both succeed with no prompt.
- A **second** `sc c` after a bare `ssh` prints nothing about known_hosts — the file
  has converged and OpenSSH's `UpdateHostKeys` has nothing to append. **If this
  regresses, only one key type is being recorded.**
- Untagged IP literals inside the tenant's private CIDR are removed (the CIDR is read
  from the machine's own interface netmask; a restricted cert cannot see the bridge).
  Entries for **other** tenants/installs, `@cert-authority`, `@revoked`, comments, and
  foreign hostnames are untouched.
- The first destructive write of the day leaves `~/.ssh/known_hosts.sc-backup-<date>`.
- **A `sc c` that creates the machine connects on the first try.** On a first boot
  cloud-init deletes and regenerates every host key and restarts sshd — *after* port 22
  is already answering — so `sc c` waits for cloud-init (`/var/lib/cloud/instance/boot-finished`,
  printing `Waiting for cloud-init to finish on <m>...` if it has to) and then confirms
  the keys it read match what port 22 serves before pinning them. No
  `REMOTE HOST IDENTIFICATION HAS CHANGED`, and no second run needed. If the check has to
  wait it says `waiting for <m> to settle its SSH host keys`; a machine that never agrees
  warns instead of silently pinning a key the server does not have.
- A VM whose `incus-agent` is not running is *live but unreadable*: `sc c` falls back to
  `ssh-keyscan` and tags the line ` tofu`; `sc ssh-key purge` leaves its entries alone
  rather than treating them as orphans. A later connect that can read it drops the marker.
- `sc ssh-key purge --dry-run` does not modify the file (compare `shasum` before/after);
  without a TTY and without `--yes` it refuses.

### Phase 7g — plain ssh through the SSH Config File (#366) ⚠️ 7g-a, 7g-c, 7g-d, 7g-f PASS by hand 2026-12-12 on `miraculix` (tenant `thies`, project `default`) from a scratch home; 7g-b (a second install) and 7g-e not yet run live
`sc c` stores each sshd Machine's Host entry in
`~/.config/sandcastle/ssh_config` and includes that file from the top of
`~/.ssh/config`. On by default since 2026-12-12; `sc config set ssh-config off`
opts out.

```bash
M=sshcfg1
sc config set ssh-config off
sc c --yes $M -- true                               # 7g-e: off writes nothing
test ! -e ~/.config/sandcastle/ssh_config
sc config unset ssh-config                          # 7g-g: back to the default (on)
sc config show | grep ssh-config                    # ssh-config:   on
sc c $M -- true                                     # stderr, one line: Connecting to …/default/$M: ssh $M.default
head -1 ~/.ssh/config                               # Include ~/.config/sandcastle/ssh_config
ssh -o BatchMode=yes $M.default true                # 7g-a
scp -o BatchMode=yes $M.default:/etc/hostname .
ssh -G $M.default | grep -E '^(hostname|user|identityfile|hostkeyalias|checkhostip) '
sc ssh-config $M                                    # 7g-c: prints, file unchanged
sc ssh-key purge --dry-run                          # 7g-d: an entry of a gone Machine is reported
sc delete --yes $M                                  # 7g-f: entry gone
grep -c '^Host ' ~/.config/sandcastle/ssh_config    # 0
```
**PASS:**
- 7g-a: `ssh`, `scp` (and `rsync` where the image has it) reach `<m>.<project>` with
  `BatchMode=yes`: no password, no host-key prompt. `ssh -G` shows the private IP, the
  login user, the CLI key, `hostkeyalias <m>.<project>.<suffix>` and `checkhostip no`.
  The file is mode 0600; `~/.ssh/config` holds the Include once, on its first line.
- 7g-b: the same tenant and project name on a second install gives the second Machine
  `<m>.<project>.<tenant>`; the first alias still works.
- 7g-c: `sc ssh-config <m>` prints the entry and leaves the file byte-identical;
  `--write` stores it.
- 7g-d: `sc ssh-key purge` lists `ssh_config: drop Host … (… no longer exists)` for an
  entry whose Machine is gone and removes it with `--yes`.
- 7g-e: with `ssh-config off`, `sc c` writes neither `~/.config/sandcastle/ssh_config`
  nor `~/.ssh/config`.
- 7g-g: with `ssh-config` unset, `sc config show` prints `ssh-config:   on` and the
  next `sc c` stores the entry and adds the Include line.
- 7g-f: `sc delete` removes the Machine's entry. A bare Machine never gets one.

Result 2026-12-12 (miraculix): `ssh sc366.default true` exit 0, `scp` copied
`/etc/hostname` (`sc366.default.thies`), `ssh -G` showed `hostname 10.125.0.151`,
`user thies`, `hostkeyalias sc366.default.thies`, `checkhostip no`; a hand-added
`ghost.default` entry was reported by `purge --dry-run` and removed by `--yes`;
`sc delete` left no Host. Run from a scratch home bound over `$HOME` with `bwrap`,
`ssh -F` on the scratch `~/.ssh/config`. The image had no `rsync`.

### Phase 7h — a terminal the Machine does not know

From a terminal with a local terminfo entry for `xterm-ghostty` (`infocmp xterm-ghostty`),
on a Machine whose `~/.terminfo` does not exist:

```bash
TERM=xterm-ghostty sc c $M        # 7h-a: then run top, quit with q, exit
TERM=xterm-ghostty sc c $M        # 7h-b
TERM=xterm-nosuch sc c $M         # 7h-c: then run top
```
**PASS:**
- 7h-a: stderr says `Installed the terminfo entry xterm-ghostty in ~/.terminfo on the
  machine.`; `top` draws its screen and exits 0.
- 7h-b: no such line; `top` still works.
- 7h-c: stderr says `The machine does not know the terminal xterm-nosuch; this session
  uses TERM=xterm-256color.`; `top` works.

Result 2026-12-22 (gutemine, an Ubuntu 26.04 Box): all three pass. `sc` built from the
commit before the fix exits `top` with status 1.

### Phase 7d — second project via broker self-service

> Since 2026-09-22 a project created through the Auth App gets a default
> image at creation: `--image` if given, else the tenant's default project's
> image, else the install default (`images:ubuntu/26.04/cloud`). PASS: after
> `sc project create api`, `sc project list -l` shows that image in the
> IMAGE column and `sc create api:dev --dry-run` names it; the broker path
> (no Auth App) leaves the column `-`.
A tenant creates additional projects THEMSELVES through the broker's tenant
plane, authenticated by their enrolled client certificate. The broker scaffolds
the project (bridge wiring, default profile with the tenant's user + key, its
own shared `home`/`workspace` volumes) **and extends the tenant's restricted
certificate** to cover it — the admin shortcut (`sc-adm project create`)
scaffolds only.

```bash
# No flags needed after `sc login`: it records the broker URL
# (https://<tenant-gateway>:9443 — the host's :9443 reached over the subnet
# route) and the enrolled remote's client cert is used automatically.
sc project create web
# equivalent explicit form (pre-login enrollments, or overriding):
#   DIR=~/.config/sandcastle/sandcastle-$TENANT/incus
#   sc project create web --broker https://<gateway>:9443 \
#     --cert "$DIR/client.crt" --key "$DIR/client.key"

sc list                        # summary now lists project "web"
sc c --yes web:dev1 -- hostname # machine lifecycle scoped by project prefix (--yes: dev1 is new)
sc delete web:dev1 --yes
```
**PASS:**
- `sc project create web` works **with no flags** (broker URL from the saved
  login, cert/key from the enrolled remote) and returns the new project +
  writes the per-project remote (`<tenant>-web`) into the enrolled remote's
  incus config.
- `sc list`/`sc c web:dev1` work over the SAME certificate (extension applied,
  no re-login) — machines in `web` use that project's own shared volumes.

---

## Phase 7b — Expose a machine on `sc-edge` (public HTTPS) ✅ — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

Create a machine with a name of your choice, run an app on `:3000`,
find its internal IP with the **admin** incus, and add an `sc-edge` vhost. `sc-edge`
lives in project **`infrastructure`** and reverse-proxies to the machine's internal IP
— the host routes between `incusbr0` and the tenant bridge, so `sc-edge` reaches
`10.249.0.x` directly. `*.scdev.thieso2.dev` is a CNAME to the sc-edge ingress, so any
`<name>.scdev.thieso2.dev` gets a **real Let's Encrypt** cert.

```bash
NAME=e2eweb
HOST=$NAME.scdev.thieso2.dev
# copy a VM image into the tenant project (own image store) + launch a VM
incus image copy big:73ad3e1133c5 big: --project default --target-project sc2-$TENANT-default --alias deb-vm-e2e 2>/dev/null || true
incus launch big:deb-vm-e2e big:$NAME --project sc2-$TENANT-default --vm
# find the internal IP via the ADMIN incus (this is where you read the forward target)
for i in $(seq 1 40); do VM_IP=$(INCUS_CONF=~/.config/incus-admin incus ls big: --project sc2-$TENANT-default \
  -c n4 --format csv 2>/dev/null | awk -F, "/^$NAME,/{print \$2}" | grep -oE '10\.249\.0\.[0-9]+' | head -1); [ -n "$VM_IP" ] && break; sleep 3; done
echo "$NAME -> $VM_IP"
# app on :3000
incus exec big:$NAME --project sc2-$TENANT-default -- bash -c '
  command -v python3 >/dev/null || { apt-get update -qq; apt-get install -y -qq python3; }
  echo hello-from-'$NAME'-VM-3000 > /root/index.html
  systemd-run --unit=app --collect python3 -m http.server 3000 --directory /root'
# wire sc-edge (project infrastructure) → VM:3000
incus exec big:sc-edge --project infrastructure -- bash -c "
  grep -q '$HOST' /etc/caddy/Caddyfile || printf '\n%s {\n    reverse_proxy http://%s:3000\n}\n' '$HOST' '$VM_IP' >> /etc/caddy/Caddyfile
  caddy validate --config /etc/caddy/Caddyfile && systemctl reload caddy"
```
**PASS (✅ validated):**
```bash
sleep 8
curl -s --resolve $HOST:443:65.21.132.31 https://$HOST/ -w '  [%{http_code} verify=%{ssl_verify_result}]\n'
# → hello-from-e2eweb-VM-3000  [200 verify=0]
echo | openssl s_client -servername $HOST -connect 65.21.132.31:443 2>/dev/null | openssl x509 -noout -issuer
# → issuer=… Let's Encrypt
```

---

## Phase 7f — Publish a public route with `sc route` (Spec #111) ✅ — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

Phase 7b's manual `sc-edge` vhost is exactly what `sc route` productizes, but
against the **auth-app appliance's own Caddy**, not a separate `sc-edge`.
Requires **route ingress** — deploy with `--route-ingress acme` (on `sc-adm
install` or `sc-adm auth-app deploy`), **independent of the Auth Hostname's own
ingress**, so routes run beside a Cloudflare-tunnelled login host. Where the host
ports are already taken, `--route-ingress acme-proxied` does the same behind an
SNI proxy (variant below). `--route-base-domain`
puts routes under a separate domain from login; empty defaults to the Auth Hostname.
Auto-subdomains need a wildcard `*.<route-base-domain>` → the host's public IP (a
wildcard CNAME to a dynamic-DNS name works, tracking a changing residential IP);
a **custom FQDN** (`--hostname`) instead needs its own CNAME → the public IP. The
auth-app owns the route end to end: it records the route in its SQLite `routes`
table, adds a per-route Incus `proxy` device onto its own instance
(`listen 127.0.0.1:<local>` → `connect <machine-ip>:<port>`), regenerates
`/etc/caddy/Caddyfile` (a global `on_demand_tls { ask … }` block plus one site per
route), reloads Caddy, and gates certificate issuance through the
`/api/routes/ask` endpoint so only registered hostnames get a cert.

```bash
# As the tenant (restricted cert), with a machine "web" running an app on :3000.

# Auto-subdomain under the route base domain (rides the wildcard):
sc route publish web --port 3000
# → https://web.<tenant>.<route-base-domain>

# Custom FQDN (you CNAME it to your public IP yourself):
sc route publish web --port 3000 --hostname app.example.com

# MACHINE is the Machine Private Hostname (the FQDN `sc ls` prints), not the
# bare instance name:
sc route list          # HOSTNAME · MACHINE · PORT · STATUS
                       # → web.<tenant>.<base>  web.default.<suffix>  3000  live
sc route status <hostname>
sc route delete <hostname> --yes
```
**PASS (✅ validated live on `home`/`idefix` 2026-07-17 — login on Cloudflare
`idefix.thieso2.dev`, routes native-ACME under `home.tc42.uk`):**
- Redeploying an existing **cloudflare-login** appliance with `--route-ingress acme`
  binds host `:80/:443`, writes the **coexistence** Caddyfile (login stays
  `http://<auth-hostname>:8080`, **no** global `auto_https off`), and leaves login
  serving throughout (`<auth-hostname>/healthz` → 200 across the change).
- `sc route publish web --port 3000` → `https://web.<tenant>.<route-base-domain>`,
  `status: live`; the Caddyfile gains a `<host> { tls { on_demand } reverse_proxy
  127.0.0.1:<local> }` site and a per-route `scroute-…` proxy device appears in
  `incus config device show`.
- **Public HTTPS** `curl https://web.<tenant>.<route-base-domain>/` (no `-k`) returns
  the app body with a **real Let's Encrypt** cert (issuer `Let's Encrypt`), issued
  on the first request via HTTP-01.
- **Custom FQDN** `--hostname gurke.thieso2.dev` (own CNAME → public IP) works
  identically: `curl https://gurke.thieso2.dev/` returns the app body with a real
  Let's Encrypt cert (`subject=gurke.thieso2.dev`).
- The `/api/routes/ask` gate returns **403** for an unregistered hostname — no
  cert-issuance abuse under the wildcard.
- `sc route list` / `status` name the backend by its **Machine Private Hostname**
  (`<machine>.<project>.<Tenant DNS Suffix>` — the FQDN `sc ls` prints), so the
  row says which Machine on which project a Hostname reaches. An appliance that
  cannot resolve the suffix (or one older than this change) omits `machineFqdn`
  and the CLI falls back to the bare Machine name.
- `sc route delete <hostname> --yes` removes the site block, the proxy device, and
  the registry row; login stays up.
- **Self-heal:** machine deleted → route auto-pruned (validated live on
  `majestix` 2026-07-17: gone from `sc route list` ~10 s after the delete —
  reconcile is event-triggered on instance lifecycle, with a 5-min ticker as
  backstop); machine's IP changed while it stays alive → the reconcile
  refreshes the proxy device `connect` (asserted by `scripts/e2e-route.sh`
  step 5b, which pins a new static lease and reboots the machine, #114).
  **Prune-vs-refresh race, by design:** a DELETED machine loses its route
  within seconds — a delete+recreate "rebuild" therefore needs a re-publish;
  only an IP change on a live machine is refreshed in place. Don't read a
  pruned route after a slow rebuild as a reconcile bug.
- **Precondition:** on an install **without** route ingress, every `sc route`
  command errors with "no route ingress … redeploy with `--route-ingress acme`"
  (validated live on `majestix` install B 2026-07-17).
- **Cloudflare-zone gotcha:** a custom route FQDN on a Cloudflare zone must be
  **DNS-only (grey cloud)** — a proxied (orange) record makes Cloudflare intercept
  `:443`, so HTTP-01 never reaches the host and no cert issues.

> Validated via the auth-app's `POST/DELETE /api/routes` with the tenant token
> (the tenant `sc` restricted cert wasn't set up on the test client); the `sc route`
> CLI drives the same endpoints after a normal `sc login`.

### Variant — wildcard route (`--hostname '*.<domain>'`, #141) — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

A single Route can cover an open-ended set of subdomains — e.g. a push-to-deploy
platform minting a fresh `<slug>.jot.moyn.dev` per deployment — instead of
publishing one Route per name. There is no real wildcard certificate: Caddy's
`on_demand_tls` issues one leaf cert per real SNI the first time it is hit, gated
by the same `/api/routes/ask` endpoint extended to recognize a domain covered by
a registered wildcard Route (exact-match Routes are checked first and win over a
covering wildcard for the same name).

```bash
sc route publish web --port 3000 --hostname '*.jot.moyn.dev'
# → operator points a wildcard DNS record *.jot.moyn.dev at the auth host

sc route status '*.jot.moyn.dev'   # live once ANY real subdomain resolves —
                                    # the literal "*.jot.moyn.dev" is never queried
```

**PASS:**
- `sc route publish … --hostname '*.jot.moyn.dev'` succeeds and `sc route status
  '*.jot.moyn.dev'` reports `live` once the operator's wildcard DNS record is in
  place — the liveness probe resolves a random subdomain (e.g.
  `a1b2c3.jot.moyn.dev`), never the literal `*.jot.moyn.dev` string.
- Hit **at least two distinct random subdomains** under the wildcard, e.g.
  `curl https://foo1.jot.moyn.dev/` and `curl https://foo2.jot.moyn.dev/` (no
  prior publish for either name): each returns the app body from `web` over a
  **live proxied response**, with its **own** on-demand-issued certificate
  (distinct leaf certs, not one shared wildcard cert — confirm via
  `openssl s_client -connect <host>:443 -servername <subdomain>` showing
  `subject=CN=<that exact subdomain>` for each).
- `curl https://jot.moyn.dev/` (the bare zone, not covered — wildcard matches
  exactly one extra label) and a name under an **unregistered** zone both fail
  the `/api/routes/ask` gate with no cert issued.
- Publishing an exact hostname under the same zone (e.g. `sc route publish web2
  --port 3001 --hostname pinned.jot.moyn.dev`) alongside the wildcard Route
  serves `pinned.jot.moyn.dev` from `web2`, not `web` — exact beats wildcard.
- `sc route delete '*.jot.moyn.dev' --yes` removes the wildcard site block; the
  previously-hit subdomains stop resolving through this Route (their leaf certs
  simply go unused, nothing to clean up per-subdomain).

### Variant — one DNS-01 certificate for a wildcard route — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

Redeploy the appliance with route ingress plus a zone-scoped Cloudflare token:

```bash
sc-adm auth-app deploy … \
  --route-ingress acme-proxied \
  --route-dns-cloudflare-wildcard '*.jot.moyn.dev' \
  --route-dns-cloudflare-api-token "$ROUTE_DNS_TOKEN"
```

The token needs only `Zone:Read` and `DNS:Edit` for the wildcard route's zone.
Publish `*.jot.moyn.dev` as above.

**PASS:**
- The generated wildcard site contains `dns cloudflare
  {env.SANDCASTLE_ROUTE_DNS_CLOUDFLARE_API_TOKEN}` and no `on_demand` directive;
  an exact route in the same Caddyfile still contains `on_demand`.
- `/usr/bin/caddy list-modules` in the appliance includes the Cloudflare DNS
  provider, while a redeploy without the flag returns to the stock build.
- Two previously unseen subdomains both complete their first TLS handshake
  without creating per-host certificates. `openssl s_client` shows the same
  certificate with a `*.jot.moyn.dev` SAN for each.
- The Auth App environment contains the normalized `*.jot.moyn.dev` allowlist;
  an unlisted wildcard Route retains `on_demand` TLS.
- `/etc/sandcastle/auth-app/route-dns.env` is mode `0600`, contains only the
  route DNS token, and is empty after redeploying without the option.

### Route discovery — `sc route` and `GET /api/routes/config` — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

A Tenant cannot derive the route base domain or the CNAME target from anything
they can see, so the install reports both: `GET /api/routes/config` (token-gated)
returns `{enabled, ingress, baseDomain, cnameTarget}`, and bare `sc route` renders
it. The operator declares the front door with `--route-cname-target`; it is
inferred only when the Auth Hostname is itself ACME-served by the appliance (a
Cloudflare-tunnelled Auth Hostname is never used as a route target — the tunnel
carries login only).

**PASS:**
- `sc route` on an install **with** routes prints the tenant's auto-hostname
  pattern (`<name>.<tenant>.<base>`) and, when a target is known, the literal
  record `CNAME app.example.com -> <front-door>`; with no target declared it says
  to ask the admin rather than naming a wrong host.
- `sc route` warns `*.<tenant>.<base> does not resolve` when the wildcard is
  missing — the case where a publish otherwise succeeds and then sits at
  `awaiting-dns` with no explanation.
- `sc route` on an install **without** route ingress prints "not available on
  this install" plus the admin fix (`--route-ingress acme` / `acme-proxied`),
  instead of a bare 501.
- `sc route publish`/`status` append the exact CNAME line whenever the resulting
  route is `awaiting-dns`.
- The signed-in web page at the Auth Hostname shows the same facts under
  *Publish a public route*, and omits the section entirely where routes are off.

### Variant — routes behind an existing edge (`--route-ingress acme-proxied`) — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

When the Incus host's `:80/:443` are already held by another appliance (a shared
`sc-edge` fronting unrelated vhosts), `--route-ingress acme` cannot bind them.
`--route-ingress acme-proxied` enables Public Routes **without** adding the
`http`/`https` proxy devices: route TLS is still terminated by the appliance's
Caddy (on-demand Let's Encrypt, `/api/routes/ask` gate), and an **SNI proxy** on
the port-owning box forwards the handshake untouched to the appliance's bridge
address. The front must not terminate TLS for route hostnames — the certificate
lives in the appliance.

**PASS (✅ validated live on `big`/`obelix` 2026-07-21 — login on Cloudflare
`obelix.thieso2.dev`, routes under the same domain via `sc-edge`):**
- Redeploying the cloudflare-login appliance with `--route-ingress acme-proxied`
  leaves `incus config device list` at `root/eth0/incus-socket` (**no** `http`/
  `https` devices), writes the coexistence Caddyfile with the global
  `on_demand_tls { ask … }` block, and keeps login serving (`/` → 200 throughout).
- `sc route` stops returning the 501 no-route-ingress error and lists routes.
- With a caddy-l4 **listener wrapper** on `sc-edge` importing the Auth App's
  generated fragment (`import /etc/caddy/sandcastle/*.caddy` inside `layer4`,
  the front still binding `:80`/`:443` itself), and `:80` catch-all proxied to
  the appliance:
  `sc route publish work:test --port 8099 --hostname something.obelix.thieso2.dev`
  → `curl https://something.obelix.thieso2.dev/` returns the app body with a real
  **Let's Encrypt** cert (`CN=something.obelix.thieso2.dev`), `http://…` → **308**
  to https, and `sc route list` reports `live`.
- **Auto-hostnames work through the same wildcard**: `sc route publish work:test2
  --port 8099` (no `--hostname`) → `https://test2.thieso2.obelix.thieso2.dev`,
  live, real Let's Encrypt cert. A DNS wildcard matches multi-label names
  (RFC 4592), so `*.<base>` covers `<name>.<tenant>.<base>` — but the SNI front's
  pattern must match **any depth** below the base domain, or default publishes
  fall through to the front's own Caddy.
- The ask-gate still holds through the SNI front: an unregistered host under the
  same wildcard (`https://nope.obelix.thieso2.dev/`) fails the handshake with a
  TLS internal error — no certificate is issued.
- The front's own vhosts are unaffected (`big.thieso2.dev` 200, `grafana.` 302,
  `prometheus.` 401 basicauth) — nginx does the `http→https` redirect for them
  itself, since a Caddy on a non-standard `https_port` would put `:8443` in the
  `Location` header.
- **Pin the appliance IP** (`incus config device set <instance> eth0 ipv4.address
  <ip>`) before pointing the front at it; the bridge lease is otherwise free to
  move on restart and the SNI upstream would go stale.

### The front's SNI list is generated, not maintained (`--route-front`) — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

A shared front must know which hostnames to forward, and only the Auth App knows
— it is where Routes are published. Deploy with `--route-front <project>/<instance>`
and every Caddyfile regeneration also renders `/etc/caddy/sandcastle/<prefix>.caddy`
into that instance over the Incus admin socket the appliance already holds, then
runs `caddy reload` there. The front imports the directory once; one file per
install, named by install prefix, with a per-install matcher name
(`sandcastle_<prefix>`) so several sandcastles can share one front.

**PASS (✅ validated live on `big`/`obelix` 2026-07-21):**
- `sc route publish work:test2 --port 8099 --name frontloop` → within seconds the
  fragment on `sc-edge` gains `frontloop.thieso2.obelix.thieso2.dev`, and
  `curl https://frontloop.thieso2.obelix.thieso2.dev/` returns the app body —
  **no edit on the front**.
- `sc route delete … --yes` → the hostname disappears from the fragment.
- A **custom** hostname works the same way with no wildcard involved: a route on
  `brain.moyn.dev` (tenant `skorfmann`) is forwarded by SNI and served with a
  real Let's Encrypt cert issued inside the appliance.
- The front's own vhosts are untouched throughout (`big.thieso2.dev` 200,
  grafana 302, prometheus 401).
- A front that is down must not fail a publish: the Route still serves from the
  appliance, the failure is logged, and the 5-minute reconcile re-delivers.
- **Don't** try to invert this into "forward everything except the front's own
  vhosts": an empty caddy-l4 route (`route @edge_local { }`) does **not** hand
  the connection back to the HTTP app — every local vhost broke with a TLS
  handshake failure until the config was rolled back (caught live 2026-07-21).

### Non-interactive / hermetic variant (`scripts/e2e-route.sh`) — ⛔ deprecated — not part of the e2e; Machine Tunnels replace them

> ⛔ **Deprecated.** Public Routes are superseded by Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`, see "Machine publication lifecycle"). Kept for reference; not run in the e2e.

The live check above needs public DNS + inbound `:80/:443` + real Let's Encrypt.
For CI, deploy the appliance in **hermetic route-TLS mode** so the *entire chain*
runs on a LAN with no public dependencies:

```bash
sc-adm auth-app deploy … \
  --route-ingress acme --route-base-domain routes.test \
  --route-tls internal \        # route sites use Caddy's self-signed CA (no ACME/DNS)
  --debug-device-user <tenant>  # headless token via /debug/device/approve

SANDCASTLE_REMOTE=<remote> SC_AUTH_HOST=https://<auth-host> \
SC_ROUTE_BASE_DOMAIN=routes.test SC_HOST_IP=<host-ip> \
  scripts/e2e-route.sh
```
The script mints a tenant token via the debug device flow (no browser), launches a
machine running an app on `:3000`, publishes a route, and reaches it with
`curl --resolve <host>:443:<host-ip> -k` — asserting: the route serves the app
body, the Caddyfile gained the site, a `scroute-…` proxy device exists, **the
reconcile follows an IP change** (step 5b: new static lease + reboot → the
device's `connect` re-points and the route serves again, #114), the
`/api/routes/ask` gate returns **403** for an unknown host, and delete removes
everything. **PASS:** `ALL PASS — sc route non-interactive e2e`.

`--route-tls internal` is **test-only** (hidden flag / `SANDCASTLE_ROUTE_TLS=internal`);
production uses on-demand Let's Encrypt except for wildcard routes on an install
with operator-configured route DNS-01. The internal-TLS mode swaps the cert
issuer but exercises the same ingress → Caddy → proxy-device → machine plumbing; the
real-LE issuance path is covered by the live run above.

---

## Phase 8 — Tenant DNS via CoreDNS (queried at the sidecar tailscale IP) ✅
The tenant sidecar's CoreDNS serves the `<suffix>` zone (`/etc/coredns/zones/db.e2etest`).
Machine A-records live there; query CoreDNS at the **sidecar's tailscale IP** — that's the
address the split-DNS will be served on to tailnet clients later.

```bash
TSIP=$(incus exec big:sc2-$TENANT --project sc2-$TENANT -- tailscale ip -4 | head -1)
# register machine A-records + bump SOA serial + reload (now auto-registered by the auth-app reconciler within seconds of the lifecycle event (5-minute backstop); manual step optional)
incus exec big:sc2-$TENANT --project sc2-$TENANT -- bash -c '
  Z=/etc/coredns/zones/db.e2etest
  grep -q "^'$NAME' " $Z || echo "'$NAME' IN A '$VM_IP'" >> $Z
  sed -i "s/ SOA ns.e2etest. hostmaster.e2etest. [0-9]*/ SOA ns.e2etest. hostmaster.e2etest. 2/" $Z
  systemctl restart coredns; command -v dig >/dev/null || apt-get install -y -qq dnsutils'
# verify resolution AT THE TAILSCALE IP
incus exec big:sc2-$TENANT --project sc2-$TENANT -- dig @$TSIP $NAME.e2etest +short
```
**PASS (✅ validated):** `ns.e2etest → 10.249.0.3`, `web.e2etest → 10.249.0.211`,
`e2eweb.e2etest → 10.249.0.196` — correct IPs resolve at the CoreDNS tailscale IP.
> Note: the split-DNS binding over tailscale is future work; the e2e checks CoreDNS
> resolves the right IPs at its tailnet address.
> ⚠️ Machine A-records are **added manually** above — auto-registration on machine
> create is not built yet.

---

## Phase 8b — Install the tenant CA into local trust (Linux vs macOS) ⚠️
For the **private** HTTPS path (a tenant-CA-signed cert, as opposed to the public
Let's Encrypt cert from `sc-edge` in Phase 7), the client must trust the tenant CA.
The sandcastle utility installs it with **`sc trust install <tenant>`**
(`internal/localtrust`), and the mechanism **differs by OS**:

- **Linux:** writes the CA PEM into the distro's anchors directory and refreshes the
  bundle, detected by which anchors directory exists:
  - Arch: `/etc/ca-certificates/trust-source/anchors/<name>.crt` + `update-ca-trust`
  - Fedora/RHEL: `/etc/pki/ca-trust/source/anchors/<name>.crt` + `update-ca-trust`
  - openSUSE: `/etc/pki/trust/anchors/<name>.crt` + `update-ca-certificates`
  - Debian/Ubuntu (default): `/usr/local/share/ca-certificates/<name>.crt` + `update-ca-certificates`

  **PASS (Arch):** `trust list | grep -i sandcastle` shows the CA after install.
- **macOS:** `security add-trusted-cert -r trustRoot -k ~/Library/Keychains/login.keychain-db <ca.pem>`
  (system-wide uses `/Library/Keychains/System.keychain`). Uninstall:
  `security delete-certificate -c <trust-name>`.

```bash
sc trust install $TENANT            # installs the tenant CA into the OS trust store
sc trust install $TENANT --dry-run  # preview the per-OS plan without changing trust
```
**PASS (target):** after install, `curl https://<machine>.<suffix>/` over the private
tenant path validates **without `-k`**.

**v2 (ADR-0011):** the tenant CA is now issued by the **sidecar leaf signer**
(`sandcastle-admin sidecar tls-sign`), and `sc login` **auto-installs** it — the
v2 login branch fetches `http://<tenant .3>:9443/tls/ca` over the tenant subnet
route and installs it into the local trust store, naming the entry after the
CA's CN (`Sandcastle <suffix> tenant CA`) so same-named tenants of different
installs don't collide. The public `sc-edge` path in Phase 7 needs **no** CA
install (Let's Encrypt is already trusted).

> ✅ **Runs unprivileged** (fixed 2026-07-09, [#56](https://github.com/moyn-dev/sandcastle-incus/issues/56); validated on `majestix`).
> The system trust directory is root-owned but `sc` is a user command, so
> `internal/localtrust` escalates **only the two privileged operations** — writing
> the CA into the anchors directory and running the refresh command
> (`update-ca-certificates` / `update-ca-trust`) — via `sudo`, and only after the direct attempt is
> refused. Everything else keeps running as the invoking user, so `$HOME` (and the
> Sandcastle login config in it) stays reachable. `sudo` may prompt for a password.
>
> Note `update-ca-certificates` lives in `/usr/sbin`, absent from an unprivileged
> `PATH`, so exec reports *not found* rather than *permission denied*; both are
> treated as privilege symptoms and retried under `sudo`.
>
> Before the fix an ordinary `sc login` printed
> `Note: tenant CA trust install failed: … permission denied` and carried on, and
> the follow-up it suggested could not work either — `sc trust install` hit the
> same permission error, while plain `sudo sc trust install` failed with
> `… (log in first)` because sudo resets `$HOME`. Only `sudo -E` worked. Now:
>
> ```bash
> sc trust install e2edns          # rc=0, escalates internally
> curl -so /dev/null -w '%{http_code} verify=%{ssl_verify_result}\n' https://web.default.castle/
> # → 200 verify=0
> ```

> ✅ **`sc trust uninstall` removes what install wrote** (fixed 2026-07-09, [#61](https://github.com/moyn-dev/sandcastle-incus/issues/61)).
> A v2 trust entry is named after the tenant's DNS **suffix**
> (`Sandcastle <suffix> tenant CA`) — the signer's CN — on both the install and
> the uninstall path, so the filenames match. Previously uninstall derived the
> name from the tenant, targeted a file that never existed, removed nothing and
> reported success. An uninstall that finds nothing now says so:
> `No trusted CA named "…" was installed; nothing to remove.`
>
> The trust plan is **install-scoped** ([#60](https://github.com/moyn-dev/sandcastle-incus/issues/60)):
> two installs can hold a same-named tenant with different suffixes, so an
> unscoped lookup could name the other install's CA.

---

## Phase 8c — Machine HTTPS ingress: Caddy + per-machine tenant leaf (ADR-0011) ✅

Every v2 machine terminates HTTPS locally with Caddy, using a per-machine leaf
signed by the tenant CA. The **sidecar** runs `sandcastle-admin sidecar tls-sign`
on `<tenant .3>:9443` — it self-generates the tenant CA on first start (key stays
on the sidecar) and signs leaves for names in its zone. The **default-profile
cloud-init** installs Caddy, fetches this machine's leaf (`GET
/tls/leaf?fqdn=<fqdn>` → `{cert,key}`) *before* starting Caddy, and serves:
HTTP→HTTPS redirect, everything reverse-proxied to `localhost:3000` (Host
preserved, so `*.<machine>` vhosts). No file routes. Caddy runs as the `caddy`
user (ADR-0031).

```bash
# On a fresh machine, from any tailnet-connected client (CA already trusted by sc login):
curl -sS https://<machine>.<project>.<suffix>/            # 502 until an app listens on :3000;
                                                         # 200 once it does. No -k either way —
                                                         # TLS always chains to the tenant CA.
curl -sI  http://<machine>.<project>.<suffix>/ | head -1  # 308 → https (redirect)
curl -so /dev/null -w '%{http_code}\n' https://<machine>.<project>.<suffix>/_h/  # 502 (no file route;
                                                         # proxied like any path)
curl -sS https://foo.<machine>.<project>.<suffix>/         # wildcard vhost → :3000
```

Server-side sanity (no client trust needed):

```bash
# signer up + CA CN is suffix-scoped
incus exec sidecar --project <infra> -- systemctl is-active sandcastle-tls-sign
incus exec sidecar --project <infra> -- openssl x509 -in /etc/sandcastle/ca/ca.crt -noout -subject
#   → CN=Sandcastle <suffix> tenant CA
# leaf SANs cover the machine + wildcard
incus exec <machine> --project <default> -- openssl x509 -in /etc/sandcastle/tls/cert.pem -noout -ext subjectAltName
#   → DNS:<machine>.<project>.<suffix>, DNS:*.<machine>.<project>.<suffix>
# Caddy runs as caddy and can read only its keys (ADR-0031)
incus exec <machine> --project <default> -- ps -o user= -C caddy                 # → caddy
incus exec <machine> --project <default> -- stat -c '%U:%G %a' /etc/sandcastle/tls/key.pem  # → root:caddy 640
# --refresh leaves a stopped Caddy stopped
incus exec <machine> --project <default> -- sh -c 'systemctl stop caddy; sandcastle-caddy-setup --refresh; systemctl is-active caddy'
#   → inactive   (then: systemctl start caddy)
# the Caddy Owned Marker freezes the Caddyfile
incus exec <machine> --project <default> -- sh -c 'touch /etc/sandcastle/caddy.owned; echo "# mine" >> /etc/caddy/Caddyfile; sandcastle-caddy-setup --refresh; tail -1 /etc/caddy/Caddyfile; rm /etc/sandcastle/caddy.owned; sandcastle-caddy-setup --refresh'
#   → # mine     (the last refresh renders the platform Caddyfile again)
```

**PASS (validated 2026-07-08 on idefix `ct2`):** signer self-generated
`Sandcastle idefix tenant CA`; `ct2` fetched a leaf with SANs
`[ct2.default.idefix, *.ct2.default.idefix]`; Caddy served valid HTTPS chained to
the CA (no `-k`), 308-redirected HTTP→HTTPS, proxied to `:3000`, vhosted
`*.ct2.default.idefix`, and (at the time) `/_r` browsed `/` while `/_w` browsed
`/workspace`. The file routes were later scoped to `/_h`→`$HOME` (+ `/_w`), which
also dropped the `/`-root bind-mount workaround, and later still removed with
Caddy moved off root (ADR-0031).

> This phase is the **Machine Private Hostname** contract (Tenant CA leaf
> fetched from the sidecar) — every machine runs it. A machine with public
> names (a Project Domain, or `--hostname`) runs the same Caddy with one extra
> site block per name against a Let's Encrypt certificate the Auth App pushes —
> that is **Phase 12** (ADR-0027/0028), which also re-runs this phase as its
> private-name regression check.

### Phase 8c-bare — `sc create --bare`: HTTPS and hostname, nothing else ✅

`sc create --bare <machine>` creates a machine that boots with its canonical
Machine Private Hostname and a Caddy serving its tenant-CA leaf, and with **no
login user, no SSH key and no sshd**, and joining **none of the project's shared
storage**. Mechanically it keeps the project's `default` profile (bridge NIC,
root disk, the `/.sc` layers) and overrides two things at the **instance** level:
`cloud-init.user-data`, and the `home`/`workspace` disks, masked with Incus's
device-inhibit type (`type: none`) so they are not mounted whatever the profiles
say. `/.sc/platform` is deliberately NOT masked — the boot shims source
caddy-setup from it. The masks also make the homeshare migration a no-op on bare
machines: an appended `homeshare` profile loses to the instance-level mask. The FQDN domain
and signer URL are read back off that same default profile, so a bare machine can
never disagree with its project about the tenant's zone. It bakes the same
`sandcastle-generalize` / `sandcastle-caddy-setup` boot shims as every other
machine, so `/.sc` platform-payload updates reach it too (ADR-0022).

```bash
sc create --bare web
# → Machine <tenant>@<remote>:default:web created (container, image images:debian/13/cloud).
#   HTTPS: https://web.default.<suffix>   (Caddy with the tenant-CA leaf, …)
#   Bare: no login user, no sshd — `sc connect` will not work; …

# HTTPS works exactly as in Phase 8c (no -k: chains to the tenant CA)
curl -so /dev/null -w '%{http_code}\n' https://web.default.<suffix>/     # 502 until :3000 listens
incus exec web --project <default> -- openssl x509 -in /etc/sandcastle/tls/cert.pem -noout -ext subjectAltName
#   → DNS:web.default.<suffix>, DNS:*.web.default.<suffix>

# sc connect works — it detects the bare machine and execs a shell as root
sc c web -- 'hostname -f; id -un'
#   → Connecting: incus exec web as root (bare machine — no user, no sshd)
#     web.default.<suffix>
#     root
sc ls                                       # → TYPE column reads "CT (bare)"
sc fix web                                  # → refuses: nothing interactive to fix

# …and nothing else is there
sc incus exec web -- sh -c 'getent passwd | grep -c :2000:; systemctl is-active ssh'
#   → 0 UID-2000 users; ssh inactive (or no such unit)
sc incus exec web -- hostname -f            # → web.default.<suffix>

# no shared storage: the only volume mount left is the read-only /.sc/platform
sc incus exec web -- df --output=target | grep -E '^/(home|workspace)$'   # → no match
sc incus config device show web
#   → home: {type: none}, workspace: {type: none}   (masks, not mounts)
```

**PASS criteria:** the machine leases an IP and registers DNS like any other
machine (the reconciler reads Incus state, not machine contents); `hostname -f` is
the canonical FQDN; Caddy serves a leaf with the machine + wildcard SANs; `df`
shows neither `/home` nor `/workspace` (but still `/.sc/platform`); there is
no UID-2000 user, no `~/.ssh`, and nothing listening on `:22`; `sc connect web`
opens an Incus exec session as root (never an SSH attempt, never a timeout) and
still forwards a trailing `-- command`; `sc fix web` refuses with a reason; and
`sc list` marks the row `CT (bare)` with `"bare": true` in the JSON. A project whose default profile carries no FQDN/signer must
**refuse** the create (naming `sc project create <name>` as the fix), not launch a
machine with no certificate and no way in.

**PASS (validated 2026-08-07 on obelix `builder:tubu6`):** `home` and `workspace`
came up as `type: none` and `df` showed neither, with `/.sc/platform` and
`/.sc/local` still mounted; Caddy served a leaf with SANs
`[tubu6.builder.obelix, *.tubu6.builder.obelix]` — 502 over HTTPS with no `-k`
(nothing on `:3000` yet) and 308 on HTTP; `getent passwd` had no UID-2000 user
and `ssh` was inactive; `hostname -f` was `tubu6.builder.obelix`; and
`sc c tubu6 -- '…'` opened an Incus exec session as root, printing
`Connecting: incus exec tubu6 (bare machine — no sshd)`. Detection also caught
`tubu`, created before the marker key existed, via its userless cloud-init.

---

## Phase 9 — Unattended login without GitHub ✅
Two short-circuits bypass the GitHub browser step for CI. **Prefer the simulated-auth
path** (Phase 9a): it needs no real OAuth app at all, is token-gated, and works for any
username. The older `--debug-device-user` hack (Phase 9b) is single-user and untoken.

> **`sc login` behavior (2026-07-04, validated live on the `igel` real deployment):**
> - **Idempotent.** With a saved CLI Auth Token for the same auth host that the
>   auth-app still accepts (`GET /api/tenants`) and an enrolled remote that
>   responds, `sc login` prints `Already logged in at …` and exits — no browser,
>   no new device code. `--force` re-authenticates.
> - **Tailnet precheck.** Unless `--skip-setup` is given, login REFUSES to start
>   the device flow when the machine is not a tailnet node (tailscale missing,
>   logged out, or stopped) — e2e clients must `tailscale up --accept-routes`
>   **before** `sc login`, or pass `--skip-setup`.
> - **Layered routing diagnosis.** The post-login verification prints one ✓/✗
>   line per layer (tailscale up → accept-routes → route offered/primary → probe
>   egresses via the client's own tailnet address) and halts with advice specific
>   to the first broken layer — including the "answered via local address …, NOT
>   the tailnet" case that catches overlapping local networks.

### Phase 9a — Simulated GitHub (recommended) ✅
If the auth-app was deployed with `--simulate-github-token` (Phase 1), one command does
the whole device login offline — no browser, no GitHub, no OAuth app:

```bash
rm -rf ~/.config/sandcastle/$TENANT
./bin/sc login https://$PUBIC_URL --simulate-token "$SIMULATE_TOKEN" --as thieso2 --skip-setup
```
`--simulate-token` drives `/oauth/github/simulate` (token-gated, constant-time compare),
which auto-allowlists `--as <user>`, approves the pending device code, and mints the
session. The auth-app then **provisions the v2 tenant directly** over its mounted host
socket (`EnsurePersonalTenant` → `ensurePersonalTenantV2` → `CreateTenantV2`).

**PASS (✅ validated on vm-thieso, 2026-07-03):** login output ends with `v2 tenant
thieso2 is ready.`, `Approved as thieso2.`, and `Remote "sandcastle-thieso2" enrolled.`
The tenant sidecar (CoreDNS + Tailscale) comes up on **stock `images:debian/13` pulled
from the remote** — no cached image, no `sandcastle/base`. `--skip-setup` skips the
client-side `RunPostLoginSetup` (DNS/trust/`tailscale up`).

### Phase 9b — Legacy `--debug-device-user` short-circuit ✅
The older hidden URL `/debug/device/approve`, enabled when the auth app runs with
`--debug-device-user <gh-user>`; `sc login --debug-approve` uses it. Single fixed user,
not token-gated — kept for back-compat.

```bash
# TEMPORARILY enable on the auth app (revert after!):
incus exec big:sc2-auth-app --project sc2-infra -- bash -c \
  "sed -i \"s/^SANDCASTLE_AUTH_DEBUG_DEVICE_USER=.*/SANDCASTLE_AUTH_DEBUG_DEVICE_USER='thieso2'/\" /etc/sandcastle/auth-app/env && systemctl restart sandcastle-auth-app"

rm -rf ~/.config/sandcastle/$TENANT
./bin/sc login https://$PUBIC_URL --debug-approve --skip-setup

# ALWAYS revert (security):
incus exec big:sc2-auth-app --project sc2-infra -- bash -c \
  "sed -i \"s/^SANDCASTLE_AUTH_DEBUG_DEVICE_USER=.*/SANDCASTLE_AUTH_DEBUG_DEVICE_USER=''/\" /etc/sandcastle/auth-app/env && systemctl restart sandcastle-auth-app"
```
**PASS (✅ validated):** `--debug-approve` auto-approves (no browser); same provisioning
path and end state as Phase 9a.

> ✅ **CIDR allocation (fixed).** Provisioning now derives occupancy with
> `tenant.CIDRAllocationInputs`, which scans **all** managed projects and reads the
> CIDR from both v1 (`kind=tenant`) and v2 (`kind=infra`, `user.sandcastle.v2.cidr`)
> tenants — so a new tenant never reuses another tenant's `/24`, and re-provisioning
> an existing tenant **reuses its own** `/24` (idempotent; via `PreferredCIDR`).
> Earlier this path allocated the pool's first `/24` every time and collided
> (`dnsmasq: failed to create listening socket for <gw>: Address already in use`).
> Still keep the broker and auth-app pools from overlapping **v1** or each other
> (broker `10.249.0.0/16`, auth-app a distinct clean range like `10.250.0.0/16`):
> the allocator sees tenant-owned bridges, not arbitrary foreign/orphaned ones.

---

### Phase 9c — OIDC browser login beside GitHub (opt-in) 🚧 not yet run
Deploy (or redeploy) the auth-app with `--oidc-issuer <issuer> --oidc-client-id <id>
--oidc-display-name Ring --bootstrap-oidc-admin <key>=<email>`, with the client's
redirect URI set to `https://$PUBIC_URL/oauth/oidc/callback`.

```bash
curl -s https://$PUBIC_URL/login | grep -E 'login/(oidc|github)'
curl -s -o /dev/null -w '%{redirect_url}\n' https://$PUBIC_URL/login/oidc
```

**PASS:** `journalctl -u sandcastle-auth-app` shows `OIDC login: provider <issuer> ready`.
`/login` lists "Sign in with Ring" and (with GitHub credentials) "Sign in with GitHub".
`/login/oidc` redirects to the provider's authorize endpoint with `state`, `nonce`,
`code_challenge_method=S256` and the callback `redirect_uri`. `sc login https://$PUBIC_URL`
opens the device page, which sends a signed-out browser to `/login?next=/device?...`;
signing in at the provider as the bootstrap admin returns to the device page and approves
the login. `/admin/allowlist` shows the admin's email as `(bound)`. Without OIDC flags,
`/login` and `/login/oidc` answer 404 and the device page still redirects to `/login/github`.

## Phase 8d — Base images from a running machine (`sc image`) ✅

Turn a hand-customized machine into a reusable base, no image build recipe
(ADR-0019). Save snapshots the rootfs only — the shared `/home` and `/workspace`
volumes are attached devices and are excluded by `incus publish`.

```bash
# customize a machine however you like, then:
sc image save <machine> <name>          # snapshot rootfs → local base alias (machine keeps running)
sc image list                           # NAME / FINGERPRINT / SIZE / SOURCE / CREATED
sc create <new> --image <name>          # launch a fresh machine from the base (fast: packages baked)
sc image rm <name>                      # delete the base
```

Children are generalized on first boot (`sandcastle-generalize`, before sshd):
fresh SSH host keys + machine-id, stale TLS leaf dropped, and the source's
open list (`/etc/sandcastle/ports.d`) and forwarder name
(`/etc/sandcastle/forwarder/machine.env`) removed; the caddy-setup then
re-fetches a leaf and rewrites `machine.env`/Caddyfile for the new FQDN, and
forwarder-setup opens the child's own default port and names it (ADR-0037).
**PASS:** a child of a machine with `sc-port open 8123` lists only its default
port, and its `/etc/sandcastle/forwarder/machine.env` names the child.
Both `/usr/local/sbin/sandcastle-generalize` and `…/sandcastle-caddy-setup` are
stable `/.sc` **boot shims** (ADR-0022): the script bodies live in the platform
payload (`/.sc/platform/sbin/machine-generalize`, `…/sbin/caddy-setup`) and
update centrally; the shim waits briefly for the volume mount (VM virtiofs can
lag early cloud-init) then fails safe. **PASS:** on a fresh machine both sbin
files contain the `Sandcastle /.sc shim` marker (not the script bodies), and
`systemctl is-active caddy` still comes up serving the machine's HTTPS.

**PASS (validated 2026-07-08 on obelix):** planted a rootfs marker on `test`,
`sc image save test mybase` → 309.7 MB image (re-save replaced it idempotently),
`sc create probe --image mybase` launched in ~11 s. `probe` carried the marker,
got a fresh SSH host key + its own `probe.default.obelix` FQDN and `probe.*` TLS
leaf; the corrected machine-id reset was validated live (old→new random id).

---

## Phase 8e — Dev Image: `sc create --image <dev-alias>` provisioning ⚠️

Validates the third Machine Template (`images/dev/Dockerfile`, `FROM
ubuntu:26.04` — a distinct OS lineage from `base`/`ai`'s Debian) end to end: a
batteries-included interactive shell, no public HTTPS ingress. `<dev-alias>`
is whatever alias the operator built/uploaded to (by convention
`sandcastle/dev:latest`, `SANDCASTLE_DEV_IMAGE`) — `--image dev` only works
verbatim if an operator happens to publish under the literal alias `dev`.
`DefaultDevImageAlias` (`images:ubuntu/26.04`) is the zero-build fallback, the
same pattern `base`/`ai` use — **verified 2026-08-12** to exist on the public
`images:` remote (`incus image list images: ubuntu` lists `ubuntu/26.04` and
`ubuntu/26.04/cloud`, x86_64 and aarch64; a Sandcastle machine needs the
`/cloud` variant, which carries cloud-init).

```bash
sc create devbox --image <dev-alias>
sc c devbox
```

### 8e.0 — Building the image (two paths, two image *types*)

**PASS — the in-project build (`mise run image:dev:build-in-project`,
`scripts/build-image-in-project.sh`):** builds in a throwaway machine in a
Sandcastle project on the host — native host architecture, no docker on the
operator's machine, no GHCR — and publishes with `sc image save`, which yields
a **system-container** image (systemd as PID 1). Verify:
- `sc create` for the build machine prints `Dev Image: no Caddy/TLS ingress —
  SSH only.` (the script sets `SANDCASTLE_DEV_IMAGE` to the base image for that
  call so Caddy is never installed into, and so never baked into, the template).
- After the run, `sc image list` in the build project shows the alias, and the
  build machine is gone (unless `--keep`).
- On a machine created from the published image: `ps -p 1 -o comm=` → `systemd`,
  and the login user exists with a home populated from `/etc/skel` (proving
  `provision.sh clean` removed the build machine's own account rather than
  shipping it, which would make cloud-init skip user creation on the child).

**Known trap — `build-remote` produces the wrong image type.** `mise run
image:dev:build-remote` publishes to GHCR and imports with `incus image copy
ghcr:… --alias …`, which yields an **OCI** image. Incus runs OCI images as
application containers: PID 1 is the image's entrypoint, **systemd never boots**,
so sshd/caddy/anything unit-driven is dead on arrival, and launching one makes
Incus re-pull layers from ghcr.io. `build-remote` is for registry distribution,
not for producing machine images. **PASS:** `incus image info <alias>` reports
`Type: container` (not `oci`) for any alias machines are created from.

**PASS — shell/toolchain (spec B2/B4/B5):**
- `echo $SHELL` / `getent passwd $(whoami)` → `/bin/zsh` (also the image's own
  root/system default, belt-and-braces alongside the profile's independent
  `shell: /bin/zsh`).
- Prompt is one line: `user@fqdn:` left-aligned, `>` green on success / red
  after a failing command; directory + git branch right-aligned, branch
  colored by dirty/clean state (the wish's verbatim `starship.toml`).
- `fd`, `rg`, `gh`, `make`, `git` all resolve on `$PATH`.
- `mise ls` shows `go`/`node`/`herdr`/`starship` already installed (pre-resolved
  at build time — no first-boot network fetch).
- `ping -c2 <gateway>` **as the login user** succeeds. Regression guard: Ubuntu
  ships no `cap_net_raw` on `/usr/bin/ping`, and systemd's default
  `-net.ipv4.ping_group_range = 0 2147483647` silently fails in an unprivileged
  container (gid unmapped → `EINVAL`, swallowed by the `-`), leaving
  `65534 65534` and "missing cap_net_raw+p capability or setuid?".
  **PASS:** `sysctl -n net.ipv4.ping_group_range` → `0 65534`, from the image's
  `/etc/sysctl.d/99-sandcastle-ping.conf`.

**PASS — AI CLI tooling (spec B6):**
- `claude --version` and `codex --version` resolve; `~/.claude/skills`
  is populated from `mattpocock/skills`.
- `gemini` does **not** resolve — confirms the intentional non-parity with
  `ai` (the dev image installs Claude Code + Codex only).

**PASS — both status-line artifacts render/exist (spec B7/B8):**
- Claude Code: the wish's synthetic-payload command against
  `~/.claude/statusline-command.sh` produces the documented one-line output
  (model name, 10-segment context bar colored green/yellow/red, `~`-relative
  cwd, git branch, both rate-limit segments with the reset clock in local
  `HH:MM`). Requires a Nerd Font in the terminal for the folder (U+F07C) and
  branch (U+E0A0) glyphs — without one they render as placeholder boxes, not
  an error.
  ```sh
  echo '{
    "model": {"display_name": "Opus 5"},
    "context_window": {"used_percentage": 42.3},
    "workspace": {"current_dir": "'"$HOME"'"},
    "rate_limits": {
      "five_hour": {"used_percentage": 18, "resets_at": 1786000000},
      "seven_day": {"used_percentage": 73}
    }
  }' | ~/.claude/statusline-command.sh
  ```
- Codex: `~/.codex/config.toml` exists and its `[tui] status_line` stanza
  lists `model-with-reasoning`, `context-used`, `current-dir`, `git-branch`,
  `five-hour-limit`, `weekly-limit` — Codex has no command-hook status line
  (no config key runs an external script), so this is a static config
  selection, not a script to invoke. **Capability gaps, verified from
  Codex source, not faked:** `context-used` is percentage-only (no bar, no
  color ramp); `five-hour-limit`/`weekly-limit` are documented as
  **remaining**, not used; neither has a reset-time field.

**PASS — git identity self-populates (spec B9):**
- Fresh machine, before any `gh auth login`: `git config --global
  user.email` is empty; `git config --global --get-regexp 'alias\.'` already
  lists the baseline (`co`, `br`, `st`, `last`, `unstage`, `amend`).
- `gh auth login` (interactive; credential goes to `gh`'s own storage — OS
  keyring where available, 0600 file fallback — never a plaintext token file,
  never co-located with `~/.ssh/`), then a new shell: `git config --global
  user.name`/`user.email` populated from `gh api user`. (A Kitchen Box is
  different: its token is the Kitchen's installation token, which cannot read
  `/user`, so its git identity comes from `GH_GIT_NAME` and `GH_GIT_EMAIL`,
  Phase 19.)
- Change `user.email` by hand, run `gh auth login` again: unchanged
  (idempotent — the hook only fires when *both* values are unset).

**PASS — no ingress, no tailnet, no SMB surface (spec B8/§Ground truth,
acceptance scenarios 6-7):**
- No Caddy process on the machine, no TLS leaf fetched, no answer on `:443`
  for its private hostname — `sc create`'s own output says so
  (`CreateMachineV2Result.DevImage` messaging: "Dev Image: no Caddy/TLS
  ingress — SSH only."). The machine keeps its login user, SSH key, and sshd
  (unlike `--bare`); its private hostname still resolves in DNS and `sc c`/
  `incus exec` still reach it.
- Not visible in `tailscale status` from another tenant machine; `smbclient
  -L` against its IP fails to connect (dev never installs Tailscale/Samba —
  satisfied by omission from the Dockerfile, no dedicated check needed beyond
  confirming the packages are absent).

**PASS — agent forwarding (spec B1) is the same PASS criterion as Phase 6's
"Forwarded SSH agent survives multiplexers"** (no new mechanism — the shim
ships via the profile/payload, image-agnostic): `ssh -A` in, `herdr pane
split`, `ssh-add -l` in the new pane, `herdr pane close`, close the original
SSH connection, reconnect fresh, `herdr attach`, confirm `ssh-add -l` (and an
agent-dependent op, e.g. `git fetch` over SSH) still works in the reattached
pane.

**Not validated live in this repo's sandbox** (no Docker daemon, no live
Incus, no authenticated Codex/gh session available where this doc was
written): an actual image build, the herdr/agent-forwarding reattach
protocol on a real Dev Image machine, and live rendering of both status
lines. Verified instead, at the source level: `go build ./...`/`go vet
./...`/`go test ./...` (including `images/dev/statusline_test.go` and
`images/dev/install_ai_cli_tools_test.go`) pass; the Codex `status_line`
identifiers and remaining-vs-used rate-limit semantics were confirmed
against `openai/codex@main`'s own source
(`codex-rs/core/config.schema.json`,
`codex-rs/tui/src/bottom_pane/status_line_setup.rs`), not a live Codex
session — see `implementation-notes.md`.

---

## Phase 8f — The Kitchen's Box image (`images/box`, #255) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ gutemine by hand, in part (2026-12-06)

Builds the image a Kitchen Box starts from, in a project of the enrolled
client, and checks that a Machine made from it has every pinned tool. It
needs only `sc` and a project; no GitHub, Cloudflare or model proxy.

```bash
mise run image:box:build-in-project -- --project <p>
SANDCASTLE_PROJECT=<p> sc image list                         # kitchen-box-<UTC time>
SANDCASTLE_PROJECT=<p> sc create box-try --image kitchen-box-<UTC time>
SANDCASTLE_PROJECT=<p> sc connect box-try -- 'bash ~/.kitchen-setup/box/box.sh tools'
mise run image:box:promote -- --project <p>
mise run image:box:promote -- --project <p>                    # again: already
```

**PASS:** the build prints `== 1. machine` through `== 5. remove: done`,
with `-- check: git curl … msb` and its closing `   done <n>s` under
`== 3. tools`, and deletes `kitchen-box-<UTC time>-build`. On `box-try`,
`box.sh tools` exits 0, its `check` step names every pinned tool, and the
steps `packages`, `dhcp` and `tools` close `already`: every tool
answers from the image, and nothing was installed. The first promote prints
`kitchen-box-latest names kitchen-box-<UTC time>`; the second prints
`names … already`. A promote with an older build moves the alias back
(`sc image alias list` shows the older fingerprint) and never leaves
the project without `kitchen-box-latest`. Clean up with `sc delete box-try
--yes`.

**Not yet run.** The tasks and the Box scripts are tested against stubs
(`mise run test:box`, also under `go test ./images/boxtest/`). A live build,
the alias move through `sc image alias set` with a restricted certificate, and
the tools answering on a Machine from the image have not run here.

**`sc image alias` without `incus` (#395).** On the Kitchen's Machine, which
has no `incus` binary, as the Kitchen's certificate:
`sc image alias list --project <launch project> --json` prints a JSON array
of `{"name","fingerprint","description"}` with 64-character fingerprints, one
entry per alias (`kitchen-box-latest` and the build it names both appear).
`sc image alias set kitchen-repo-<owner>-<repo> <build> --description x
--project <launch project>` creates the alias, a second `set` to another build
moves it, and `sc image alias list` shows the new fingerprint with
description `x`. `sc image alias rm <alias> --project <launch project>` (#472 MVP-C) removes the
alias and leaves its image and its other aliases; on a missing alias it exits non-zero with `not found`. **PASS:** both exit 0 and neither prints
`executable file not found`. Run on the local Kitchen E2E
(2026-12-15) as the Kitchen's certificate: `list --json` printed both
`kitchen-box-latest` and its build with the full 64-character fingerprint, and
`set` created then moved `kitchen-repo-probe` with its description (Phase 42).

## Phase 8g — A Machine image built with Docker (#137, #472 plan PR 01) ✅ runner PASS 2026-12-19 on `acdcde2e`

This phase proves the first acceptance item of #472. A Docker-built Kitchen base plus one package boots twice,
with distinct identities and working provisioning, and launches the same way as a stock Box. The image contract
is in `docs/machine-image-contract.md`. The runner case is `scripts/kitchen-e2e.sh run 472`. It needs 18a, 8f
and the mock group. Docker runs on the computer that runs the runner.

```bash
docker build -t sc472-kitchen-base:proof images/kitchen-base
printf 'FROM sc472-kitchen-base:proof\nRUN apt-get update && apt-get install -y hello\n' | docker build -t sc472-kitchen-child:proof -
id=$(docker create sc472-kitchen-child:proof /never-run)        # never started
docker export "$id" | go run ./internal/machineimage/testdriver -arch amd64 -out out -require usr/bin/hello
incus image import out/metadata.tar out/rootfs.tar --project <launch project>   # private, no alias
sc create boxes:proof-a --nesting --image <fingerprint>
sc create boxes:proof-b --nesting --image <fingerprint>
```

**PASS 472-image:** each layer that the base and the child add has no forbidden content. The layers of the
pinned `ubuntu` image are only recorded, because they hold Docker's `ubuntu` login, which `bootstrap.sh` removes.
The exported container stays `created`. The driver prints `clean: nothing forbidden, nothing missing`. The six
templates and the `templates` section of `metadata.yaml` equal those of the current stock
`images:ubuntu/resolute/cloud` build. Both images import with `public: false`. The Launch Project's aliases do not
change.

**PASS 472-boot:** `proof-a`, `proof-b` and `proof-stock` (from `kitchen-box-latest`) all answer the same probes.
The probes check that PID 1 is systemd, that `cloud-init status --wait` reports `done`, and that the rendered
seed contains the profile's `users:`. They also check the login user and the owner of its HOME, `sudo -n true`,
DNS for the Kitchen and the archive, and HTTP to the archive. They check that `docker info`,
`docker compose version` and `docker run hello-world` work. Only the FQDN `<m>.boxes.<tenant>` and `hello`
differ, and the child prints `Hello, world!`. `https://<m>.boxes.<tenant>` answers with the Tenant CA. `sc connect`
and plain `ssh <m>.boxes` both work. The machine IDs, SSH host keys and cloud-init instance IDs of the two
Machines differ. A root-only canary on `proof-a` is absent on `proof-b`, and the login user cannot read it
without sudo. After `sc restart`, each Machine keeps the same identity. The test Machines are deleted at the end.

**PASS 472-control:** the same rootfs with `templates: {}`, as written by
`scripts/import-docker-image-to-incus.sh`, boots with systemd as PID 1. It has no seed and no login user.

**PASS 472-launch:** with `KITCHEN_BOX_IMAGE=<fingerprint>` and `KITCHEN_REPOSITORY_IMAGES=false` set in
`/etc/kitchen/env` for this step only, alice's Launch of `acme/widgets#1` completes all five phases with its
pairing, thread and app links. The Box's `volatile.base_image` is the fingerprint. On the Box, `hello` answers,
the checkout is on `issues/1`, and the tools answer. The log records the first tool installation by
`box.sh tools`, which is today's post-boot mise step. `/etc/kitchen/env` returns to its earlier sha256. Then the
stock `mock-launch` runs as the comparison.

**PASS 472-perf:** five alternating pairs time stock and child from `sc create` to an SSH answer after
`cloud-init status --wait`. Each command finishes within 180 s. The child's median is at most twice the stock
median. The timings are in `~/.local/state/kitchen-e2e/472/perf.tsv`.

**PASS 472-cleanup:** the proof Machines and the two images that this run imported, identified by the
fingerprints it recorded, are deleted. No image described `Sandcastle Machine image (proof)` remains. No other
image, alias or Machine changes.

**Run 2026-12-19 (runner, `acdcde2e`, x86_64):** all 6 steps passed (`logs/kitchen-e2e/20261219-183910`). The
image had fingerprint `9b0bda5c…` and the control `f0cf7139…`. `proof-a` and `proof-b` had different machine IDs,
ed25519 host keys and instance IDs, and each kept them after a restart. The Launch's first tool installation took
27 s. Create to SSH answer had a median of 27.5 s for the child and 51.8 s for the stock Box over five pairs. The
stock Box image carries the pinned tools and the child image does not. That is the likely reason, but it was not
measured. Not covered: aarch64, a Box with `--home-share`, and agents invoked through T3.

## Phase 8h — The Kitchen base released and loaded into an install registry (#472 plan PR 04b) ✅ runner PASS 2026-12-19, linux/amd64 only

This phase checks that the base of Phase 8g can be released apart from the tools, as signed files, and loaded
by digest into a private registry. A Dockerfile then reaches the base by the stable name
`sandcastle/kitchen-base:<version>` without an edit. The per-install registry is plan PR 04a. Until it exists, use
a throwaway `registry:2` on the loopback interface, with TLS from a test CA and an htpasswd user. Delete it at the
end. The contract is in `docs/machine-image-contract.md`, "Releasing the Kitchen base".

```bash
scripts/kitchen-base.sh upstream-check
scripts/kitchen-base.sh release --version 1 --store file://$S --key $K --allowed-signers $A   # builds 1
scripts/kitchen-base.sh release --version 1 --store file://$S --key $K --allowed-signers $A   # builds 0
scripts/kitchen-base.sh approve --version 1 --store file://$S --key $K --allowed-signers $A
sc-adm image kitchen-base load --approvals $S/approvals/kitchen-base-approvals-1.json --allowed-signers $A \
  --artifacts $S/1 --registry 127.0.0.1:5472 --ca-file ca.crt --username pusher --password-file pw   # twice
KITCHEN_E2E_472_BASE=127.0.0.1:5472/sandcastle/kitchen-base@<digest> DOCKER_CONFIG=<login only> \
  scripts/kitchen-e2e.sh run 472-image 472-boot 472-cleanup
```

**PASS unit:** `go test ./internal/kitchenbase ./images/boxtest` passes. It covers the following:

- Version reuse and refusal, in the store and in the approval list.
- Signatures: another key, a changed file, an unsigned file, and a tool bundle namespace.
- The platform mapping, and native builds only.
- An input key that a tools-only or checkout-only change leaves the same, and that a change to
  `images/kitchen-base` changes.
- Refusal of a layer with Git metadata, an image for another platform and an image without the contract label.
- A Docker stand-in that fails when any credential is visible to it, in its environment or in its config.
- In the loader: a second load uploads nothing, a version tag is never moved, `stable` never moves back, and a
  refused load writes nothing to the registry.

**PASS release:** `upstream-check` prints `ok` for linux/amd64 and linux/arm64. The first `release` ends
`builds 1` and the second ends `builds 0`. After a change only to `images/box` or other files, `release` still
ends `builds 0` and runs no `docker build`.

**PASS load:** the first load prints `tag created`, uploads every blob and moves `stable`. The second load
uploads 0 blobs and prints `stable unchanged`.

**PASS clean pull:** a new `docker:dind` with no images pulls
`<registry>/sandcastle/kitchen-base@<manifest digest>`. Its image ID is that digest, its architecture is the
platform, and its contract label is `machineimage.ContractVersion`.

**PASS name mapping:** BuildKit, with `[registry."docker.io"] mirrors = ["<registry>"]`, builds
`FROM sandcastle/kitchen-base:1` with no change to the Dockerfile. The log shows that the version index that the
loader pushed resolved the name. The child's first layers are the approved base's layers.

**PASS 472-boot with the released base:** `472-image` pulls the base by digest. The pulled image ID equals the
digest. The step builds the child `FROM` that digest and finds nothing forbidden in the base's or the child's
layers, so the image has no tools and no Git history. The Launch Project's aliases do not change. `472-boot`
passes as in Phase 8g, and `472-cleanup` deletes only what the run imported.

**Perf:** a commit that changes only the tools or the checkout starts no base build and no push. The
`release` line ends `builds 0`, and the Docker stand-in records no `docker build`.

**Run 2026-12-19 (this Box, x86_64, PR 04b working tree on `ba56922b`):** version 1 for linux/amd64 is image
`sha256:224ebfd0…`, artifact `sha256:505320ac…` (466,519,552 bytes). Two packs of that image gave the same
bytes. The second `release` ended `builds 0`, and so did a run with a changed `images/box`, with 0 Docker image or
container events. A control tag and untag showed 2 events. The two loads into a TLS `registry:2` uploaded 5 blobs
and then 0. The index is `sha256:523fc778…`. A clean `docker:dind` 29.10.2 pulled the image by digest, and its
image ID was that digest. BuildKit 0.35.2, with a mirror for `docker.io`, resolved `FROM sandcastle/kitchen-base:1`
to `@sha256:523fc778…`. The child had the 4 base layers and 1 more. `472-image`, `472-boot` and `472-cleanup` with
`KITCHEN_E2E_472_BASE` passed (`logs/kitchen-e2e/20261219-195651`). The pulled ID was the approved digest, and
layers 3 to 5 were clean. The aliases did not change. The machine IDs, host keys and instance IDs differed. Not
covered: linux/arm64, which needs a native arm64 builder, and PR 04a's real per-install registry.

---

## Phase 8i — A Dockerfile build planned to pinned inputs (#472 plan PR 06) ✅ local PASS 2026-12-19, linux/amd64

This phase checks `sc image build plan` before any build service exists. It needs no VM and no install: the
runner case `scripts/kitchen-e2e.sh run 472-plan` (`scripts/kitchen-472-plan.sh`) uses Docker on this computer,
a throwaway `registry:2` on loopback as the build's `docker.io` mirror, a stand-in Kitchen base pushed as
`sandcastle/kitchen-base:1`, an approval list signed with a throwaway key, and a throwaway `moby/buildkit:v0.30.0`
for the solve. The recipe is a Git checkout with the Dockerfile at its root, `FROM alpine:3 AS tools`,
`FROM sandcastle/kitchen-base:1`, `COPY --from=tools /etc/ /tools-etc/` and `COPY . /src/`, the selection
`packages.txt`, `bin/setup` (0755) and `ignored.txt` (named in `Dockerfile.dockerignore`), and an unselected
`sentinel.txt`. The log is under `logs/kitchen-e2e/472-plan-<time>/`; the run removes its containers, network,
images and files.

```bash
sc image build plan --repo "$repo" --dockerfile Dockerfile --file packages.txt --file bin/setup --file ignored.txt \
  --approvals approvals.json --allowed-signers signers --registry 127.0.0.1:$port --plain-http \
  --context-tar plan1.tar --source-policy plan1.policy.json --output json
```

**PASS 472-plan context:** the physical context tar holds `Dockerfile`, `bin/`, `bin/setup` and `packages.txt`,
and each file's mode, size and SHA-256 equal the plan's `context_manifest`. No sentinel, ignored file, ignore file
or `.git` is in it. The plan shows `recipe_sha256` apart from `key`.

**PASS 472-plan resolution:** the registry's access log during one plan has exactly one GET of each tag
(`library/alpine/manifests/3`, `sandcastle/kitchen-base/manifests/1`) and of each image configuration blob, and
no layer blob, no write and no repeated request. No VM is created and nothing is exported while planning.

**PASS 472-plan pinned solve:** after `library/alpine:3` moves to other bytes, a BuildKit solve held by the first
plan's source policy uses the planned alpine digest (its `/tools-etc/alpine-release` is in the image, the solve
log names the digest). `/src` holds `Dockerfile`, `packages.txt` and `bin/setup` with mode 0755, and no
sentinel, ignored file or `.git`. Controls: the same solve without the policy takes the moved tag, and under the
policy an extra `FROM busybox:1.36` is refused as `denied by policy`.

**PASS 472-plan replan:** a second plan resolves the moved digest and yields another key. Five warm plans finish
in well under a second each (measured 32 to 92 ms).

Unit cover in `go test ./internal/imagebuild/recipe`: multi-stage and `ARG` resolution, stage aliases of the base,
an unrelated final stage with a copy from the base refused before any registry is asked, approval by platform and
contract, inherited and stage `VOLUME`, mount sources, ignore precedence and negation (vectors in
`internal/imagebuild/testdata/filter-vectors.json`), executable bits, renames, ordering, tag movement,
architectures, packaging contract and frontend, changed recipe and copied bytes, and the key's golden vectors
(`build-key-vectors.json`). Ignored edits, unselected files, commit, request and repository leave the key as it is.

## Phase 8j — A Dockerfile image packaged and imported with `sc` (#472 MVP-A) ✅ live PASS 2026-12-19, linux/amd64

The Kitchen's short path to a repository image needs no admin credential: a builder Machine runs `docker build`,
streams `docker export` back, and the Kitchen packages and imports it with its own project-scoped `sc`. This phase
checks the two verbs it calls. Docker runs on the operator's computer; the import runs on the kitchen-e2e VM's
Kitchen Machine, as the service user `kitchen`, whose certificate is `restricted: true` to the Launch Project only,
and the Machine has no `incus` binary.

```bash
docker build -t base images/kitchen-base
printf 'FROM base\nRUN apt-get update && apt-get install -y hello\n' >Dockerfile && docker build -t child .
id=$(docker create child /never-run)
docker export "$id" | sc image build package --out img --json     # {"metadata","rootfs","sha256","fingerprint","architecture","contract_version"}
sc image import img --alias A --description D --project boxes --json   # {"fingerprint","alias","reused":false}
sc image import img/metadata.tar img/rootfs.tar.zst --alias B --project boxes --json   # reused: true
sc create boxes:x --nesting --image <fingerprint>; sc create boxes:y --nesting --image <fingerprint>
```

**PASS package:** `img` holds `metadata.tar` (`metadata.yaml` plus the six templates of Phase 8g) and
`rootfs.tar.zst`; the printed `fingerprint` is what the import reports. A 1.4 GB export packed in 27 s at 79 MB
peak RSS (measured). The same child with `/srv/app/.git` is refused (`refusing the image … Git metadata`, exit 1)
and leaves `img` empty.

**PASS import:** the first import prints `reused: false` and the image is `public: false` in the Launch Project
with the description; a second import of the same files prints `reused: true` in under a second and uploads
nothing. An alias moved elsewhere with `sc image alias set B kitchen-box-latest` is moved back by the next import.

**PASS boot:** two Machines from the fingerprint: `pid1=systemd`, `cloud-init status` done, the profile's login
user owns its home, `sudo -n` works, `hello` prints `Hello, world!`, Docker answers, and the machine IDs, SSH
host keys and instance IDs differ. Cleanup deletes both Machines and the image (`sc image rm A`), nothing else.

Unit cover: `go test ./internal/machineimage -run NormalizeMachine` and `./internal/cli -run 'ImageBuildPackage|ImageImport'`.

## Phase 8k — A Kitchen Launch from the default branch's Dockerfile (#472 MVP-B) ✅ runner PASS 2026-12-19, linux/amd64

A repository opts in with `[image]` on its default branch. The Kitchen builds the image once per build key in a
throwaway builder Box, packages and imports it with the verbs of Phase 8j, boots it once in a throwaway verifier
Box, and only then names it with the alias `kitchen-dockerfile-<32 hex of the key>` in the Launch Project. The
runner's step is `472-dockerfile` (`scripts/kitchen-e2e/steps/74-dockerfile-image.sh`), against kitchen-mock's
`acme/widgets`:

```toml
# kitchen-setup.toml on main
[image]
dockerfile = ".kitchen/Dockerfile"
files = ["packages.txt"]
```

```dockerfile
# .kitchen/Dockerfile on main; .kitchen/packages.txt holds "hello"
FROM sandcastle/kitchen-base:1
COPY packages.txt /tmp/packages.txt
RUN apt-get update && xargs -a /tmp/packages.txt apt-get install -y && rm /tmp/packages.txt
```

**PASS miss:** the first Launch of issue 1 logs `Dockerfile image: .kitchen/Dockerfile from refs/heads/main at
<commit>`, the recipe's SHA-256 and the build key, `miss`, the builder `kb-<12 hex>` and the verifier `kv-<12 hex>`
with each phase's seconds, `verified: systemd, cloud-init done, <user> with sudo`, and ends `done`. The Box's
`volatile.base_image` is the fingerprint the alias names, the image is `public: false`, no `kb-` or `kv-` Box is
left, `hello` prints `Hello, world!`, the checkout is on `issues/1`, T3 is active. No `kitchen-dockerfile-candidate-` alias is left (MVP-C: `sc image alias rm`
removes it once the cache alias names the image). The log holds `docker build printed <n> lines; the last 60:` and at most 60 of Docker's lines
(MVP-C: #494's log carried 3,400 of them); a failed build logs all of them, up to its last 5,000.

**PASS hit:** after the Dockerfile changes on the branch `issues/1` alone, a second Launch of the same Box logs
`Dockerfile image: hit, <alias> is <fingerprint>`, creates no builder, and boots the same fingerprint. The branch's
Dockerfile is in the checkout and its `RUN touch /pr-only` is not in the image.

**Measured** (kitchen-e2e VM, nested Incus, one run): cold Launch 431 s, of which the image took 313 s (builder
55 s, `docker build` of the base and the recipe 201 s, package 20 s, import 3 s, verify 32 s); warm Launch 92 s.

**PASS sweep (MVP-C, unit `a_build_deletes_old_builders_of_any_key_but_not_one_whose_build_runs`):** at the start
of a build, `kb-`/`kv-` Boxes of other keys created more than 30 minutes ago are deleted (`deleting kb-<12 hex>, left
by a build that did not finish`); one whose key's lock is held stays (`kept, a build of their key runs`), and so does
one younger than the deadline. `sc ls --json` carries each Machine's `createdAt`.

**PASS rebuild (MVP-C):** `sc kitchen image rebuild acme/widgets --json` as alice (a Kitchen admin) prints a job;
the job ends `done`, its log has `Dockerfile image: rebuilt, <alias> is <new fingerprint>`, the cache alias names the
new fingerprint and `kitchen-dockerfile-previous-<32 hex>` the one before. Unit (`cargo test --test dockerfile_image
--test dockerfile_rebuild`, `go test ./internal/cli -run KitchenImage`): the alias moves only after the verifier
answered; a rebuild that fails verification ends `failed` with `still names the image it named before` and leaves the
alias; a third generation removes the image two builds back; a rebuild of a repository without `[image]` builds
nothing; only a Kitchen admin starts one (`403`), a second is `409`.

**PASS drift (MVP-C):** after the default branch's Dockerfile changes, a relaunch of the existing Box (no delete)
logs `!! Dockerfile image drift: the Box was created from <old alias> (<old fingerprint>), the default branch now builds
<new alias> (not built yet)`, builds nothing, and the Box's `volatile.base_image` stays the old fingerprint. A relaunch
whose key did not move logs `the Box exists and runs this key's image, <fingerprint>`. A Box created before MVP-C logs
that its image is not recorded.

**PASS wait (H1, step `472-wait`, `scripts/kitchen-e2e/steps/75-dockerfile-wait.sh`):** with a new Dockerfile on
main, Launches of issues 3 and 4 started one after the other both name one build job in `props.job.waits_for`;
that job's kind is `build`, and it is the only build job of the run. While the build runs, a relaunch of the
existing Box `alice-widgets-1` ends `done` and the build job is still `running`: the waiting Launches hold no Launch
worker. The queue's polls (`AwaitDockerfileImage`) carry no plaintext token (`jobs.payload` has no `"access"`,
`gho_` or `ghu_`). After `systemctl restart kitchen-web kitchen-queue kitchen-bake` during the build's docker build,
the build job's log has `interrupted during this build`, it ends `done`, and both Launches end `done`; each Launch's
log has `waiting for build job <id>` (issue 4: `builds this repository's image already; this Launch waits for
it`), the build's own lines (`verified: systemd, cloud-init done`), `is done; the Launch goes on` and a `hit`. Both
Boxes boot one fingerprint, the image's own file is on the Box, and no `kb-`/`kv-` Box is left. Unit
(`cargo test --test dockerfile_image`): a Launch that misses ends its worker's turn with the job `running` and builds
nothing itself; a second Launch joins; a poll before the build ends queues the next; a failed build fails every
waiting Launch with its sentence; a wait past 90 minutes, and one without a poll for 10 minutes, fail with a
sentence that says to launch again; a build whose earlier attempt was killed holding the key's lock releases that
lock (`released kitchen-dockerfile:<12 hex>`) and builds without waiting.

**PASS page (H1):** the deferred prop `image` of the Launch's job page (an Inertia partial reload of `image`) names
the Box's alias and fingerprint, the main commit the Launch logged, `drift: none`, and for alice (a Kitchen admin)
`rebuild_path: /acme/widgets/image/rebuilds`. Posting there redirects to a rebuild job that ends `done`; the page then
shows `drift: rebuilt` with a newer current fingerprint, and the running Box keeps its image. Unit
(`cargo test --test dockerfile_images`): bob, no admin, gets no `rebuild_path` and a `403` from the route; a second
post redirects to the rebuild that runs and queues nothing.

**PASS collection (H1):** `kitchen images:collect --dry-run --grace-hours 0` lists at least the images of
472-dockerfile's first key, and none of: the repository's current image, its `-previous-`, any fingerprint in
`boxes.dockerfile_fingerprint`, any image with an alias outside `kitchen-dockerfile-` (`kitchen-box-latest`, a
Repository image); each listed image's description starts `kitchen-dockerfile key=`. The same command without
`--dry-run` deletes exactly the listed images and leaves every protected one. Unit (`dockerfile_images.rs`,
`tests/dockerfile_images.rs`): a repository's current and previous images stay and older keys go; an unaliased leftover
goes; an image younger than the grace, one with another alias and a stock image stay; a Box's image stays; a leased
image stays; a Box re-created from the stock image clears its record's image. Go (`go test ./internal/cli -run
TestImage`): `sc image list --all` lists an image without an alias, and `sc image rm` takes a full fingerprint and
refuses a prefix.

**PASS no `[image]`:** after a mock reset the Launch is the stock one (`mock-launch`), on another image, with no
`Dockerfile image` line.

**PASS refusals (unit, `cargo test --test dockerfile_image`):** a final image whose layers do not start with
`sandcastle/kitchen-base:1`'s stops the Launch in its `build` phase, deletes the builder and creates no Box; a
`VOLUME` stops it the same way; no command, stdin or environment of a builder, verifier or the packaging carries a
token or a Kitchen secret; a second Launch of the same key waits for the first one's lock and takes its image.

## Phase 8l — Dockerfile images on the isolated image build service (#472 PR 08/09, ADR-0042)

Runner 2026-12-20, linux/amd64, nested install: `472-service` **ok** with `IBS_SKIP_LAUNCH=1` (27 checks). An earlier
full run passed every miss check (the service path, seven phases, test boot, the Box on the service's fingerprint,
`hello`, no worker left), and its second Launch hit. That Box then failed in Launch phase 4, after its image, while
another run shared the VM. The worker's isolation also ran on a host Incus (`SANDCASTLE_IMAGEBUILD_LIVE=1 go test
./internal/incusx -run TestImageBuildWorkersLive`): ready in 3m16s, `build_failed`, `build_deadline` and `cancelled`
attempts each left no worker.

Runner step `472-service` (`scripts/kitchen-e2e/steps/76-image-build-service.sh`), after `472-dockerfile`. The
service is opt-in: an install without `sc-adm image-build deploy` and `enroll` runs Phase 8k unchanged.

**PASS deploy:** `sc-adm image-build deploy --tenant kt` exits 0 and a second run prints `Nothing changed.`. The
project `imagebuild-sc2-kt` has `restricted.containers.privilege=unprivileged` and `restricted.networks.access`
naming only the `ibn-` bridge. The controller's trust entry `image-build-…` is restricted to that project and does
not name the Launch Project. No hostname, route or tunnel is made.

**PASS egress:** a container of the worker image on the build network connects to `deb.debian.org:80`, and is
refused at the Kitchen's address (`:443`), the controller (`:9471`), the tenant gateway's Incus port (`:8443`),
the VM's gateway (`:22`), `100.100.100.100:53` and `169.254.169.254:80`. Unit (`go test ./internal/incusx -run
Egress`): the ACL rejects RFC 1918, `100.64.0.0/10`, link-local, loopback, `fd7a:115c:a1e0::/48` and each `--deny`,
and lets `1.1.1.1` and `2606:4700:4700::1111` out.

**PASS enroll:** `sc-adm image-build enroll --tenant kt` exits 0. `kitchen-bake.service` has
`KITCHEN_IMAGE_BUILD_SERVICE=/var/lib/kitchen/.config/sandcastle/image-build`. The Kitchen's `key.pem` is mode 600,
owned by `kitchen`, and was made on its Machine. `sc image build service info` as `kitchen` prints
`Execution: isolated`.

**PASS miss then hit:** with `[image]` on main, the first Launch logs `Dockerfile image: the build service builds it
in an isolated worker`, no `builder kb-`, `Dockerfile image: <phase> done` for builder, context, build, package,
import, verify and alias, and `verified: systemd, cloud-init done`. The Box's `volatile.base_image` is the logged
fingerprint, `hello` runs on it, and no `ibw-` instance is left. The second Launch logs `Dockerfile image: hit,`
and no build.

**PASS failure, cancellation, limits, deadline:** a recipe with `RUN false` ends with `result.json`
`"code": "build_failed"`, `"phase": "build"`. A `RUN sleep 900` build whose `sc image build remote` gets SIGTERM
ends `"ok": false`, and so does one stopped with `sc image build service cancel --request-id`. A running worker has
`limits.memory=4096MiB`, its eth0 on the `ibn-` bridge and no `/run/secrets`. After a redeploy with
`--build-minutes 1`, a `RUN sleep 900` build fails with a `_deadline` code. After each of the four, no `ibw-`
instance is left. Unit (`go test -race ./internal/imagebuild/...`): replay of a request ID, two requests joining
one worker, cancel by subscription and by request ID, deadline, a sweep deleting a leftover worker.

**PASS refusals:** a request without a client certificate gets no `200`. A certificate nobody enrolled is refused.
One enrolled for another Launch Project gets `not_found` for a job of the Kitchen's project, while the Kitchen's
own client gets it. Unit: another repository, logs, cancel, fetch and submit from another project are `not_found`.
A revoked or expired enrollment is refused without a restart.

**PASS off again:** after `sc-adm image-build unenroll --tenant kt` the setting is gone and the next miss logs
`builder kb-`, as in Phase 8k. `sc-adm image-build destroy --tenant kt --yes` leaves no build project, `ibn-`
network, `image-build` Machine or `image-build-` trust entry. Kitchen unit (`cargo test --test dockerfile_image`):
with the setting, a miss runs `sc image build remote` and no builder; a failed result names its phase; a timeout
cancels the request; and an import whose fingerprint differs from the service's is refused.

## Phase 8m — The Kitchen's tool bundle mode (#472 plan PR 12) ✅ runner PASS 2026-12-20, linux/amd64

A Kitchen with `KITCHEN_TOOL_BUNDLE_STORE`, `_RELEASE` and `_ALLOWED_SIGNERS` installs the release's signed tool
bundle on a Box in place of `box.sh`'s live mise install (`images/box/README.md`, "The tool bundle on a Box"). The
runner's step is `472-tools` (`scripts/kitchen-e2e/steps/76-tool-bundle.sh`). It needs two bundles made by hand
with a throwaway key, in `TOOLS_472_DIR`:

```sh
ssh-keygen -q -t ed25519 -N '' -f $DIR/key; echo "tool-bundle@sandcastle $(cat $DIR/key.pub)" >$DIR/allowed_signers
scripts/box-tools.sh build --release v0.0.1-t472a --out $DIR/a   # the latest release of every tool (#574)
scripts/box-tools.sh build --release v0.0.2-t472b --out $DIR/b   # a later build
for r in a b; do scripts/box-tools.sh sign $DIR/$r --key $DIR/key
  scripts/box-tools.sh publish $DIR/$r --store file://$DIR/store --allowed-signers $DIR/allowed_signers; done
```

and the two Kitchens on the VM (`scripts/kitchen-e2e.sh build kitchen` from each checkout,
copied to `TOOLS_472_KITCHEN_A` and `TOOLS_472_KITCHEN_B`). The repository's `setup` task writes the time, whether
`kitchen-t3.service` runs and `jot --version` to `~/tools-472-setup.log`.

**PASS install:** a new Box's Launch logs `The tool bundle v0.0.1-t472a for linux-amd64 (sha256 <12 hex>): read from
the store and checked.` and `Sent to the Box: <size> bytes`, runs no `mise install` of the tools, and ends `done`.
`~/.local/share/sandcastle-tools/current` names release A, `jot` and `claude` answer A's versions, the user's
`~/.local/share/mise/downloads` is empty, the setup ran with T3 `inactive` and A's jot, and T3 is `active` after.

**PASS unchanged:** a relaunch logs `The Box has the tool bundle <A's sha12> already: no bundle was sent, and its
tools move by mise.` (the probe's `tool-bundle: current <sha256>`), reads nothing of the bundle (no `checked, from
the Kitchen's cache`); `current` is unchanged and the setup ran with T3 `active`.

**PASS no second bundle (#574):** the Kitchen built with B and `_RELEASE` B. Its Launch of the same Box ends `done`
with the same line and no `The tool bundle v0.0.2-t472b` line: the Kitchen fetches and sends nothing of B to a Box
that has a bundle, so a store that fails could not fail it. `current` is still A, T3 stayed `active` through the setup
and after, the job page has its pairing link, and the Machine ID and a file in the clone are unchanged.

**PASS tampered:** a new Box (from a Dockerfile image), with an `sc` that changes one byte of the payload on its way
to the Box. The Kitchen's own check passes; the Box prints `install-bundle: the tool bundle v0.0.2-t472b …`, the
Launch fails in phase 2 with `did not reach the Box intact` and never reaches `box.sh`, and the Box has no `current`
and nothing of the payload in `~/.kitchen-setup/tool-bundle/incoming`. The next Launch with the real `sc` sends the
payload (`Sent to the Box:`), `current` names B, and the Dockerfile image's file is there.

**PASS Dockerfile image:** with `[image]` on the default branch a new Box from the Dockerfile image gets the bundle
the same way (`Sent to the Box`, `current` is B, a new Box) and holds what its Dockerfile made.

The step ends with a Kitchen without the mode. Without `TOOLS_472_DIR` and the two binaries it is skipped.

## Phase 10 preflight — delegated in-place update

Run `scripts/e2e-delegated-update.sh` from the checkout on a disposable Linux
host with Go, passwordless sudo, and an empty local Incus daemon. The default
profile needs a root disk named `root`. The host needs access to the Debian 13
image. The script gives the networkless test appliance access to the local
Incus admin socket and removes the appliance and project on exit.

The test builds two versions from this checkout and redirects GitHub release
lookups to a loopback fixture at build time. The CLI runs as an unprivileged
user with a test Sandcastle admin login. A corrupt checksum must leave both the
binary and PID unchanged. A retry must replace the binary, change the Auth App
PID, report a successful job through the same login, update the Incus version
stamp and pass the database health check. This exercises the Cloudflare layout
with no Broker, Kitchen or sidecars. The Go tests cover multi-component order,
shared hosts, failure handling and authorization.

## Phase 10 — Self-update system (#124) ✅

Validates the update surfaces end to end: check → global update → tenant
sidecar update → skew warning. Needs at least one published GitHub release
(the release check and downloads hit `github.com/moyn-dev/sandcastle-incus`);
run with release-stamped binaries (goreleaser artifacts), not `make build`
dev builds — dev builds intentionally skip the release check.

```bash
# 10a — fleet check (admin): stamp-based table, one Incus listing
sc-adm update --check
# expect: auth-app + broker rows (VERSION = stamped tag, or "unknown" on
# pre-#124 deploys, noted outdated), every sidecar row marked tenant-managed;
# latest release printed; image-builder noted as carrying no binary.

# 10a-bis — the admin tree targets the install `sc ls` is on (not the ambient
# incus default remote). With no SANDCASTLE_REMOTE / admin_remote set:
sc remote list                          # note the active (*) install
sc admin update --check
# expect: 'targeting install "<active>" (the one `sc ls` is on)', and the
# fleet rows are that install's projects (<active>-infra/...), even when the
# global `incus` default remote points at a DIFFERENT host hosting a
# different sandcastle. PASS requires the install named here to equal the one
# marked * above.
# expect: no "could not tell which Incus remote hosts …" warning. If it
# appears, the fallback to the global incus default remote is in play and the
# target may be the wrong deployment — treat as FAIL unless the client is
# genuinely enrolled nowhere.
SANDCASTLE_REMOTE=<other-remote> sc admin update --check
# expect: the explicit remote wins over the active install (no warning).
# 10a-ter (#317) — order SANDCASTLE_ADMIN_REMOTE > SANDCASTLE_REMOTE > admin_remote:
sc-adm config set admin_remote <host-a>
SANDCASTLE_REMOTE=<host-b> sc-adm update --check
# expect: stderr 'sc-adm: using Incus remote "<host-b>" from SANDCASTLE_REMOTE
# (admin_remote in config.yml names "<host-a>")', and the rows are host B's.
SANDCASTLE_REMOTE=no-such-remote sc-adm update --check
# expect: it fails connecting to "no-such-remote"; host A is never contacted.
# Go tests: TestAdminRemoteOrder, TestAdminRemoteOverrideNoticeGoesToStderr.

# 10b — global update (admin)
sc-adm update --yes                     # or --version v<X.Y.Z> to pin/rollback
# PASS: the plan under "Updating to v<X.Y.Z>:" prints every row as
#       "<kind> <project>/<instance>  <running> -> v<X.Y.Z>" — the running version is
#       always shown next to the target ("unknown" for an unstamped appliance).
# 10b-all — the one-shot variant: components + every sidecar + every tenant's
# profiles re-rendered + this CLI. expect: the 10b lines, then one
# "ok   profiles <tenant> re-rendered" per tenant, then "ok   CLI → v<X.Y.Z>"
# (or "skip CLI" for a dev build / Homebrew install); afterwards a NEW machine
# shows v<X.Y.Z> under RENDERED in `sc ls -l`, existing machines still "-".
sc-adm update --all --yes
# expect: per-component "ok" lines; services back active
#   (systemctl is-active sandcastle-auth-app / sandcastle-broker inside the
#   appliances); user.sandcastle.binary-version stamped on both instances;
#   re-run is idempotent ("ok" again, no errors).

# 10c — tenant-facing status + sidecar update (from the enrolled client)
sc update --check
# expect: table with "sc CLI" row (vs GitHub latest) and "sidecar" row
#   (current from the signer's version header, wanted = deployment version).
sc update --yes
# expect: sidecar updated via the deployment (auth-app token plane on tunnel
#   installs, broker mTLS otherwise); ONLY sandcastle-tls-sign.service
#   restarts (verify: coredns/tailscaled uptime unchanged, tenant DNS + SSH
#   still work mid-update); the update reconciles Incus Reach, so
#   `tailscale serve status --json` in the sidecar contains raw TCP :8443 →
#   the tenant bridge gateway :8443 even when Serve state was empty before;
#   sidecar stamp = deployment version afterwards.

# 10c-i — install script (curl | bash), the install `sc update` can self-replace
curl -fsSL https://raw.githubusercontent.com/moyn-dev/sandcastle-incus/main/install.sh \
  | bash -s -- --dir /tmp/sc-install --version v<older>
/tmp/sc-install/sc version            # <older>; `sandcastle` is the real file, `sc` a symlink
/tmp/sc-install/sc-adm version        # only with --admin (default links `sc` alone)
# expect: SHA-256 verified against the release checksums.txt before anything is
#   written (corrupt the tarball → "checksum mismatch", nothing installed); a
#   404 release tag fails loudly; the script writes ONLY inside --dir and never
#   edits a shell profile; re-running upgrades in place.

# 10d — CLI self-update (direct install)
/tmp/sc-install/sc update --yes       # the install.sh layout self-replaces (not brew-managed)
sc update --version v<older> --yes      # roll the CLI back…
sc version                              # …binary now reports <older>, .bak kept
sc update --yes                         # …and forward to latest again
# PASS (Linux, with the sidecar/skill/payload also outdated): after "== re-running with the new CLI…" the
#       second table shows the sc CLI row CURRENT at the new version, and no error names `sandcastle.bak`.
#       (Before 2026-11-26 the second stage re-ran the OLD binary: /proc/self/exe follows the renamed inode
#       to .bak, so os.Executable() pointed there; the v0.25.1 → v0.26.0 update showed this.)
# Homebrew installs instead print `brew upgrade sandcastle` and change nothing.

# 10e — passive notice + skew warning
#   with the CLI one release behind: any sc command on a TTY prints (stderr,
#   once per 24h) the two-line "new release available / run `sc update`"
#   notice; after touching the auth-app it prints the one-line CLI↔deployment
#   skew note. SANDCASTLE_NO_UPDATE_NOTIFIER=1 silences both. Releases
#   younger than 24h are not announced (Homebrew tap grace).

# 10f — admin page version card
#   open https://<auth-hostname>/ — the version card shows the auth-app's own
#   version; green "Up to date" when current, amber "run sc-adm update" +
#   release-notes link when behind (appliance-side daily-cached GitHub check).
```

**PASS:** 10a table complete and truthful (unknown ⇒ outdated); 10b idempotent
with stamps written; 10c restarts only the leaf signer, restores missing Incus
Reach without restarting Tailscale, keeps connectivity intact, and leaves the
sidecar never ahead of the deployment; 10c-i installs a
checksum-verified binary into the requested directory as `sandcastle` + `sc`
symlink, and `sc update` then reports that install as self-updatable (not
Homebrew-managed); 10d atomic replace with `.bak` rollback artifact through the
symlink (brew installs never self-replace); 10e notices
throttled ≤1/24h per target and env-suppressible; 10f card states match the
stamps.

**Status (2026-07-17, v0.1.1 cut):** 10d validated live against the real
v0.1.1 release — dev binary pinned to v0.1.1: asset + `checksums.txt`
downloaded, SHA-256 verified, atomic replace through the `sc` symlink
(symlink preserved, `.bak` kept), new binary reports 0.1.1 and its own
`sc update --check` says current; the sidecar row correctly reads "unknown"
with no reachable deployment; the tap bumped to 0.1.1 in the same release
run. 10a/10b/10c/10e/10f still need a live deployment (majestix/obelix)
running release-stamped appliances.

**Status (2026-07-17 late, v0.1.3 cut): 10a–10f ALL validated live on the
majestix dual-install stack.** 10a: fleet tables truthful on both installs
(unknown ⇒ outdated; tunnel installs have no broker appliance, so an
auth-app-only table is correct; image-builder note printed). 10b: both
auth-apps → v0.1.3, stamped, services active, tunnels serving 200, re-run
idempotent. 10c: sidecar updated via the auth-app token plane; ONLY
`sandcastle-tls-sign` restarted (coredns/tailscaled uptimes unchanged),
sidecar stamp v0.1.3, DNS + `sc c` SSH fine afterwards. 10d re-validated on
the client VM: v0.1.3 → v0.1.2 → v0.1.3, `.bak` kept, symlinks preserved;
NOTE a root-owned `/usr/local/bin` needs the update run as root ("permission
denied" is the truthful per-user error). 10e: with the CLI at v0.1.2 the
release notice correctly did NOT fire (v0.1.3 was inside the 24h tap-grace
window — asserting the grace, not the notice); the skew note printed after
touching the deployment; **run-caught bug:** `SANDCASTLE_NO_UPDATE_NOTIFIER=1`
did not silence the skew note — fixed (gate moved into `update.SkewWarning`,
ships in v0.1.4) and suppression re-validated against the v0.1.4 release
binary. 10f: version card green "Up to date" at v0.1.3. Side finding
(pre-existing, NOT an update bug): the live e2edns profile had been rendered
by an old binary with default user `dev` + empty key (admin `tenant create`
re-run without `--unix-user`/`--ssh-key` clobbers the stored values — filed
as an issue); repaired via the product path (unattended `sc login` against
the v0.1.3 auth-app re-rendered user/key/shims and `sc c` works again).

---

## Summary
**Green today (validated live 2026-07-02):** Phases 0–9 — teardown, auth-app deploy, sc-edge
front, v2 tenant provision (stock Debian sidecar: CoreDNS + Tailscale), client enrollment,
remote switch, profile (SSH+cloud-init), CT **and** VM launched via `incus launch` with DNS +
SSH, a machine **exposed on sc-edge over public HTTPS with a real LE cert** (7b),
**tenant DNS resolving at the CoreDNS tailscale IP**, and **unattended login provisioning the
v2 tenant** (v2-only `EnsurePersonalTenant`). Tailscale-readiness race is **fixed**; the v1
Personal-Tenant login path is **removed**. The one non-green step is **Phase 8b** (private
tenant-CA trust), which stays ⚠️ pending the unbuilt per-tenant tenant-CA cert path.

**Remaining work to make every phase green:**
1. **Machine DNS auto-registration** (Phases 7/8) — write the A-record into `db.e2etest` on machine create (done manually in the e2e today).
2. **Per-tenant tenant-CA cert path** (Phase 8b) — issue a tenant CA + leaf so the *private* HTTPS path exists; then `sc trust install` (Linux/macOS) makes it trusted. (The *public* sc-edge LE path in Phase 7 already works with no CA install.)
3. **Split-DNS over tailscale** (Phase 8) — serve the tenant zone to tailnet clients on the sidecar tailscale IP.
4. ~~**Shared `$HOME` + `/workspace`** (Phase 7)~~ — ✅ done: both per-project volumes are created and attached in the default profile (tenant + later app projects).
5. **Deploy-command polish** — local-image default; fix the multi-address remote mangling so Phases 1/3 run via the CLI, not by-hand. (CIDR allocation across v1+v2 tenants and idempotent re-provision are now fixed — see the appendix.)

Phases 0–9 are validated green today; the items above are refinements, not blockers.

---

## Phase 11 — Tailnet egress (ADR-0026, ADR-0033; on for new tenants) ⚠️ not yet run

Machines reach tailnet peers *outbound* through the sidecar: tailnet nodes
(`100.64.0.0/10`) and subnets other tailnet routers advertise inside
`10.0.0.0/8`, such as another install's tenant `/24` behind its sidecar. A
tenant created fresh has egress on. A tenant created before ADR-0033 has no
key and stays off until switched on. All of a tenant's machines share the
sidecar's `tag:sandcastle` ACL identity. On a default-open ACL, egress opens
the whole tailnet, every advertised subnet included, to every machine.

Needs a second install (or any subnet router) on the same tailnet that
advertises a `/24` with a reachable `<remote-peer-ip>:<port>`, for example a
machine on another install.

```bash
# 1. Fresh tenant defaults on (created in this run, so the key was seeded)
incus project get <prefix>-<tenant> user.sandcastle.v2.tailnet-egress   # true
sc tailscale egress <tenant>                                             # Tailnet egress: on

# 2. Bridge carries both options (project default); the order is load-bearing
incus network get <prefix>-<tenant> raw.dnsmasq
#   dhcp-option=6,<dns>
#   dhcp-option=121,100.64.0.0/10,<dns>,10.0.0.0/8,<dns>,0.0.0.0/0,<gw>

# 3. Sidecar: unit + table live, masquerade has no daddr filter, routes accepted
incus exec sidecar --project <prefix>-<tenant> -- systemctl is-active sandcastle-sidecar-egress.service
incus exec sidecar --project <prefix>-<tenant> -- nft list table ip sandcastle-egress    # oifname "tailscale0" ip saddr <cidr> masquerade
incus exec sidecar --project <prefix>-<tenant> -- tailscale debug prefs | grep RouteAll  # "RouteAll": true
incus exec sidecar --project <prefix>-<tenant> -- ip route show table 52 | grep <remote-/24>

# 4. ACL: grant tag:sandcastle → <peer>:<port> and → <remote-peer-ip>:<port> (packets are DROPPED until then)

# 5. From a FRESH machine (first lease already carries option 121)
sc create egress-probe && sc c egress-probe -- sh -c '
  ip route get <peer-tailnet-ip>; ip route get <remote-peer-ip>   # next hop .3 (sidecar) for both
  ip route get 1.1.1.1                                            # next hop .1 (internet stays on the host)
  curl -sS -m8 http://<peer-tailnet-ip>:<port>/
  curl -sS -m8 http://<remote-peer-ip>:<port>/'                   # PASS: both answer

# 6. Disable converges everything back
sc tailscale egress <tenant> off && sc-adm tenant create <tenant> ...
incus network get <prefix>-<tenant> raw.dnsmasq                    # dhcp-option=6,<dns> only
incus exec sidecar --project <prefix>-<tenant> -- tailscale debug prefs | grep RouteAll   # false
# after DHCP renewal (or NIC bounce) on egress-probe: both curls fail (fail closed)

# 7. Existing tenant (created before ADR-0033, no key) stays off until opted in
incus project get <prefix>-<old-tenant> user.sandcastle.v2.tailnet-egress   # empty
sc tailscale egress <old-tenant> on && sc-adm tenant create <old-tenant> ...  # then steps 2-5 apply
```

PASS: step 1 reads on for the fresh tenant. In step 5 the remote peer behind
another sidecar's subnet route answers once the ACL allows it, and internet
traffic still leaves via `.1`. Step 6 fails closed, and step 7 shows an
existing tenant untouched until it opts in.

---

## Appendix — Problems encountered & fixes (keep updating)
Log every problem hit while running this e2e and how it was resolved, so the runbook
stays truthful and self-healing.

| Problem | Root cause | Fix |
|---|---|---|
| **(2026-07-10 run)** `sc-adm tenant delete --yes` → `unknown flag: --yes` | #52 dropped the flag registration while the code still read `yes` and the error still told you to pass `--yes` | Flag restored. `TestDestructiveCommandsRegisterYes` walks both command trees and requires `--yes` on every `delete`/`destroy`/`purge` |
| **(2026-07-10 run)** `sc enroll` reported success with `0 project remote(s)` — the client could not see its own machines | Three bugs: `--incus-endpoint` defaulted to a hardcoded host; `shortProjectName` hardcoded the `sc2-` install prefix; no fallback when the daemon already trusts the client keypair. All were hidden because "added zero remotes" counted as success | Endpoint derived from the base remote/token; prefix-agnostic project matching; certificate-based fallback; enroll now fails when it can add no project remote |
| **(2026-07-10 run)** `sc login` → `incus remote add: exit status 1` | The already-trusted fallback required the sidecar's tailnet address, unknown during a first login | Fall back to the addresses the enrollment token advertises |
| **(2026-07-10 run)** `sc-adm tenant set-ssh-key` → `Storage pool not found`, then changed nothing | `CreateStorageVolumeFile`'s first argument is a **pool**; the code passed the Incus project. And the key was written to a metadata file no code reads — machines take the key from the app project's default-profile cloud-init | `SetTenantSSHKeyV2` updates `user.sandcastle.v2.sshkey` on the infra project and re-renders every app project's default profile. The test fake now rejects a project-shaped pool |
| **(2026-07-10 run)** `sc c <machine>` → `Host key verification failed` after a delete + recreate | Tenant machine IPs recycle inside the tenant `/24`, so host keys change. v1 pruned the stale entry; the v2 connect path never did | Sandcastle host keys live in `~/.config/sandcastle/known_hosts`; the entry for the target IP is dropped before connecting |
| **(2026-07-10 run)** `sc-adm tenant status <t>` printed **another install's** tenant | Two installs share one Incus daemon; the admin path did not scope by install prefix | `tenant status` / `tenant list <t>` / `set-ssh-key` scope by `IncusProjectPrefix`; `tenant list` with no argument still spans installs |
| **(2026-07-10 run)** A machine in a project created after its tenant served **no HTTPS** (`SIGNER=http://:9443`) | `CreateProjectV2` rendered the default profile without `DNSAddress`, so the machine Caddy's signer URL was empty | `tenant.DNSAddressForCIDR` derives it; `ensureV2AppProfile` now refuses to render a profile with an empty address |
| **(2026-07-10 run)** `sc project set-cloud-identity` / `set-docker-autostart` were no-ops; `sc project delete` deleted nothing | All wrote a `.sandcastle/*` file on the workspace volume that **nothing reads**. `Summary.Projects` is built from Incus projects | Settings persist on the project's own Incus project config and are read back by `v2Summaries`; `sc project delete` deletes the Incus project. A tenant certificate may not delete a project and the tenant plane has no delete endpoint — use **`sc-adm project delete <tenant> <project>`** |
| **(#68 → #70, 2026-07-10)** Tenant Storage Shares under v2 | The v1 layout (#68) was fixed and the flow verified live (create → accept → read-only mount). But the share **registry** lives in a user-writable `/workspace/.sandcastle/storage_shares` file a tenant can forge (#70), so the feature is not safe to present as supported | **Gated off.** `sc share *` exits with "not yet supported on v2 (#70)" and the Auth App share endpoints return 501; `sc status` no longer reports share health/counts. The #68 layout fixes and the plumbing stay in place, dormant behind the gate, ready for when the registry moves off the user-writable volume. Do not test shares in this runbook until #70 lands |
| **(2026-07-10 run, harness)** "the fix didn't work" for a whole hour | `incus file push` onto a **running** executable fails with `text file busy`; the error was being discarded, so the auth-app appliance kept running the pre-fix binary | Deploy stops the unit, pushes beside the target and renames over it, and **verifies every binary by sha256** |
| Appliance services won't start (`systemctl` "not booted with systemd") | Launched from an **OCI** image (app container, no systemd PID1) | Use a **CONTAINER-type systemd** image (`d31c34fadc08` / `images:debian/13`) |
| Caddy re-issues certs / ignores copied ones | Under systemd Caddy has no `$HOME` → wrong storage dir | Pin `storage file_system /root/.local/share/caddy` in the Caddyfile |
| `sc`/`sc-adm` against a multi-address remote → `lookup <addr>,https: no such host` with a concatenated address | **Solved (2026-07-04):** newer incus CLIs store a multi-address token enrollment as a comma-joined `addr` plus `last_working_address`; the vendored incus SDK's `cliconfig` predates that format and treats the joined string as one URL — the `incus` binary works while every SDK-based `sc` call fails | **Fixed:** `incusx.LoadCLIConfig` (used by every SDK connection) normalizes multi-address remotes to `last_working_address` (else the first address) |
| `incus file push` → `text file busy` | Overwriting the binary the appliance is running | `systemctl stop` the service, push, `start` |
| `incus launch big:<fp>` in the tenant project → "Image not found" | Tenant `default` project has its own image store (`features.images=true`) | `incus image copy … --target-project sc2-<tenant>-default` first |
| Sidecar has no CoreDNS/Tailscale | Neither is in Debian apt | CoreDNS **binary** download; Tailscale **official apt repo** (`installV2SidecarPackages`) |
| Sidecar Tailscale shows `Logged out` after create | `tailscale up` ran before `tailscaled` was ready | Readiness wait + retry + `tailscale ip -4` gate in `v2TailscaleUp` |
| `:3000` server won't start / `setsid` hangs `incus exec` | Minimal image lacks `python3`; detached process blocks the exec stream | `apt-get install python3`; start via `systemd-run --unit=app --collect` |
| Machine name doesn't resolve in CoreDNS | No A-record auto-registration on machine create yet | Add the record to `db.e2etest` + bump SOA + `systemctl restart coredns` (auto-reg TODO) |
| Tenant machine SSH refused / no `dev` user | Plain image has no cloud-init → profile user-data never applied | Launch tenant machines from `images:debian/13/cloud` (has cloud-init) |
| `create` / appliance deploy → `Image not provided for instance creation` | Historic: the launch code only resolved *local* aliases/fingerprints, so a stock `images:debian/13` ref wasn't pulled | **Fixed:** `imageInstanceSource` now turns an `images:…`/`ubuntu:…` ref into a simplestreams **pull** — stock images work with no pre-caching. (Bare alias/fingerprint still means a local image; the Incus server needs outbound access to `images.linuxcontainers.org`.) |
| Second v2 tenant → `dnsmasq: failed to create listening socket for <gw>: Address already in use` | Occupancy was `tenant.List`+`OccupiedCIDRs`, which only surfaces v1 `kind=tenant` projects; v2 tenants (`kind=infra`) were invisible, so the allocator re-picked the pool's first `/24` | **Fixed:** `tenant.CIDRAllocationInputs` scans v1+v2 projects for occupancy; also point pools clear of v1 (`10.248.x`) as defense-in-depth |
| Re-provision/login of an existing tenant → `Device IP address … not within network … subnet` | The v2-aware occupancy fix counted the tenant's OWN `/24` as occupied and allocated a fresh one that didn't match the existing bridge | **Fixed:** `CreateRequest.PreferredCIDR` reuses the tenant's existing `/24` (idempotent) |
| Auth-app tailnet key ignored / sidecar `Logged out` | `SANDCASTLE_AUTH_TAILSCALE_AUTHKEY` line in `/etc/sandcastle/auth-app/env` was mangled by repeated `sed` edits (concatenated key + var name) | Rewrite the line cleanly from `.env.sc2`: `sed -i "8s\|.*\|SANDCASTLE_AUTH_TAILSCALE_AUTHKEY='<key>'\|" env`, then restart |
| `sc login`/`ssh` needs the running fat binary on appliances | Appliances still ran a pre-v1-removal binary | `systemctl stop`, `incus file push bin/linux-amd64/sandcastle …/usr/local/bin/sandcastle-admin`, `systemctl start` on `sc2-broker` **and** `sc2-auth-app` |
| SSH `Too many authentication failures` reaching a tenant machine | The local ssh-agent offered many keys before the right one; server cut off at 6 | Add `-o IdentitiesOnly=yes -i ~/.ssh/sandcastle_ed25519` |
| `enroll` enrolls the base remote but project remote fails with `Error: EOF` | `--incus-endpoint` **defaults to `https://big.thieso2.dev:8443`** — wrong/unreachable on any other Incus host | Re-run `sc enroll <tenant> --incus-endpoint https://<host>:8443` (idempotent, no token needed on re-run) |
| `incus config device add <ct> tun unix-char …` on a RUNNING client CT → `Failed to add mount for device inside container` | tun unix-char hot-plug into a live CT fails (Incus 7.2) | `incus stop <ct>` → `device add` → `start` (cold-add works) |
| `dig @127.0.0.1 …` in the sidecar silently empty | stock Debian sidecar has no `dig` (dnsutils not installed by provisioning) | `apt-get install -y dnsutils` in the sidecar before DNS PASS checks (Phase 8 already does; Phase 7 checks need it too) |
| Two LIVE sidecars (different hosts/runs) both hold `enabledRoutes` for the SAME `/24` (e.g. both auth-app stacks allocate `10.250.0.0/24` first) | Every deployment uses the same default CIDR pools, and prune-on-approve only removes *same-hostname* stragglers — a sibling environment's online router survives | Verify your sidecar owns `Self.PrimaryRoutes` after provisioning; for parallel test envs use distinct pools per host, ephemeral tailnet keys, or tear down the sibling before the run |
| Client's ping to the tenant gateway succeeds (sub-ms!) yet login's routing check fails | ANOTHER deployment's bridge on the client's LAN path uses the same `/24` — the "reply" came from the local network, not the tenant (the check rejects non-tailnet egress by design) | Delete/renumber the colliding stale bridges (`incus network delete <sc2-…>` on the old host); the diagnosis now prints the answering local address |
| **(2026-07-17 Phase 10 run)** `sc c` dialed `dev@` against machines whose login user is `sc` — SSH refused | An admin `tenant create` re-run without `--unix-user`/`--ssh-key` clobbered the tenant's stored user/key back to `dev`/empty (defaulting request + additive metadata converge) and re-rendered every default profile with them (#134) | `ProvisionReuseInputs` now returns the stored user + SSH key and `PlanCreateV2` reuses them when the request is blank (the Existing\*-fallback pattern the default project already had); explicit flags still replace. A hit tenant self-heals on the next `sc login` |
| **(2026-07-22)** `sc c <project>:<m>` that CREATES the machine → `REMOTE HOST IDENTIFICATION HAS CHANGED`, and the identical command right after works | "Port 22 answers" was taken as "the host keys are final". On a first boot sshd starts with the keys the image left behind, then cloud-init's `ssh` module deletes and regenerates all of them and restarts sshd. `sc` pinned the pre-regeneration keys with `StrictHostKeyChecking=yes` (silently — adds are verbose-only), and the read even straddled the delete: it got ed25519 + ecdsa and no rsa | `sc c` waits for `/var/lib/cloud/instance/boot-finished` before reading, and cross-checks the Incus-API read against what port 22 serves (`hostKeyDisagreement`) before pinning; a mismatch re-reads until it settles |
| Making a subnet-resident machine a tailnet node breaks its OLD inbound reachability | Asymmetric routing: callers still reach it via the other router's subnet route, but its replies now leave via its own `tailscale0` and the caller's tailscaled drops them (source not in that node's allowed IPs) | Don't dual-home test clients: a client VM is EITHER reached via someone's subnet route OR is a tailnet node. For the e2e use a dedicated client VM that is a node (see the two-VM note) |
| `sc list`/`sc create`/`sc incus` on a v2 tenant → `Sandcastle tenant … not found` / `permission for project "sc-<tenant>"` | The v1 command family resolved tenants via `kind=tenant` projects and `sc-<tenant>` naming; v2 tenants have neither | **Fixed:** `tenant.List` surfaces v2 tenants from their `kind=project, version=2` Incus projects; `sc create` launches stock cloud images for v2 (`--image`/`--vm`); `sc incus*` scope to the v2 project names |
| `sc login --force` on a v2 tenant WITH machines → `reconcile User SSH Public Key … Instance not found: default-dev3` | Making v2 tenants visible to `tenant.List` armed the auth-app's v1 per-machine key reconciler, which uses v1 `<project>-<machine>` instance naming | **Fixed:** v2 tenants skip the v1 reconcile/stamp (the key lives in the profile; rotation reaches machines via the shared /home) |
| `sc delete <machine>` on a v2 tenant → `Sandcastle tenant … not found` even though `sc list` works | `filterTenantProjects` (tenant-filtered store used by lifecycle/plan paths) dropped every non-`kind=tenant` project, so v2 tenants vanished before the v2 branch could run | **Fixed:** the filter keeps `kind=project`/`kind=infra` projects whose `user.sandcastle.tenant` matches; `sc delete/start/stop/restart` now act on v2 freeform instances (Phase 7c) |
| Login user cannot write `/workspace` (`drwx--x--x root root`) | The shared volume was created with default root ownership; nothing chowned it | **Fixed:** volumes are created with `initial.uid/gid=2000, initial.mode=0775`; pre-existing tenants: one-time `chown 2000:2000 /workspace && chmod 0775 /workspace` from any machine (shared volume → fixes all) |
| On a host WITHOUT idmapped mounts (e.g. a `dir` storage pool), a **VM** cannot SSH when a CT wrote the shared `/home` first — the VM sees it owned by the CT idmap (`1002000`) and sshd StrictModes rejects it | idmapped mounts (needed for `security.shifted`) are absent, so a shared `/home` cannot show consistent ownership to both a CT and a VM | **Fixed:** the shared `/home` is opt-in — machines get a local `/home` unless created with `--home-share` (the `homeshare` profile), so SSH always works; `/workspace` stays shared. On a host without idmapped mounts, `--home-share` still hits this: provisioning logs a WARNING and the volume is unshifted. Enable idmapped mounts (a zfs/btrfs pool) for a shared `/home` across CT + VM. |
| SSH into a **VM** fails `Permission denied (publickey)` while the CT works; VM sees `/home/dev` owned by `1002000` | CT writes to the shared volume through its idmap; without `security.shifted` a VM (virtiofs, no shift) sees raw shifted owners → sshd StrictModes rejects the foreign-owned `~` | **Fixed:** shared volumes are created with `security.shifted=true`; pre-existing tenants: stop machines, `incus storage volume set default home security.shifted=true` (and `workspace`), start, then `chown -R 2000:2000 /home/<user>` once from a VM (raw view) |
| `sc list`/`sc c` on a enroll-enrolled client → `tenant is required` | `enroll` never persisted `tenant`/`remote` into `~/.config/sandcastle/config.yml` (only the login path did) | **Fixed:** `enroll` saves the tenant + base remote as local defaults |
| Second `sc login` re-runs the whole device flow instead of `Already logged in` | `/api/tenants` filtered accessibility through the v1 `ListTenantUsers` metadata, which v2 tenants don't have — the saved-token check concluded the tenant was "no longer accessible" | **Fixed:** a v2 personal tenant is accessible to the user whose key names it; also fixes `sc tenant list` for v2 |
| Tenant CIDR ignores `bootstrap --cidr-pool` when created via `incus exec … tenant create` | The flag lands in the broker **service** env (`/etc/sandcastle/broker/env`), but a direct `incus exec` CLI call doesn't inherit an EnvironmentFile | Source it in the exec: `incus exec sc2-broker … -- sh -c '. /etc/sandcastle/broker/env && export SANDCASTLE_CIDR_POOL && sandcastle-admin tenant create …'` |
| **(fixed 2026-07-09, [#53](https://github.com/moyn-dev/sandcastle-incus/issues/53))** `sc c <machine> -- sh -c '<script>'` silently misbehaves: `sh -c 'echo hi'` prints an empty line, `sh -c 'id -un'` prints the full `id` output, `touch X && …` reports "missing file operand" | `internal/cli/create_v2.go:266` does `sshArgs = append(sshArgs, command...)` and execs `ssh` — `ssh` joins its trailing args with **spaces** into one remote command string that the remote shell re-splits, so `sh -c` receives `echo` and `hi` as separate words. `sc incus exec` is unaffected (argv goes over the Incus API) | **Fixed:** `remoteCommandLine` renders argv as ONE shell-quoted command line before it reaches `ssh` (a lone argument still passes through raw, so `sc c web -- 'ls -l /tmp'` stays a shell snippet — matching the v1 path `incusx.remoteShellCommand`) |
| **(fixed 2026-07-09, [#54](https://github.com/moyn-dev/sandcastle-incus/issues/54))** A second user's `sc login` to an install **destroys the first user's enrollment on that client**: afterwards `sc list`/`sc status`/`sc c` all fail with `The remote "sc-<install>" doesn't exist` | The enrolled Incus remote is named per **install** (`sc-<auth-hostname>`), not per (install, user). A second user's login removes that remote and re-adds it; the re-add fails with `Failed to create certificate: Client is already trusted` (the client cert is already trusted from the first enrollment), leaving **no** remote behind | **Fixed:** enrollment renames the existing remote aside, adds the replacement, and only then drops the backup — a failed re-enrollment rolls back and prints "Enrollment failed; kept the existing remote". The underlying `Client is already trusted` refusal remains (the certificate-based fallback needs a tailnet address), but it is no longer destructive |
| **(fixed 2026-07-09, [#51](https://github.com/moyn-dev/sandcastle-incus/issues/51))** Rotating the login SSH key (regenerating `~/.ssh/sandcastle_ed25519`, then `sc login --force`) locked the user out of every EXISTING machine — `sc c web` → `Permission denied (publickey)` | The key is baked in once by cloud-init at create. Provisioning re-stamps the default-project profile, which only reaches machines created afterwards. The auth-app's per-machine reconciler was **skipped entirely for v2**, on the belief that "rotation reaches existing machines via the shared /home" — it does not, until some *new* machine's cloud-init happens to rewrite `authorized_keys` (creating one does repair it, which is why this looked intermittent). Two further traps: v2 machine listings carry no `LinuxUser`, so the reconcile script wrote to `/home/<github-user>`, and `op.Wait()` does not fail on a non-zero script exit, so that wrote nothing and reported success | **Fixed:** the reconciler is v2-aware (bare instance names, per-project Incus projects, the tenant's `UnixUser`), runs on every login, writes once per project (machines share one `/home` volume), skips stopped machines, and now surfaces a non-zero script exit |
| **(fixed 2026-07-09, [#55](https://github.com/moyn-dev/sandcastle-incus/issues/55))** `sc status` reported three errors on a perfectly healthy v2 tenant: `cidr: missing`, `topology: error (… permission for project "sc2-<tenant>-default-infra")`, `shares:reconcile: error (user not found / not granted access to tenant …)`; the auth-app logs a matching `POST /api/shares/reconcile status=403` | The topology check derives the infra project with the **v1** rule `naming.go:197` → `mainProjectName + "-infra"`, i.e. `sc2-<tenant>-default-infra`. Under v2 the infra project is `sc2-<tenant>` (no suffix). `Private CIDR` and the shares reconcile are broken in the same v1-vs-v2 way | **Fixed:** topology now uses `summary.InfraProject` (the v2 infra project `sc2-<tenant>`). A restricted tenant certificate is not granted the infra project at all, so `cidr` and `topology` report **unknown** with the reason instead of a red error, and `requireTenantAccess` grants a v2 personal tenant to the user whose key names it (the shares 403). Live: `cidr: unknown (stored on the infra project sc2-e2edns …)`, `topology: unknown (… run from an admin remote)`, `shares:reconcile: ok` |
| **(fixed 2026-07-09, [#56](https://github.com/moyn-dev/sandcastle-incus/issues/56))** `sc login` prints `Note: tenant CA trust install failed: … permission denied`, and its suggested follow-up `sc trust install <tenant>` also fails | `internal/localtrust/store.go` writes `/usr/local/share/ca-certificates/<name>.crt` and runs `update-ca-certificates` with **no privilege escalation**. Plain `sudo` fails differently — it resets `$HOME`, so the login config is unreachable (`… (log in first)`) | **Fixed:** `localtrust` escalates only the privileged operations (write the CA, `update-ca-certificates`) via `sudo`, and only after the direct attempt is refused — so the rest of the command keeps the caller's `$HOME` and the login config stays reachable. `update-ca-certificates` sits in `/usr/sbin` (off an unprivileged `PATH`), so exec's *not found* is treated as a privilege symptom too. Plain `sc trust install <tenant>` and `sc login` now both work unprivileged. See Phase 8b |
| **(fixed 2026-07-10)** Behind a Cloudflare tunnel, a first login whose tenant takes >100s to provision dies with `auth app device poll: error code: 524`; every retry 524s too | `POST /api/device/poll` ran provisioning INSIDE the request. A Cloudflare tunnel gives the origin ~100s before answering the client 524. A first tenant on a quiet host took 46.7s and squeaked under; a **second** tenant took 142.6s. The per-device lock then made every following poll queue behind the running one, so they 524'd as well | **Fixed:** provisioning runs in the background on a detached context; the poll waits a bounded `devicePollProvisionWait` (20s) and otherwise answers `pending`, so the client keeps polling (it already prints "server is provisioning"). A poll that cannot claim the lock answers `pending` immediately instead of queueing. The provisioning result (Incus add token, remote name, project, CIDR) is NOT persisted in `device_logins`, so it is held in memory until a later poll collects it. Live: a 53.3s provision, polls returning in 0ms, login succeeded |
| **(fixed 2026-07-10)** `sc status` on a v2 tenant with NO shares reports `Unreconciled share machines: 1` while `shares:reconcile` says `ok` | The share reconciler used the v1 `<project>-<machine>` instance name inside the tenant's single Incus project, so on v2 it looked up `default-web` in `sc2-<tenant>-default` and every container came back `Instance not found` → `status: failed`. `sc status` then reported `ok (N machine(s) checked)` anyway, because it never consulted `ReconcileResult.HasFailures()` | **Fixed:** the reconciler resolves v2 instance names (bare) and per-project Incus projects, and `sc status` reports `error` naming the failing machines when any machine failed |
| **(fixed 2026-07-10)** After `sc config set remote <other-install>`, `sc status` shows `shares:reconcile: error (auth app share reconcile: user not found)` — while the same token authenticates fine against the OTHER install | The CLI auth token is minted by one install's Auth App. `sc config set remote` re-pointed `auth_hostname` and (since #60) `broker`, but left `auth_token` — so the CLI presented install B's bearer token to install A (`A → 403`, `B → 200`), carrying a credential across a trust boundary | **Fixed:** `sc login` records the token per install (`auth_tokens:` map keyed by Auth Hostname) and `sc config set remote` swaps it, printing `Auth token switched to this install's token.` With none recorded for the target install it is **cleared**, so the next call fails loudly instead of shipping another install's credential |
| **(fixed 2026-07-09, [#60](https://github.com/moyn-dev/sandcastle-incus/issues/60))** `sc config set remote <other-install>` leaves `broker:` pointing at the PREVIOUS install's tenant gateway, so `sc trust install` fetches the wrong install's CA (`Sandcastle idefix tenant CA` while the remote is the `castle` install) and HTTPS then fails `verify=20` | `sc config set remote` re-points `remote` and `auth_hostname` but never `broker`; only `sc login` rewrites it. `sc trust install` derives the sidecar leaf signer (`.3`) from the saved broker URL | **Fixed:** `sc login` records the Broker URL per install (`brokers:` map, keyed by Auth Hostname) and `sc config set remote` re-points it — printing `Broker re-pointed to "…" for this install.` A login predating the map leaves nothing recorded, so the broker is **cleared** rather than left aimed at the previous install. The trust plan is now install-scoped too |
| **(fixed 2026-07-09, [#61](https://github.com/moyn-dev/sandcastle-incus/issues/61))** `sc trust uninstall <tenant>` reports success but removes nothing on a v2 tenant | The install path names the file after the CA's CN fetched from the sidecar signer (`sandcastle-<suffix>-tenant-ca.crt`); `localtrust.PlanUninstall` derives the trust name the v1 way, so the computed filename never matches and `os.Remove` hits `ErrNotExist` (treated as "already absent") | **Fixed:** the plan names a v2 trust entry after the tenant's DNS **suffix** (`Sandcastle <suffix> tenant CA`), which is the signer's CN — so uninstall targets exactly what install wrote. An uninstall that finds nothing now says `No trusted CA named "…" was installed; nothing to remove.` instead of reporting success |
| **(obsolete — #52 removed the `sc route` command family)** Public routes were unusable under Cloudflare-tunnel ingress | `--ingress cloudflare` deliberately deploys **no broker appliance**, and public-route DNS proof needed a public-IP infrastructure host | Public routes and the whole `sc route` command family were **removed** with tenant v1 (see the #52 row below); there is no longer any command to run here |
| `sc create dev` succeeds but the machine does NOT show in `sc list` (two installs, same tenant name on one daemon) | `sc list` (also `sc project`, `sc dns/trust`, `sc status`) resolved the tenant by NAME only over the unscoped `tenant.List` — the other install's same-named tenant sorts first and shadows this one; only create/connect/lifecycle/incus were install-scoped | **Fixed:** those commands resolve via `scopedListTenants` (`tenant.ListForPrefix` keyed on the current remote's install prefix); regression test `TestListMachinesScopedToCurrentInstall` |
| Shared `/home` silently NOT shared (VM can't see the CT's `/home` writes); `home` volume exists but is attached to no profile | `SupportsIdmappedMounts` keyed on `kernel_features["idmapped_mounts"] == "true"`, and **Incus 7.x stopped populating `kernel_features`** (always `{}`) — so every 7.x host looked idmapped-less and provisioning omitted the shared `/home` (and created both volumes unshifted) | **Fixed:** an ABSENT `idmapped_mounts` entry now means supported (the Incus 7.x kernel floor ≥ 5.15 includes it); only an explicit `"false"` disables the shared `/home`. Regression test `TestKernelFeaturesSupportIdmappedMounts`. **e2e check:** after provisioning, `incus profile show default --project <prefix>-<tenant>-default` lists the `workspace` device and `incus profile show homeshare …` the `home` device (they were on one profile until the 2026-08-06 split), and both volumes have `security.shifted=true` |
| `sc login --force --dns-suffix other` prints the immutable-suffix error, then hangs polling for ~10 min ("device login polling timed out") while the server re-attempts provisioning every poll | A provisioning failure always left the device login `pending` (correct for transient bring-up errors, wrong for deterministic user-input errors) | **Fixed:** terminal errors (`tenant.TerminalProvisionError`: immutable-suffix conflict, rejected suffix) DENY the device login; the client fails fast with `device login denied: <message>` and exit 1. Regression test `TestDevicePollDeniesLoginOnTerminalProvisioningError` |
| Two installs on one client (Linux): only ONE suffix ever resolves via `getent` — direct `dig @<sidecar>` works for both, and which zone dies varies | Per-domain DNS routing in systemd-resolved only works ACROSS link scopes; the global resolved.conf.d drop-ins merged both tenant servers + public upstreams into ONE flat list where only the rotating "current server" is asked — an authoritative NXDOMAIN from the wrong server ends the lookup (and the tenant servers' REFUSED responses rotate the current server onto the public upstream, killing both zones) | **Fixed:** per-suffix link scopes — `sandcastle-dns-<suffix>.service` creates a dummy link (`scdns-<hash>`, 169.254/16 addr — no address = no active scope) pinned to `DNS=<CoreDNS> Domains=~<suffix>`, `PartOf=systemd-resolved.service` so a resolved restart re-applies it; login removes any legacy drop-in. The sidecar CoreDNS also now REFUSES tailnet (100.64/10) sources outside its zone instead of forwarding them upstream (`acl` block) — machines on the bridge keep recursion. Tests: `TestSystemdResolvedUnitCreatesPerSuffixLinkScope`, `TestRenderInitial` |
| `sc-adm tenant delete <v2-tenant> --yes` prints "Deleted runtime resources … durable state preserved" but deletes NOTHING (all v2 projects, machines, sidecar, bridge survive) | `PlanDelete` is v1-shaped: it computes `sc-<tenant>` resource names that don't exist for a v2 tenant, and every per-resource delete is ignore-not-found — a silent no-op reported as success | **Fixed:** `tenant delete` detects a v2 tenant (install-prefix-scoped, `PlanDeleteV2`) and tears down app projects (machines, images, shared volumes, profiles), infra project (sidecar), and bridge via `DeleteTenantV2`; without `--purge` it REFUSES (v2 deletion is all-or-nothing — the shared volumes live in the app projects). Validated live on the `id` install with the `sc2` install's same-named tenant untouched. Tests: `TestPlanDeleteV2` |
| First `sc login` fails at the device poll with `store User SSH Public Key … database is locked (5) (SQLITE_BUSY)` | The new svclog sink writes a request/span row per request into the SAME SQLite DB as the device poll; `OpenDatabase` configured pragmas via a one-off `Exec` (one pooled connection only) and left the default rollback journal with no busy timeout | **Fixed:** pragmas moved into the DSN so every pooled connection gets them — `busy_timeout(10000)`, `journal_mode(WAL)`, `foreign_keys(1)`, `synchronous(NORMAL)`. Test: `TestOpenDatabaseConfiguresWALAndBusyTimeoutOnEveryConnection` |
| Client `getent hosts <machine>.<project>.<suffix>` fails ONE lookup after every resolved restart AND after every ~5-min DNS-idle period, while direct `dig @<CoreDNS>` always works; journal shows `Using degraded feature set UDP…`/`…TCP…` for the tenant server | systemd-resolved binds a link scope's UDP sockets to the scope's interface; the Sandcastle scope lives on a **dummy** link, so resolved's UDP queries to the off-link tenant CoreDNS were transmitted into the dummy and dropped (tcpdump: zero packets on any real interface). resolved only worked after silently degrading the server to TCP — and it re-probes UDP after each idle grace period, failing the caller's lookup each time | **Fixed:** the per-suffix unit now runs the long-lived **`sc dns-proxy`** daemon: it owns the dummy link, listens on the link's OWN 169.254 address (bound-to-link delivery of an on-link address works), pins the resolved scope to that address, and forwards UDP+TCP to the tenant CoreDNS over normal routing — UDP+EDNS0 works natively, no degradation ladder at all. Tests: `TestSystemdResolvedUnitCreatesPerSuffixLinkScope`, `TestServeDNSProxyForwardsUDPAndTCP` |
| Two installs, one client, URL-named remotes (`sc-<install-label>`): `sc list`/`sc incus`/`sc status` under install A's remote show install B's machines/project (`INCUS_PROJECT=<other-install>-…`) | `installPrefixFromRemoteName` only inverts the LEGACY remote shape `sc-<prefix>-<tenant>`; the URL-based names carry no prefix, so it returned "" and every tenant lookup ran **unscoped** — the other install's same-named tenant won, resurrecting the cross-install shadowing | **Fixed:** the install prefix is now derived from the remote's **pinned project** in the shared incus config (`remotes[<remote>].project` = `<prefix>-<tenant>[-<app>]`), with the legacy name-shape inversion as fallback. Test: `TestInstallPrefixFromRemotePinnedProject` |
| `sc-adm tenant create` on a host with the base image already cached returns success in ~5s — but the sidecar has NO CoreDNS/Tailscale (unit `failed`, `/usr/local/bin` empty); every freeform-tenant DNS/SSH check then fails. Re-running create "fixes" it | TWO stacked defects. (1) The SDK's `op.Wait()` on an exec operation only fails when the OPERATION fails — a script that ran and exited nonzero still "succeeds" (the exit code is in `Metadata["return"]`), so every `execSidecar` failure was silently swallowed. (2) With a cached image the container reaches RUNNING in ~1s, and the package-install exec raced the boot: apt had no network yet and failed — invisibly, per (1). A slow first-time image pull (the login-path timing) let the container boot first, masking the race | **Fixed:** `execExitError` surfaces nonzero command exits from every sidecar exec (install, configure, tailscale, CoreDNS restart), and `ensureV2Sidecar` now ends with `waitV2SidecarBoot` — an in-container wait for `systemctl is-system-running` ∈ {running, degraded} and a tenant IPv4 on eth0 — before any provisioning exec. Test: `TestExecExitErrorSurfacesNonzeroCommandExit` |
| Machine record present in the sidecar zone FILE and `coredns` active, yet the name doesn't resolve for up to ~1 min (which check flakes varies run to run) | The DNS reconciler's post-write CoreDNS reload exec ran with no stderr capture and no exit-code check — a failed reload (sidecar mid-provisioning, unit not yet installed) was invisible, and the next pass's live-file compare then SKIPPED the reload forever; CoreDNS's file-plugin ~1-minute reload timer was what eventually served the zone | **Fixed:** the reload exec captures stderr and propagates the command exit code (`execExitError`); a failed reload now surfaces in the auth-app log and leaves `lastZone` unset so the pass retries |
| `scripts/e2e-v2.sh`: RED exit before the summary, spurious canonical-name PASS (an `fe80::` from the machine itself), and its cleanup leaving app projects + the tenant bridge behind (poisoning the next run's CIDR allocation with `dnsmasq: Address already in use`) | Three script defects: `set -o pipefail` killed the script on the first non-resolving `getent` in a pipeline; `getent hosts` prefers AAAA and nss-myhostname answers the machine's OWN canonical name; the manual cleanup predated the v2 shared home/workspace volumes (a project won't delete while they exist) and its stack check predated `sc-adm install`'s `sc2-infra` project | **Fixed:** resolver checks use `getent ahostsv4` with `|| true` guards and 60s patience; cleanup calls `sc-adm tenant delete --yes --purge` first and its manual sweep detaches+deletes the shared volumes; the stack check accepts the auth-app in `sc2-infra` or legacy `infrastructure` |
| **(2026-07-17 run, majestix)** SECOND tenant on a shared client keypair: `sc project create <p>` → 500 `extend tenant certificate … restricted certificate "sandcastle-<tenant>" not found` — while `sc create`/machines work fine for that tenant | Incus keys trust by fingerprint: the keypair's ONE trust entry is named after whichever tenant enrolled it FIRST (`sandcastle-<first-tenant>`). Login provisioning unions the second tenant's projects into that entry **by fingerprint** (`EnsureClientCertificate`), but the tenant plane's cert extension looked the entry up **by name** and missed | Device login now records the client certificate on the user (`users.client_certificate_pem`); `POST /api/projects` passes it through and the grant falls back to the same fingerprint union when the name lookup misses (`extendTenantCertificate`); the broker plane passes its mTLS peer certificate. Tests: `TestExtendTenantCertificateFallsBackToFingerprintUnion`, `TestGrantNotFoundErrorIsSentinel` |
| **(2026-07-17 run, majestix)** `sc route delete <host> --yes` refuses with "refusing to delete route without --yes" — the flag it just got | `newRouteDeleteCommand` registered `--yes` but never read it; every call fell into the interactive confirm, which errors without a TTY | The command gates the confirm on `!yes` like every other delete. Tests: `TestRouteDeleteHonorsYesWithoutTTY`, `TestRouteDeleteWithoutYesRefusesNonInteractive` |
| **(2026-07-17 run, majestix)** `sc-adm auth-app deploy` onto a RUNNING appliance dies mid-push with `write unix @->/var/lib/incus/unix.socket: write: broken pipe` (first on the auth-app binary, then on caddy) | The deploy pushed binaries **over the running executables** — ETXTBSY aborts the Incus file-push stream. Manually stopping `sandcastle-auth-app` only moved the failure to caddy | `writeApplianceFile`/`writeBrokerFile` push to `<path>.sandcastle-push` and `mv -f` over the target — rename swaps the directory entry while the running program keeps its old inode. Redeploy now works with every service running |
| **(2026-07-17 run, majestix)** `scripts/e2e-route.sh` died silently after its first PASS; after one fix it failed `machine e2eroute never got an IP` twice | Three script defects: (1) under `set -e -o pipefail` the first empty IP poll's `grep` exit-1 killed the script; (2) `head -1` on the project image list picked the **VM** image and launched it without `--vm` (boots nothing); (3) a name-filtered `incus list <remote>:<name>` returns an **empty set** on Incus 7.2, so the poll never saw the IP | Poll guards with `\|\| true`, image pick filters `type==CONTAINER`, and the poll lists unfiltered + matches the name client-side (`awk`), like Phase 7b does |
| **(#115, fixed 2026-07-17)** Two DEAD keypairs' trust entries (previous installs, empty projects) silently regained `sc2-e2edns-backend` after this run's `sc project create backend` | `TrustManager.Grant` looks entries up by NAME and extends **every** match — any stale same-named entry is re-armed the moment a same-named tenant creates a project. The #113 sweep prevents new orphans but cannot retro-clean pre-fix ones | The tenant plane extends **fingerprint-first**: the caller's recorded certificate exactly (`EnsureClientCertificate`), then `GrantTenantFleet` syncs only same-named entries ALREADY holding one of the tenant's projects — dead/foreign entries are never touched. Name-based Grant remains only for logins predating the recorded certificate — and is itself hardened: `Grant` (the admin plane too: `sc-adm tenant grant`, the web grant) **skips entries with zero projects** (dead keypairs by definition post-#113) and errors loudly when every same-named entry is dead. Validated live (dead entry stayed empty in BOTH the tenant-plane and admin-grant paths; fleet/live entries extended; all-dead grant refused with remediation). Tests: `TestExtendTenantCertificateFingerprintFirst`, `TestGrantTenantFleetSkipsDeadAndForeignEntries`, `TestTrustManagerGrantSkipsDeadEntries`, `TestTrustManagerGrantAllDeadEntriesErrors` |
| **(#52, tenant v1 removed 2026-07-10)** Steps/PASS criteria that ran `sc route` (+ subcommands), `sc host`, `sc port`, `sc password`, `sc ssh-key`, `sc workload`, `sc dns refresh`, `sc incus-native`, `sc status <machine>`, admin `route-broker serve`, or `sc-adm … apply tenant` no longer have a command to run | Issue #52 removed the entire **tenant v1** topology (`kind=tenant` `sc-<tenant>` projects, `<project>-<machine>` instance names, and the `<project>-infra`/`<project>-native` companion projects). v2 (infra project `<prefix>-<tenant>` + one app project `<prefix>-<tenant>-<project>` + a CoreDNS sidecar) is now the only topology | **Fixed:** those user/admin commands and the `route`, `routebroker`, `hostoverride`, and `caddy/render.go` packages were deleted; public routes as a user feature are gone with `sc route`, and `sc-edge` vhosts are wired by hand (Phases 2/7b). This runbook is v2-only: `sc status` takes only a **tenant** name; `sc incus` requires a live v2 tenant (reads the app project off the tenant summary); `sc-adm tenant grant` restricts a user cert to the infra project plus `<prefix>-<tenant>-default`. The v1-only naming/metadata Go symbols were deleted too, and CI greps for them so the v1 shapes can't reappear |

---

## Appendix — Nested full-stack e2e (client CT drives the tenant via `sc login`)

A self-contained run where **one VM hosts the whole stack** (Incus + sc-edge +
auth-app + broker + the tenant sidecar + tenant machines) and **one nested
container is the tenant's client**, connecting with `sc login` and then exercising
the full tenant workflow. Validated on `sc2nest-vm1` (Debian 13, 4 vCPU / 16 GiB,
nested KVM) fronted by a Cloudflare tunnel.

### Host: latest Incus (Zabbly), not Debian's LTS
Debian 13 apt ships Incus `6.0.4` (LTS). For the newest feature release use the
Zabbly repo — this run used **Incus 7.2**:
```bash
sudo mkdir -p /etc/apt/keyrings
sudo curl -fsSL https://pkgs.zabbly.com/key.asc -o /etc/apt/keyrings/zabbly.asc
sudo tee /etc/apt/sources.list.d/zabbly-incus-stable.sources >/dev/null <<SRC
Enabled: yes
Types: deb
URIs: https://pkgs.zabbly.com/incus/stable
Suites: trixie
Components: main
Architectures: amd64
Signed-By: /etc/apt/keyrings/zabbly.asc
SRC
sudo apt-get update && sudo apt-get install -y incus
sudo usermod -aG incus-admin "$USER" && sudo incus admin init --minimal
```
Then deploy sc-edge (tunnel-only), auth-app, and broker as in Phases 1–2. The VM's
own `/dev/kvm` lets the tenant create **nested VMs** (`incus launch … --vm`).

### Client CT: prerequisites
The nested client container needs three things:
- **`incus-client`** — `sc login` shells out to `incus remote add` (`apt-get install -y incus-client`).
- **`tailscale`** with a **`/dev/net/tun`** device — the enrolled Incus remote is the
  sidecar's *tailnet* IP (ADR-0017), so the client must be on the tenant's tailnet:
  ```bash
  incus config device add <client> tun unix-char path=/dev/net/tun
  incus config set <client> security.nesting=true && incus restart <client>
  # inside the CT:
  curl -fsSL https://tailscale.com/install.sh | sh
  tailscale up --auth-key=$TAILSCALE_AUTH_KEY --accept-routes --hostname=<client>
  ```
- the **`sc`** binary (`incus file push bin/linux-amd64/sandcastle <client>/usr/local/bin/sc`).

### The run (from inside the client CT)
```bash
sc login https://$PUBIC_URL --simulate-token "$SIMULATE_TOKEN" --as thieso2 --skip-setup
export INCUS_CONF=~/.config/sandcastle/sandcastle-thieso2/incus
incus list --project sc2-thieso2-default                     # empty — reaches the sidecar over tailnet
incus launch images:debian/13/cloud deva --project sc2-thieso2-default        # CT
incus launch images:debian/13/cloud devb --project sc2-thieso2-default --vm   # nested VM
# … dig @<sidecar-bridge-ip> deva.thieso2 ; ssh dev@<ip> ; curl http://<ip>:3000 ; /workspace shared …
incus delete -f deva devb --project sc2-thieso2-default
```

**PASS (✅ validated):**
- `sc login` provisions the tenant + sidecar and enrols the remote at
  `https://<sidecar-tailnet-ip>:8443`; `incus list/launch/delete` of both a **CT and a
  nested VM** work over that remote.
- **DNS** auto-registration: `deva.thieso2`/`devb.thieso2` resolve at the sidecar CoreDNS.
- **SSH** as `dev` and an **HTTP app on :3000** respond on each machine.
- **Shared `/workspace`** — a file written on the CT is read on the VM and vice-versa.

### ⚠️ The one gating requirement: approve the tenant subnet route
The client reaches tenant machines (`10.x.x.N`: SSH, HTTP, and CoreDNS at `.3`) **only
once the sidecar's advertised `/24` subnet route is approved** on the tailnet. Every
sidecar is tagged **`tag:sandcastle`**, so the clean fix is the `autoApprovers` ACL
(see Prerequisites) — then the route approves the moment the sidecar advertises it, and
the client (with `--accept-routes`) reaches every machine. Without approval the sidecar's
own IP (`.3`) is reachable but machines behind it are not (`No route to host`), and
`sc login` (without `--skip-setup`) correctly **halts** at the routing check. Alternative:
approve manually in the Tailscale admin console. (There is deliberately no server-side
API-key path — approval is a tenant action on the tenant's tailnet.)

> **Stale sidecar devices blackhole an approved route.** Each teardown+rebuild (or a
> re-register) leaves the previous sidecar as a **dead tailnet device with the same
> hostname**, still advertising the tenant's `/24`. With several duplicates, Tailscale's
> subnet-router primary election can pick an **offline** one — so the route reads as
> approved yet the client still gets `No route to host`. When approving by hand,
> delete the old `sc2-<tenant>` devices in the admin console (or use an **ephemeral**
> auth key so they self-remove when offline). Symptom to recognise: the device's
> `enabledRoutes` shows the `/24` but the node's `Self.PrimaryRoutes` is `null`.

> **Co-located caveat:** in this all-in-one-VM topology the machines are also directly
> reachable from the **VM host** (host routing to the tenant bridge), which is handy for
> validation; but a *real* remote client depends on the approved subnet route, so that is
> what this appendix tests.


## Phase 12 — Public DNS Zones: Machine Public Hostnames + Let's Encrypt staging (ADR-0027/0028) ⚠️ 12a–12f ALL PASS 2026-09-13 (`docs/e2e-runs/`), 12g not yet run

A project claims a **Project Domain** under a Cloudflare zone the admin
registered; every machine created in it afterwards gets the derived **Machine
Public Hostname** `<machine>.<domain>`, and any machine can carry explicit
ones (`sc create --hostname`, `sc hostname add`, ADR-0028) — every machine
keeps its Machine Private Hostname (Tenant CA leaf, CoreDNS) and additionally
has a *set* of public names. Per public name: public `A` records (pointing at
the tenant-bridge address, reachable over the tailnet only) and one Let's
Encrypt certificate, ordered centrally over DNS-01 and pushed into the
machine's Caddy as its own site block. Spec: `docs/spec/public-dns-zones.md` +
`docs/spec/machine-hostnames.md`; user reference:
`docs/usage.html#public-dns-zones`, `#machine-hostnames`.

**Gate: `SANDCASTLE_E2E_CLOUDFLARE_TOKEN` + `SANDCASTLE_E2E_PUBLIC_DNS_ZONE`**
(a real, *dedicated* test zone the token can edit — `Zone > DNS > Edit` +
`Zone > Zone > Read` on that zone only). Put both in `.env.sc2`. **Absent →
the phase is skipped, not failed** — `make e2e-safe` prints
`SKIP: e2e Phase 12 …` and stays green; the Go test
(`TestPublicDNSZonePhase12E2E`) `t.Skip`s with the same reason.

The install is deployed with the Let's Encrypt **staging** directory (Phase 1:
`--acme-directory https://acme-staging-v02.api.letsencrypt.org/directory`), so
no production budget is spent and **browser trust is never asserted** — the
`openssl s_client` check reads the issuer and the SANs. The reconciler logs
every step as `auth-app zone reconcile: <hostname>: …`; read it with
`sc-adm incus exec <remote>:<prefix>-auth-app --project <infra-project> -- journalctl -u sandcastle-auth-app --no-pager`.
Every step below reads `sc`/`sc-adm` output; the few that look into the Auth
Database are marked **(DB)** and need `sqlite3` inside the appliance
(`apt-get install -y sqlite3` there — the stock image does not carry it).

Variables: `ZONE=$SANDCASTLE_E2E_PUBLIC_DNS_ZONE`, `RUN` a per-run id, the
project `zp`, its domain `e2e-$RUN.$ZONE`, the machine `web`. Machine
references are `<project>:<machine>` (`sc create zp:web`).

### Non-interactive variant (`scripts/e2e-pdz.sh`) — the one CI runs

```bash
# from an enrolled client: `sc login` done as a Sandcastle Admin, tenant tailnet route approved,
# dig/openssl/curl/jq on PATH, .env.sc2 carrying the two gate variables
SANDCASTLE_E2E=1 SANDCASTLE_E2E_REMOTE=<test remote> scripts/e2e.sh pdz   # sources .env.sc2, runs TestPublicDNSZonePhase12E2E → scripts/e2e-pdz.sh
SANDCASTLE_E2E=1 SANDCASTLE_E2E_REMOTE=<test remote> make e2e-safe        # same, after the unit + gated tiers
```

**The target guard (#497).** Phase 12 never runs against the caller's default `sc` remote: on a Kitchen Box that
is the production install, and a 2026-12-19 run created and removed a project, a machine and a zone there.
`scripts/e2e-target.sh` holds the guard; `scripts/e2e.sh pdz`/`publications`, `scripts/e2e-pdz.sh`,
`scripts/e2e-machine-publications.sh` and `scripts/e2e-kitchen-hostnames.sh` call it before any `sc` command.
With `SANDCASTLE_E2E=1` and the gate variables set:

- `SANDCASTLE_E2E_REMOTE` unset → exit 2, `refuses to run against the default sc remote`, before `go test` builds
  anything and before any `sc` call.
- `SANDCASTLE_E2E_REMOTE` without the e2e mark (`e2e` at the start of the name or after `-`, `.` or `_`: `e2e`,
  `e2e-pdz`, `kitchen-e2e`) → exit 2, `does not carry the e2e mark`, before any `sc` call.
- A marked name that `sc remote list --long` does not show as the current remote with an Auth Hostname → exit 2,
  `to an enrolled install with an Auth Hostname`. That check is offline.
- Otherwise the script prints `e2e target: sc remote <name>, Auth App <host>` and exports
  `SANDCASTLE_REMOTE=<name>`, so every later `sc` call runs against it, whatever `config.yml`, a `.sandcastle`
  file or the caller's own `SANDCASTLE_REMOTE` selects.

Enrol the test install under a marked remote name. The Go harness has no default remote either:
`LoadConfig` no longer falls back to `local`, and `Validate` refuses an empty `SANDCASTLE_E2E_REMOTE`, so the
`incus`, `images` and publication tiers name their target too. `scripts/e2e-shared-tenant.sh` (Phase 13) refuses
in local admin mode without `SANDCASTLE_E2E_ADMIN_REMOTE`. Without `SANDCASTLE_E2E=1` or without the gate
variables the tier still prints `SKIP:` and exits 0. The tests are
`internal/e2e/e2e_target_script_test.go`, with a stub `sc` whose default remote is a production install.
The script drives 12a → 12b (with the move to `machine` routing) → 12c/12d (create: `DNS:` + `Public name:` lines,
A records at `1.1.1.1`, the Project Certificate `ok`, `sc project status`,
`openssl s_client`, HTTPS on the derived name) → 12g (`sc create --hostname` with an apex-level name, the
derived name beside it, the private name still served, `sc hostname
add|list|remove`, per-name certificates with unchanged serials, the refusals,
`sc create --hostname` of a taken name) → 12f (`unset-domain --dry-run`
allowed with machines, zone remove refused, delete `api` then `web` → records
gone, project delete → claim released, zone removed) and prints **`ALL PASS —
Phase 12 Public DNS Zones + explicit hostnames e2e`**. It skips (exit 0)
without the variables, reuses a zone that is already registered (and then
leaves it), and tears everything down on failure (`api`, `web`, the project,
the zone) unless `SANDCASTLE_E2E_PDZ_KEEP=1`. 12e, the Freeform/Dev-Image
checks of 12d and the **(DB)**/other-tenant extras of 12g are manual.

### 12a — zone registry (admin)

```bash
sc-adm public-dns-zone add $ZONE --token-file <(printf %s "$SANDCASTLE_E2E_CLOUDFLARE_TOKEN")
# PASS: $ZONE may be the Cloudflare zone itself or a name inside it (e2e.sc.tc42.uk in tc42.uk);
#       add prints "(inside Cloudflare zone <cf-zone>, id …)" in the latter case.
sc-adm public-dns-zone list
# PASS: the zone lists with CLOUDFLARE-ZONE = the Cloudflare zone the token is scoped to, a
#       Cloudflare id, an 8-hex token fingerprint and CLAIMS 0.
# PASS: the call goes to the Auth Hostname of the install the user CLI is on (installs[<active
#       remote>], token from the same login) — never to the global file's top-level auth_hostname,
#       which may be a stale placeholder (auth.example.com) on a client with several logins; the
#       same holds with `admin_remote`/SANDCASTLE_REMOTE naming the Incus host (never a login remote).
sc-adm public-dns-zone add $ZONE --token-file <(printf %s "$SANDCASTLE_E2E_CLOUDFLARE_TOKEN")   # again
# PASS: "public DNS zone $ZONE is already registered (use set-token to rotate its token)".
sc-adm public-dns-zone add bad.${ZONE#*.} --token-file <(printf %s not-a-token)   # a SIBLING of $ZONE, not a name under it
# PASS: "Cloudflare rejected the token for zone …" and `list` is unchanged (nothing stored).
#       (a name under $ZONE would be refused by the nesting check first — that check runs before the token is tried)
sc-adm public-dns-zone add sub.$ZONE --token-file <(printf %s "$SANDCASTLE_E2E_CLOUDFLARE_TOKEN")
# PASS: "… overlaps registered zone $ZONE; zones may not nest".
# PASS: `sc admin public-dns-zone list` prints the same table (both roots, one tree);
#       `sc public-dns-zone` is "unknown command" — the verb is admin-only.
```

### 12b — Project Domain claims (tenant, after `sc login`)

```bash
sc project create zp --domain e2e-$RUN.$ZONE
# PASS: prints `routing: sidecar-only` (a new claim starts on the install default, #376).
sc project routing zp sidecar && sc project routing zp machine
# PASS: `sc project routing zp` reads `machine`, and within the DNS timeout the Cloudflare zone holds no
#       `*.e2e-$RUN.$ZONE` record, and still none 15 s later (past the claim's retry passes). The rest of Phase 12 tests the Machine contract (A records at the
#       Machine, the certificate on it), which is machine routing. Phase 35 covers a Project that stays on the
#       sidecar. The script skips a move it does not need (a claim that fell back to `machine`).
sc project status zp
# PASS: `Domain: e2e-$RUN.$ZONE   (zone $ZONE)` and no machine table (the project is empty);
#       `sc incus project get <prefix>-<tenant>-zp user.sandcastle.v2.domain` = e2e-$RUN.$ZONE;
#       the project's default profile cloud-init keeps `fqdn: {{ v1.local_hostname }}.zp.<suffix>` (the private
#       identity, ADR-0028) and its machine.env gains `PUBLIC_HOSTNAMES={{ v1.local_hostname }}.e2e-$RUN.$ZONE,{{ ds.config[…] … }}`
#       — no MODE line anywhere; `sc-adm public-dns-zone list` shows CLAIMS 1.
# PASS (refusals — all `--dry-run` so nothing is created):
#   a second tenant's `sc project create x --domain e2e-$RUN.$ZONE` and `--domain a.e2e-$RUN.$ZONE`
#     → the flat "overlaps a domain already claimed on this install; choose another" (no owner named);
#   this tenant's  `sc project create y --domain a.e2e-$RUN.$ZONE`
#     → `overlaps "e2e-$RUN.$ZONE" claimed by project "zp" in this tenant`;
#   `--domain $ZONE`                     → "is a zone apex; claim at least one label below $ZONE";
#   `--domain e2e-$RUN.nosuch.example`   → "no Public DNS Zone covers … — ask your admin";
#   `--domain <auth-hostname>`           → "is reserved by this install".
sc project set-domain zp e2e-$RUN.$ZONE
# PASS: `project domain "e2e-$RUN.$ZONE" already claimed by this project`, exit 0.
sc project set-domain zp e2e-$RUN-2.$ZONE --dry-run
# PASS: `[dry-run] would have: …`; `sc project status zp` unchanged.
sc route publish <any-private-machine> --hostname x.e2e-$RUN.$ZONE
# PASS: `route hostname "x.e2e-$RUN.$ZONE" is inside project domain "e2e-$RUN.$ZONE" claimed on this install`.
sc create zp:old; sc project unset-domain zp
# PASS (ADR-0028 slice 3 — the former "has machines with a public name" refusal is retired): allowed with
#       machines; `sc project status zp` reads `Domain: (none)`; the Incus key is gone and the profile's
#       PUBLIC_HOSTNAMES line is back to the instance-record read alone (no derived name); within 60 s the
#       auth-app log shows "stamped <prefix>-<tenant>-zp/old user.sandcastle.v2.public-hostnames=(none)" and
#       "old: hostnames file pushed ((none))", `sc incus config get old user.sandcastle.v2.public-hostnames`
#       is empty, `/etc/sandcastle/hostnames` on old is empty, and old.e2e-$RUN.$ZONE's A records are gone.
sc project set-domain zp e2e-$RUN.$ZONE            # re-claim for the rest of the phase
# PASS: the reconciler re-derives old: the key reads old.e2e-$RUN.$ZONE again, the A records return, the hostnames
#       file is pushed with the name, and old reaches CERT ok (a fresh row, since the released domain dropped the
#       old one). `sc delete zp:old --yes` afterwards.
```

### 12c — machine with a derived public name: the machine contract (ADR-0028, slice 2 of #172)

```bash
sc create zp:web
# PASS: output has "DNS: web.zp.<suffix> (auto-registers within seconds)" and, under it,
#       "Public name: web.e2e-$RUN.$ZONE (A record pending, served by project certificate)"
#       (docs/spec/project-certificates.md: a derived one-label name is served by the Project Domain's
#       certificate, never its own order; the IP: line stands alone above both) and returns without waiting;
#       `sc create zp:web2 --dry-run` prints the same DNS: + Public name lines and makes no Auth App request;
#       with the Auth App stopped the parenthesis reads
#       "certificate pending: Auth App unreachable — retried by the reconciler" and the machine is still created.
# PASS (stamp): `sc incus config get web user.sandcastle.v2.public-hostnames` = web.e2e-$RUN.$ZONE, set by the
#       create call itself (no user.sandcastle.v2.public-hostname key); a machine created in a private project
#       carries neither key; `sc ls zp:web` shows FQDN web.e2e-$RUN.$ZONE and CERT `pending`.
# PASS (machine side, once `sc incus exec web -- cloud-init status --wait` returns):
#   sc incus exec web -- hostname -f                               # → web.zp.<suffix> (the private identity)
#   sc incus exec web -- grep PUBLIC_HOSTNAMES /etc/sandcastle/machine.env
#       # → PUBLIC_HOSTNAMES=web.e2e-$RUN.$ZONE,web.e2e-$RUN.$ZONE   (derived name from the profile + the
#       #   instance record read through cloud-init's datasource; a datasource without ds.config yields a
#       #   trailing comma instead — record which one this image gives)
#   sc incus exec web -- cat /etc/sandcastle/hostnames             # → web.e2e-$RUN.$ZONE (one line, deduplicated)
#   sc incus exec web -- cat /etc/sandcastle/caddy.ready           # → PRIVATE=web.zp.<suffix> / RENDERED=<unix ts> (0644);
#       #   no PUBLIC= line yet (no certificate pushed), no MODE= line
#   sc incus exec web -- test -e /etc/systemd/system/caddy.service.d/sandcastle-zone.conf   # → absent (no drop-in)
#   sc incus exec web -- systemctl is-enabled caddy                # → enabled
#   sc incus exec web -- systemctl is-active caddy                 # → active (the private block has its leaf)
#   sc incus exec web -- ls /etc/sandcastle/tls                    # → cert.pem key.pem (the private leaf; no <name>/ dir yet)
#   sc incus exec web -- test -s /usr/local/share/ca-certificates/sandcastle-tenant.crt   # → tenant CA trusted
#   sc incus exec web -- head -1 /etc/caddy/Caddyfile              # → "web.zp.<suffix>, *.web.zp.<suffix> {"
#   sc incus exec web -- grep -c 'tls /etc/sandcastle/tls/' /etc/caddy/Caddyfile   # → 1 (private block only)
#   sc incus exec web -- /usr/local/sbin/sandcastle-caddy-setup --refresh; sc incus exec web -- systemctl is-active caddy
#       # → exit 0, Caddyfile byte-identical, marker rewritten with a newer RENDERED=, caddy active (idempotent)
#   sc restart zp:web; sc incus exec web -- systemctl is-active caddy   # → active again (no conditional start)
#   openssl s_client -connect <bridge-ip>:443 -servername web.zp.<suffix> </dev/null 2>/dev/null | openssl x509 -noout -issuer
#       # → the tenant CA issuer: the private name serves from the first boot
# PASS (connect): `sc c zp:web -- hostname -f` prints web.zp.<suffix> and nothing else on stdout; the ssh line,
#       on stderr, is
#       `Connecting to /<install>/<tenant>/zp/web: ssh dev@<bridge-ip>` with HostKeyAlias=web.zp.<suffix>, and ~/.ssh/known_hosts gains ONE line
#       keyed `web.zp.<suffix>,web.e2e-$RUN.$ZONE` (private name first, then the public name) with the
#       `# sandcastle:<remote>/<tenant>` marker; `sc ssh-key purge --dry-run` reports nothing to do for it.
# PASS (private DNS): `dig web.zp.<suffix> @<sidecar-tailscale-ip>` answers the bridge IP — every machine keeps its
#       Machine Private Hostname.
```

### 12d — A records and the certificate (Let's Encrypt staging)

```bash
dig +short web.e2e-$RUN.$ZONE @1.1.1.1; dig +short x.web.e2e-$RUN.$ZONE @1.1.1.1
# PASS (≤ 60s): both answer the machine's tenant-bridge IPv4 (the IP column of `sc ls`); the Cloudflare
#       dashboard shows both records DNS-only (grey cloud), TTL 60; the auth-app log has
#       "zone reconcile: zone $ZONE: set 2 A record(s)" exactly once — later passes make no writes.
sc ls -l zp:web; sc project status zp --json
# PASS (≤ 5 min): the auth-app log shows, in order, "e2e-$RUN.$ZONE: certificate <serial> issued" (the Project
#       Certificate, ordered on the claim, whether or not a machine exists) and "certificate <serial> installed on
#       <prefix>-<tenant>-zp/web" within one reconcile pass of web's Caddy Setup Marker appearing (an absent marker
#       is not cached: 2026-11-25 the first push waited ~12 min for the file cache before that fix); `sc ls -l`
#       CERT reads `ok (project installed; expires …)`; `sc project status zp --json` has certState `installed`,
#       a certNotAfter ~60–90 days out and sans exactly ["e2e-$RUN.$ZONE", "*.e2e-$RUN.$ZONE"];
#       `sc incus config get web user.sandcastle.v2.cert-state` = `project` and there is no cert-not-after
#       (`sc ls` resolves state and expiry through the Auth App, on the cache-backed path too).
# PASS (machine side after the push): /etc/sandcastle/project-domain = e2e-$RUN.$ZONE; /etc/sandcastle/tls/e2e-$RUN.$ZONE/
#       holds cert.pem (0644) and key.pem (root:caddy 0640 after the refresh), no *.new leftovers; the private leaf
#       /etc/sandcastle/tls/{cert,key}.pem is untouched; the Caddyfile serves web.e2e-$RUN.$ZONE from that directory
#       and has NO *.web.e2e-$RUN.$ZONE block (a project certificate covers one label); `systemctl is-active caddy`
#       → active, no failure loop.
openssl s_client -connect <bridge-ip>:443 -servername web.e2e-$RUN.$ZONE </dev/null 2>/dev/null \
  | openssl x509 -noout -ext subjectAltName -issuer
# PASS: the project certificate's SANs `DNS:e2e-$RUN.$ZONE, DNS:*.e2e-$RUN.$ZONE` and an issuer from the Let's
#       Encrypt STAGING hierarchy ("(STAGING)" in the issuer CN). Browser trust is NOT asserted.
curl -s -o /dev/null -w '%{http_code}\n' --resolve web.e2e-$RUN.$ZONE:443:<bridge-ip> -k https://web.e2e-$RUN.$ZONE/
# PASS: an HTTP status from Caddy (502 with nothing on :3000), not 000. The reconciler still writes the
#       x.web.e2e-$RUN.$ZONE A record, but Caddy renders no vhost for it unless `sc hostname add '*.web…'` asks.
dig +short TXT _acme-challenge.e2e-$RUN.$ZONE @1.1.1.1
# PASS: empty once installed (certmagic cleans up; the reconciler sweeps before every order).
sc create --bare zp:b1
# PASS: prints the DNS: line, the Public name line, "HTTPS: https://b1.zp.<suffix>   (Caddy with the tenant-CA leaf,
#       proxying to localhost:3000)" and "HTTPS (public): https://b1.e2e-$RUN.$ZONE   (Let's Encrypt; served once the
#       certificate lands)"; its cloud-init machine.env carries the same PUBLIC_HOSTNAMES line as the profile and no
#       MODE; the 12c marker/no-drop-in/caddy-active checks hold for b1 too; it reaches CERT ok like web.
sc create zp:devbox --image <dev-alias>
# PASS: prints "Public name: devbox.e2e-$RUN.$ZONE (A record pending; no Caddy — no certificate)" plus the usual
#       "Dev Image: no Caddy/TLS ingress — SSH only." line; the instance is stamped with the public name, gets an
#       A record, but has no /etc/sandcastle/caddy.ready, no /etc/sandcastle/hostnames and no caddy unit; CERT stays
#       `pending` and the auth-app log has exactly one "devbox: no caddy setup marker" line and no order for
#       devbox.e2e-$RUN.$ZONE. Its output reads "DNS: devbox.zp.<suffix> …" then
#       "Public name: devbox.e2e-$RUN.$ZONE (A record pending; no Caddy — no certificate)".
incus launch <ct-image> ff --project <prefix>-<tenant>-zp     # Freeform Machine, profile = default
# PASS (≤ 60s): the auth-app log shows "stamped <prefix>-<tenant>-zp/ff user.sandcastle.v2.public-hostnames=ff.e2e-$RUN.$ZONE"
#       (once; the LIST key — no user.sandcastle.v2.public-hostname key is ever written);
#       `dig +short ff.e2e-$RUN.$ZONE @1.1.1.1` answers its bridge IP; while cloud-init runs the log has
#       ONE "ff: no caddy setup marker; A record only" line; once /etc/sandcastle/caddy.ready exists the log shows
#       "certificate row created", then issued, then installed — CERT ok with no `sc create` involved.
```

### 12e — marker gate, stopped machines, reboot before the cert, drift

```bash
# marker gate refuses a legacy (ADR-0027) marker
sc incus exec ff -- sh -c 'cp /etc/sandcastle/caddy.ready /tmp/marker; printf "MODE=zone\nFQDN=ff.e2e-$RUN.$ZONE\n" > /etc/sandcastle/caddy.ready'
sc-adm incus exec <remote>:<prefix>-auth-app --project <infra-project> -- \
  sqlite3 /var/lib/sandcastle/auth/auth.db "UPDATE machine_certificates SET pushed_serial='' WHERE hostname='ff.e2e-$RUN.$ZONE'"   # (DB)
# PASS: the log shows "caddy setup marker does not clear the push gate for ff.e2e-$RUN.$ZONE (MODE=zone FQDN=… (legacy))"
#       once, CERT reads `pending` (state issued), nothing is pushed; restore the marker
#       (`sc incus exec ff -- /usr/local/sbin/sandcastle-caddy-setup --refresh` rewrites it) → pushed within 60s.
# stopped through a push
sc stop zp:web
sc-adm incus exec <remote>:<prefix>-auth-app --project <infra-project> -- \
  sqlite3 /var/lib/sandcastle/auth/auth.db "UPDATE machine_certificates SET pushed_serial='' WHERE hostname='web.e2e-$RUN.$ZONE'"   # (DB)
# PASS: the next passes log nothing for web (stopped: no push, no drift check); `sc ls` CERT `pending`
#       (state issued), `sc project status zp` DETAIL empty.
sc start zp:web
# PASS (≤ 15s of instance-started): "certificate <serial> installed on …/web" with the SAME serial (a re-push,
#       no new order); CERT ok again.
# reboot before the certificate lands
sc create zp:late; sc restart zp:late          # within ~60s of create
# PASS: caddy is enabled and active after the reboot (the private block serves), the marker has no PUBLIC= line
#       yet; once pushed, `openssl s_client -servername late.e2e-$RUN.$ZONE` serves the Let's Encrypt certificate
#       and `-servername late.zp.<suffix>` still serves the tenant leaf.
# drift
sc incus exec web -- sh -c 'echo x >> /etc/sandcastle/tls/web.e2e-$RUN.$ZONE/cert.pem'
# PASS (≤ 60s): the log shows "certificate on …/web differs from the issued one; re-pushing" and a new
#       "installed" line with the SAME serial; that cert.pem is byte-identical to the Auth App's copy again and
#       Caddy serves the correct chain. No new order in the log. The private leaf is not part of the drift check:
#       `echo x >> /etc/sandcastle/tls/cert.pem` triggers nothing (repair with `sc restart` — generalize does not
#       run again — or by re-fetching the leaf by hand).
# refresh with a removed name
sc incus exec web -- sh -c ': > /etc/sandcastle/hostnames; /usr/local/sbin/sandcastle-caddy-setup --refresh'
# PASS: the Caddyfile has the private block only, the marker has no PUBLIC= line, caddy active; restore with
#       `echo web.e2e-$RUN.$ZONE > /etc/sandcastle/hostnames; sandcastle-caddy-setup --refresh` → the public block
#       is back without any push (the certificate directory was kept).
# PASS (renewal timing is not spent) (DB): `SELECT renew_after, ari_check_after FROM machine_certificates` — renew_after
#       is ~60 days out (2/3 of the 90-day lifetime) or the ARI window start once ari_check_after (6h) has passed;
#       the log shows no order for web after the first one.
```

### 12f — refusals, then cleanup (delete → records gone → claim released → zone removed)

```bash
sc project unset-domain zp --dry-run
# PASS: `[dry-run] would have: …` — allowed with machines present (ADR-0028 slice 3 retired the "has machines
#       with a public name" refusal; a real unset re-derives web, ff, b1, late and devbox, see 12b).
sc-adm public-dns-zone remove $ZONE
# PASS: refused — "public DNS zone $ZONE still has claimed project domains: e2e-$RUN.$ZONE (<tenant>/zp); unset them first".
sc delete zp:web --yes
# PASS (≤ 60s): both A records gone (`dig` empty; log "deleted 2 stale A record(s)"); (DB) the
#       machine_certificates row for web.e2e-$RUN.$ZONE is RETAINED (`SELECT hostname, serial FROM machine_certificates`).
sc create zp:web
# PASS: the usual Public name line; CERT reaches ok with NO new "issued" line in the auth-app log — the retained
#       certificate (same serial) is pushed once the marker appears (the 5-per-identifier-set budget is not spent).
sc delete 'zp:*' --yes; sc project delete zp --yes
# PASS: the Incus project is gone; `sc-adm public-dns-zone list` shows CLAIMS 0; no A records under
#       e2e-$RUN.$ZONE remain (including *.<m> and any _acme-challenge TXT); (DB)
#       `SELECT count(*) FROM machine_certificates WHERE hostname LIKE '%.e2e-$RUN.$ZONE'` = 0.
sc-adm public-dns-zone remove $ZONE
# PASS: succeeds now; `list` no longer shows it.
# PASS (GC, out-of-band): register the zone again, re-create zp --domain and a machine, wait for CERT ok, then
#       `sc-adm project delete <tenant> zp --yes` (Incus only); within 5 minutes the auth-app log shows
#       "pruned orphaned project domain claim e2e-$RUN.$ZONE (<tenant>/zp)", the A records are gone and the
#       certificate row is dropped with the claim; CLAIMS 0 and the zone is removable.
# PASS (staging → production switch heals): redeploy the auth-app with the production directory on a throwaway
#       install — every certificate row logs "certificate issued by <staging>, running <production>; re-ordering"
#       once and is re-issued (spends production budget: only on a dedicated test zone).
# PASS (private-only regression): Phases 7c, 8, 8c run unchanged in a project without a domain on the same
#       install — DNS:/HTTPS: lines byte-identical, CERT column `-`, no public-hostname(s) key on the machine,
#       /etc/sandcastle/caddy.ready reads PRIVATE=<m>.<p>.<suffix> / RENDERED=<ts> (no PUBLIC=, no MODE=),
#       /etc/sandcastle/hostnames exists and is empty, no sandcastle-zone.conf drop-in, Caddy active with the
#       tenant-CA leaf, and the zone stage never touches such a machine (no A record, no cert-state key, no log
#       line for it).
```

### 12g — explicit Machine Public Hostnames (ADR-0028) — automated by `scripts/e2e-pdz.sh` (slice 4 of #172)

Runs after 12c on the same project `zp` (it holds `e2e-$RUN.$ZONE`, so every
machine also carries the derived `<m>.e2e-$RUN.$ZONE`). The script's names:
machine `api`, explicit hostnames `api-$RUN.$ZONE` (given at create,
**apex-level** — directly under the registered zone) and `alt-$RUN.$ZONE`
(added on the running machine). `<suffix>` is the Tenant DNS Suffix
(`sc ls --json` → `.tenant.dnsSuffix`); `<api-ip>` the machine's tenant-bridge
IP (`sc ls zp:api --json` → `.privateIP`). Every check reads `sc` output or
dials the machine over the tailnet; the **(DB)** and other-tenant extras at the
end are manual.

```bash
sc create zp:api --hostname api-$RUN.$ZONE
# PASS: output has "DNS: api.zp.<suffix> (auto-registers within seconds)" (every machine keeps its Machine
#       Private Hostname) and one Public name line PER name:
#       "Public name: api-$RUN.$ZONE (A record pending, certificate pending — see: sc project status zp)" and
#       "Public name: api.e2e-$RUN.$ZONE (A record pending, served by project certificate)"; returns at once.
sc ls zp:api; sc ls zp:api --json | jq .machines[0].publicHostnames
# PASS: FQDN column reads "api-$RUN.$ZONE (+1)" (first name + count); --json carries exactly
#       ["api-$RUN.$ZONE","api.e2e-$RUN.$ZONE"] (sorted). `sc incus config get api user.sandcastle.v2.public-hostnames`
#       is the same list comma-separated; there is NO user.sandcastle.v2.public-hostname key.
sc hostname list zp:api
# PASS: PUBLIC NAME / KIND / ZONE table with `api-$RUN.$ZONE  explicit  $ZONE` and `api.e2e-$RUN.$ZONE  derived  $ZONE`.
dig +short api-$RUN.$ZONE @1.1.1.1; dig +short x.api-$RUN.$ZONE @1.1.1.1      # and the same for api.e2e-$RUN.$ZONE
# PASS (≤ 180 s): all four answer <api-ip>; in the Cloudflare zone the apex-level records are `api-$RUN` and
#       `*.api-$RUN` (relative to the containing Cloudflare zone), DNS-only, TTL 60.
sc ls zp:api
# PASS (≤ 10 min): CERT `ok` — the column folds the WORST state across the machine's names, so it reads
#       `pending` until BOTH certificates are installed; `sc ls --json` .certStates = {"api-…":"installed",
#       "api.e2e-…":"installed"}; `sc incus config get api user.sandcastle.v2.cert-state` =
#       `api-$RUN.$ZONE=installed,api.e2e-$RUN.$ZONE=installed`; `sc project status zp` has one row per name for api.
openssl s_client -connect <api-ip>:443 -servername api-$RUN.$ZONE </dev/null 2>/dev/null \
  | openssl x509 -noout -ext subjectAltName -issuer -serial
# PASS: SANs `DNS:api-$RUN.$ZONE, DNS:*.api-$RUN.$ZONE`, issuer from the Let's Encrypt STAGING hierarchy;
#       note the serial — it must not change below.
openssl s_client -connect <api-ip>:443 -servername api.zp.<suffix> </dev/null 2>/dev/null \
  | openssl x509 -noout -ext subjectAltName -issuer
# PASS: SAN `DNS:api.zp.<suffix>` and an issuer containing "Sandcastle" (the tenant CA), NOT staging — the
#       Machine Private Hostname keeps serving the tenant-CA leaf beside the public names.

sc hostname add zp:api alt-$RUN.$ZONE
# PASS: "Public name: alt-$RUN.$ZONE (certificate pending)" followed by the table with all three names
#       (alt-… explicit, api-… explicit, api.e2e-… derived); `sc ls zp:api --json` .publicHostnames lists the
#       three (sorted) within seconds — the endpoint kicks the reconciler, which pushes /etc/sandcastle/hostnames
#       whole ("api: hostnames file pushed (…)" in the auth-app log).
dig +short alt-$RUN.$ZONE @1.1.1.1; dig +short x.alt-$RUN.$ZONE @1.1.1.1
# PASS (≤ 180 s): both answer <api-ip>.
sc ls zp:api
# PASS (≤ 10 min): CERT `pending` while alt-… is ordered, then `ok`; .certStates gains "alt-…":"installed";
#       the marker /etc/sandcastle/caddy.ready on api has three PUBLIC= lines; /etc/sandcastle/tls/alt-$RUN.$ZONE/
#       holds cert.pem + key.pem.
openssl s_client -connect <api-ip>:443 -servername alt-$RUN.$ZONE </dev/null 2>/dev/null | openssl x509 -noout -ext subjectAltName -issuer
# PASS: its OWN certificate — SANs `DNS:alt-$RUN.$ZONE, DNS:*.alt-$RUN.$ZONE`, staging issuer.
openssl s_client -connect <api-ip>:443 -servername api-$RUN.$ZONE </dev/null 2>/dev/null | openssl x509 -noout -serial
# PASS: the SAME serial as before the add — one certificate per hostname, adding a name never reissues the
#       others (the auth-app log has one "issued" + one "installed" line for alt-… and none for api-…).

# refusals — every one --dry-run, and `sc ls zp:api --json` .publicHostnames is unchanged afterwards
sc hostname add zp:api sub.e2e-$RUN.$ZONE --dry-run
# PASS: accepted — `[dry-run] would have: claimed sub.e2e-$RUN.$ZONE for machine zp:api (zone $ZONE) — served by
#       project certificate` (a one-label alias under the project's own domain, docs/spec/project-certificates.md).
sc hostname add zp:api api.e2e-$RUN.$ZONE --dry-run
# PASS: `machine hostname "api.e2e-$RUN.$ZONE" overlaps project domain "e2e-$RUN.$ZONE" claimed by project "zp"
#       in this tenant` (the machine's own derived name cannot be claimed explicitly; a name under ANOTHER
#       project's domain is refused the same way).
sc hostname add zp:web api-$RUN.$ZONE --dry-run
# PASS: `machine hostname "api-$RUN.$ZONE" overlaps "api-$RUN.$ZONE" held by machine "zp:api" in this tenant`.
sc project create x-$RUN --domain api-$RUN.$ZONE --dry-run
# PASS: `project domain "api-$RUN.$ZONE" overlaps hostname "api-$RUN.$ZONE" held by machine "zp:api" in this tenant`
#       (reverse check: a domain may not sit on, above or below a hostname).
sc hostname add zp:api $ZONE --dry-run
# PASS: `machine hostname "$ZONE" is a zone apex; use at least one label below $ZONE` — or, when the Auth
#       Hostname is under the same zone (the moyn-dev.net convention), `machine hostname "$ZONE" is reserved by
#       this install`, which is checked first. Either refusal passes.
sc hostname remove zp:api api.e2e-$RUN.$ZONE --dry-run
# PASS: `machine hostname "api.e2e-$RUN.$ZONE" is not held by machine "zp:api"` — the derived name goes with the
#       project's domain, never per machine.

sc hostname remove zp:api alt-$RUN.$ZONE
# PASS: "Released alt-$RUN.$ZONE from machine zp:api." + the table without alt-…; `sc hostname list zp:api` no
#       longer shows it; within 60 s `sc ls zp:api --json` .publicHostnames is back to two names and .certStates
#       has no alt-… entry (`sc incus config get api user.sandcastle.v2.cert-state` lists two names);
#       `sc project status zp` lists api with api-… and api.e2e-… only.
dig +short alt-$RUN.$ZONE @1.1.1.1; dig +short x.alt-$RUN.$ZONE @1.1.1.1
# PASS (≤ 180 s, TTL 60): both empty — the release hook deleted them; they never come back.
openssl s_client -connect <api-ip>:443 -servername alt-$RUN.$ZONE </dev/null 2>/dev/null | openssl x509 -noout -ext subjectAltName
# PASS (≤ 120 s): no certificate carrying DNS:alt-$RUN.$ZONE any more — the handshake fails or Caddy answers with
#       another block's certificate (the shrunken hostnames file was pushed and --refresh dropped the block);
#       `-servername api-$RUN.$ZONE` still serves its certificate with the SAME serial as at the start.
# NOTE: the retained machine_certificates row for alt-… is not visible through `sc` (`sc project status` reads
#       the instance mirror) — the script prints a note; check it by hand (DB, below).
sc create zp:api2 --hostname api-$RUN.$ZONE --dry-run
# PASS: refused — `machine hostname "api-$RUN.$ZONE" overlaps "api-$RUN.$ZONE" held by machine "zp:api" in this
#       tenant`; `sc ls zp:api2` lists nothing (a refused claim creates no instance).
# cleanup (the script does this before the 12f teardown of web):
sc delete zp:api --yes
# PASS (≤ 180 s): the A records of api-$RUN.$ZONE and api.e2e-$RUN.$ZONE (base + wildcard) are gone; the
#       reservation api-$RUN.$ZONE is released by `sc delete` → the name is claimable again at once.
```

Manual extras (not in the script — run when a second tenant, a private project
or the appliance's `sqlite3` is at hand):

```bash
# (DB) after `sc hostname remove zp:api alt-$RUN.$ZONE`
sqlite3 /var/lib/sandcastle/auth/auth.db "SELECT hostname, state, serial FROM machine_certificates WHERE hostname='alt-$RUN.$ZONE'"
# PASS: the row is RETAINED (state issued/installed, serial kept); `sc hostname add zp:api alt-$RUN.$ZONE` again
#       reaches `installed` with NO new "issued" line in the auth-app log (the retained certificate is re-pushed).
# (DB) `SELECT hostname FROM machine_hostnames` — one row per EXPLICIT name (api-…; alt-… while held); the derived
#       api.e2e-$RUN.$ZONE is never a row (it is implied by the project_domain_claims row).
sc create pp:solo --hostname solo-$RUN.$ZONE            # pp: a project WITHOUT a domain
# PASS: the DNS: line and ONE Public name line; /etc/sandcastle/hostnames on solo reads solo-$RUN.$ZONE (seeded from
#       the instance record, or pushed by the reconciler within 60 s when the datasource read is empty — record which);
#       `sc project status pp` shows `Domain: (none)` AND the table row solo / solo-$RUN.$ZONE / installed;
#       `sc project set-domain pp x-$RUN.$ZONE --dry-run` is allowed (explicit names never block a domain change).
sc hostname add <other-tenant-project>:m x.api-$RUN.$ZONE   # from a second tenant
# PASS: the flat `machine hostname "x.api-$RUN.$ZONE" overlaps a name already claimed on this install; choose another`.
sc route publish <machine> --hostname www.api-$RUN.$ZONE
# PASS: `route hostname "www.api-$RUN.$ZONE" is inside machine hostname "api-$RUN.$ZONE" claimed on this install`.
sc-adm public-dns-zone remove $ZONE                     # while zp is deleted but pp:solo still holds solo-…
# PASS: refused — "public DNS zone $ZONE still has machine hostnames: solo-$RUN.$ZONE (<tenant>/pp:solo); remove them first".
sc-adm incus delete <remote>:solo --project <prefix>-<tenant>-pp     # out-of-band
# PASS (≤ 60 s): solo-…'s A records are gone ("deleted 2 stale A record(s)"); (≤ 5 min) the auth-app log shows
#       "pruned orphaned machine hostname solo-$RUN.$ZONE (<tenant>/pp:solo)" and the zone is removable.
# PASS (machine side, per name): /etc/sandcastle/tls/<name>/{cert,key}.pem (0644 / root:caddy 0640) per public name, the private
#       leaf /etc/sandcastle/tls/{cert,key}.pem untouched; caddy.ready = PRIVATE=api.zp.<suffix> + one PUBLIC=<name>
#       per rendered block; `sandcastle-caddy-setup --refresh` by hand is idempotent; `sc c zp:api -- true` writes ONE
#       known_hosts line keyed `api.zp.<suffix>,api-$RUN.$ZONE,api.e2e-$RUN.$ZONE` (private name first).
```

**PASS (phase):** `scripts/e2e-pdz.sh` ends with `ALL PASS`, and the manual
12d/12e extras above hold. Tenants provisioned before this feature keep working
unchanged; their `/.sc` payload (the per-name `caddy-setup`, a new payload
version with slice 2 of #172) converges on the next `sc payload-sync` /
`sc-adm tenant payload-sync <tenant>` — needed before *their* machines get a
public name; machines that already ran an older `caddy-setup` are recreated,
not migrated in place.

## Phase 13 — Tenant Authorized Keys on the `sc-keys` volume (ADR-0034, #232) ⚠️ 13a–13d PASS by hand 2026-12-11 on `miraculix` (Incus 7.7), one throwaway project, the publication driven by the gated live test; the tenant-wide writes of 13b and 13e and the aborted publication of 13f not yet run live

Every app project carries a third `/.sc` volume, `sc-keys`, mounted read-only
at `/.sc/keys` on every Machine. It holds one file, named after the login user,
with the Tenant Authorized Keys. This phase checks the volume and its
publication only. Phase 13S checks that sshd reads the file. Run it on an install with at least one app project
that has a running container and a running VM. `T` is the tenant, `P` the
Incus name of an app project, `U` the login user.

### 13a — the tenant's own certificate does not create the volume

Use a project created by a release without `sc-keys` (or remove the device and
delete the volume by hand). With the tenant's own certificate:

```bash
incus storage volume list REMOTE:POOL --project P -f csv -c tn      # before
sc fix <machine>                         # or: sc payload-sync, sc update
incus storage volume list REMOTE:POOL --project P -f csv -c tn      # after
incus profile device show REMOTE:default --project P
```

**PASS:** `sc fix` prints its `/.sc payload:` line, so the payload sync ran.
The volume list is the same before and after: no `sc-keys`. The default
profile has no `sc-keys` device. With an Auth App that predates `sc-keys`,
`sc project delete` of that project still succeeds.

### 13b — publication, and what a Machine sees

```bash
sc-adm tenant keys-sync T --check        # exit 1: MISSING-VOLUME (or MISSING-FILE) per project
sc-adm tenant keys-sync T                # exit 0: every project "current (written)"
sc-adm tenant keys-sync T                # exit 0: every project "current", nothing written
incus storage volume show REMOTE:POOL custom/sc-keys --project P
incus profile device show REMOTE:default --project P
incus exec REMOTE:<ct> --project P -- sh -c 'findmnt /.sc/keys; stat -c "%u:%g %a %n" / /.sc /.sc/keys /.sc/keys/U; cat /.sc/keys/U; ls -la /.sc/keys; touch /.sc/keys/x'
incus exec REMOTE:<vm> --project P -- sh -c 'findmnt /.sc/keys; stat -c "%u:%g %a %n" / /.sc /.sc/keys /.sc/keys/U; cat /.sc/keys/U; ls -la /.sc/keys; touch /.sc/keys/x'
```

**PASS:** the first run exits 1 and names every project that is not current.
The second creates the volume and the device where they are missing and
writes, and the third does not. The volume has `initial.mode: "0755"` and
`security.shifted: "true"`. The default profile has a `sc-keys` disk device
with `path: /.sc/keys`, `readonly: "true"` and `source: sc-keys`. The running
container and the running VM both show the mount without a restart, `0:0 755`
for `/`, `/.sc` and `/.sc/keys`, and `touch` fails with `Read-only file
system`. In a container and in a VM the file
is `0:0 644`, its first line is `# sandcastle-authorized-keys 1 sha256:<hex>`
with the hex that `keys-sync` printed for the tenant, the key lines are the
tenant's own keys, then each member's, then the Kitchen's, and the directory
holds no `.U.*.tmp` file. `sc-adm tenant keys-sync` without a tenant lists
every tenant of the install.

### 13c — `--check` tells the states apart

Change the file by hand with the tenant's certificate, and run
`sc-adm tenant keys-sync T --check` after each step:

| Step | Row for the project |
|---|---|
| push a file of another set: add one key line to the body and put the sha256 of the new body into the header | `STALE published sha256:<other>` |
| push the first 150 bytes of the file | `TORN` |
| push the right bytes with `--mode 0666` | `STALE … the key file is 0:0 mode 0666, want 0:0 mode 0644` |
| `incus storage volume file delete REMOTE:POOL sc-keys/U --project P` | `MISSING-FILE` |
| `incus profile device remove REMOTE:default sc-keys --project P` | `MISSING-DEVICE` |
| `incus profile device unset REMOTE:default sc-keys readonly --project P` | `MISSING-DEVICE: the default profile's sc-keys device is map[…], want map[… readonly:true …]` |
| with the file current: `incus storage volume file push <any file> REMOTE:POOL sc-keys/root --project P` | `EXTRA-ENTRIES: entries the publisher did not write: root` |

**PASS:** each row appears as listed, every `--check` exits 1 and changes
nothing, and one `sc-adm tenant keys-sync T` afterwards brings the project back
to `current`, with the device attached to the running Machines again.

**PASS for the extra file:** after the push a Machine lists `/.sc/keys/root`
next to `/.sc/keys/U`. `--check` names `root`, and a second `--check` names it
again: a check deletes nothing. After `sc-adm tenant keys-sync T` the row
reads `current` without `(written)`, because the key file was already the
derived one, and the Machine lists `/.sc/keys/U` alone. A directory with
content and a file `.U.0a0a0a0a0a0a.tmp` are reported and deleted the same
way.

**PASS for the device:** after the `unset` a running container shows
`/.sc/keys` mounted `rw`. After `sc-adm tenant keys-sync T` the device has
`readonly: "true"` again and the container shows `ro`.

### 13d — the write is atomic

The gated tests `TestLiveKeyFilePublication` and `TestLiveKeyFileSwaps` in
`internal/incusx` drive the real writer against one **throwaway** app project.
Start a reader in a container and in a VM of that project, then swap two sets
60 times:

```bash
# in each Machine: read the file in a tight loop for 60 s and compare the
# sha256 of everything after the first line with the digest in the first line
SANDCASTLE_KEYS_LIVE_REMOTE=<admin remote> SANDCASTLE_KEYS_LIVE_PROJECT=P \
SANDCASTLE_KEYS_LIVE_TENANT=T SANDCASTLE_KEYS_LIVE_PREFIX=<install prefix> SANDCASTLE_KEYS_LIVE_SWAPS=60 \
  go test ./internal/incusx -run 'TestLiveKeyFileSwaps' -count=1 -v
go test ./internal/incusx -run 'TestLiveKeyFilePublication' -count=1 -v   # same variables; cuts the file once, so run it without the readers
```

`TestLiveKeyFilePublication` also plants a file `root`, a directory with a
file in it and a `.U.0a0a0a0a0a0a.tmp` file, expects `extra-entries` with all
three names from two checks in a row, and expects one publication to delete
them without rewriting the key file.

**PASS:** both tests pass, every write reports `atomic`, and both readers
count zero empty, zero missing and zero digest-mismatched reads while seeing
two distinct sets. Measured 2026-12-11: 3,704,311 reads in the container and
229,060 in the VM, none bad. The same readers do count bad reads when the
file is written in place, which `TestLiveKeyFilePublication` does once.

### 13e — every path that changes the set publishes

For each of `sc-adm tenant grant T <user>`, `sc-adm tenant revoke T <user>`,
`sc-adm tenant add-ssh-key`, `remove-ssh-key`, `set-ssh-key`, `sc-adm tenant
rerender T <one project>`, `sc project create`, `sc-adm kitchen deploy` and
`destroy`, and a member's `sc login`: run it, then
`sc-adm tenant keys-sync T --check`.

**PASS:** the check exits 0 after each one, in every app project of the tenant,
also after `rerender` with one project named. The printed set digest changes
when the set changed.

### 13f — a fact that cannot be read aborts the publication

Run this on a **throwaway tenant** `T` without a Kitchen, after 13b left every
project `current`. Break one fact, and note the file's digest first:

```bash
incus exec REMOTE:<machine> --project P -- sha256sum /.sc/keys/U                       # before
incus project set REMOTE:<infra project of T> user.sandcastle.v2.kitchen '{not json'
sc-adm tenant keys-sync T --check; echo $?
sc-adm tenant keys-sync T; echo $?
sc-adm tenant add-ssh-key T "ssh-ed25519 AAAA… probe"; echo $?
incus exec REMOTE:<machine> --project P -- sha256sum /.sc/keys/U                       # after
incus project unset REMOTE:<infra project of T> user.sandcastle.v2.kitchen
sc-adm tenant keys-sync T; echo $?
```

**PASS:** both `keys-sync` runs with the broken record exit 1, print no set
digest for the tenant, and report every project as `FACTS-UNREADABLE: the
published file was left as it is: the Kitchen record … is not readable`.
`add-ssh-key` exits 0 and prints one `WARNING:` line on stderr, without
`--verbose`, that names the cause and `sc-adm tenant keys-sync T`. The
`sha256sum` is the same before and after: the probe key is stored on the
infra project and is not on the volume. After the `unset`, `keys-sync` exits
0, every project reads `current (written)`, and the file holds the probe key.
Remove the probe key with `sc-adm tenant remove-ssh-key`.

The same abort applies when a Tenant Member's Personal Tenant cannot be read
for any reason but "it does not exist". That case needs an Incus error and is
covered by `TestAFailedFactReadLeavesThePublishedBytesUntouched` only.

### Cleanup

Nothing to clean up on a real tenant. Delete the throwaway project of 13d.
With an Auth App that predates `sc-keys`, `sc project delete` fails with "Only
empty projects can be removed" once a publication created the volume there.
Remove it by hand first, then delete the project again:

```bash
incus profile device remove REMOTE:default sc-keys --project P
incus storage volume delete REMOTE:POOL sc-keys --project P
```

---

## Phase 13S — sshd reads the Tenant Authorized Keys (ADR-0035, #232) ⚠️ 13S-a–13S-e, 13S-g and the `--check` half of 13S-f PASS by hand 2026-12-11 on `miraculix` (Incus 7.7), one throwaway project: the new Machines of 13S-a launched with `incus launch` and this release's profile user-data as instance config, because the installed Auth App predates the change; the write half of 13S-f driven for that one project by the gated `TestLiveMachineKeys`; `keys-migrate` in write mode, a Dev Image Machine and a host without idmapped mounts not yet run live

Phase 13 put the key file on the `sc-keys` volume. This phase checks that sshd
reads it: on a Machine created by this release, on a Machine created before,
across a VM restart, and when the volume is gone or its file is wrong. Nothing
here may change `~/.ssh/authorized_keys` on any Machine. Run it on a tenant
that has recorded no removed key, so `keys-migrate` has nothing to remove;
Phase 13R covers removal.

Run it in a **throwaway app project** `P` of tenant `T` (short name `p`), after
Phase 13b left `P` `current`. `U` is the login user. Use `images:ubuntu/26.04/cloud`
for a container and a VM and `images:debian/13/cloud` for a second container.
`KEYC` is a throwaway key pair whose public key is on the volume and in no
`~/.ssh/authorized_keys`. Put it there by hand with the tenant's certificate
(the next publication removes it again):

```bash
ssh-keygen -q -t ed25519 -N '' -C keyC -f keyC
incus storage volume file pull REMOTE:<pool> sc-keys/U published --project P
cat published keyC.pub > with-keyc
incus storage volume file push --uid 0 --gid 0 --mode 0644 with-keyc REMOTE:<pool> sc-keys/U --project P
```

The check that every step uses, in two forms. Both print one line
`authorized-keys: <state>`, with the reason in brackets when there is one:

```bash
sc fix p:<machine> --only authorized-keys --check          # over SSH, as the tenant
sc-adm tenant keys-migrate T --check                       # over the Incus API, every Machine of T
```

### 13S-a — a new Machine is effective after first boot

The project's default profile must have been rendered by this release
(`sc-adm update`, or `sc-adm tenant rerender T p`): cloud-init comes from the
profile, not from the CLI that runs `sc create`.

```bash
sc create p:nct
sc create --vm p:nvm
sc create --image images:debian/13/cloud p:ndeb
# for each, once cloud-init is done:
incus exec REMOTE:<machine> --project P -- cloud-init status --long
sc fix p:<machine> --only authorized-keys --check
ssh -i keyC -o IdentitiesOnly=yes U@<machine ip> true; echo $?
incus exec REMOTE:<machine> --project P -- sshd -T -C user=U,host=x,addr=127.0.0.1 | grep -i authorizedkeysfile
incus exec REMOTE:<machine> --project P -- sshd -T -C user=root,host=x,addr=127.0.0.1 | grep -i authorizedkeysfile
```

**PASS:** on all three, `cloud-init status` is `done` and not degraded, the
check prints `authorized-keys: effective`, and the login with `keyC` exits 0
although `grep -c keyC ~/.ssh/authorized_keys` is 0. `sshd -T` shows
`authorizedkeysfile .ssh/authorized_keys .ssh/authorized_keys2 /.sc/keys/%u`
for `U` and `authorizedkeysfile .ssh/authorized_keys .ssh/authorized_keys2` for
`root`. A `sc create --bare` Machine has neither
`/etc/ssh/sshd_config.d/50-sandcastle-keys.conf` nor
`/etc/systemd/system/ssh.service.d/50-sc-keys-wait.conf`.

### 13S-b — an existing Machine goes from not-installed to effective

Use Machines created by a release without the sshd setup, or remove both files
from a Machine and reload sshd.

```bash
incus exec REMOTE:<machine> --project P -- sha256sum /home/U/.ssh/authorized_keys     # before
sc fix p:<machine> --only authorized-keys --check
sc fix p:<machine> --only authorized-keys
sc fix p:<machine> --only authorized-keys
incus exec REMOTE:<machine> --project P -- sha256sum /home/U/.ssh/authorized_keys     # after
ssh -i keyC -o IdentitiesOnly=yes U@<machine ip> true; echo $?
```

**PASS:** the check prints `authorized-keys: not-installed (…)` and
`repair: sc fix p:<machine> --only authorized-keys`, and changes nothing. The
first fix prints `+ wrote /etc/ssh/sshd_config.d/50-sandcastle-keys.conf and
/etc/systemd/system/ssh.service.d/50-sc-keys-wait.conf` and
`authorized-keys: effective`. The second prints `= the sshd setup is already
in effect` and `authorized-keys: effective`. Both exit 0. The two `sha256sum`
lines are equal. The login with `keyC` exits 0. A login with a key that is in
neither place is refused. Same result on the container, the VM and Debian 13.

### 13S-c — a VM restart refuses no login

The window is about 1.5 s wide and closes before the VM's network is
reachable from outside, so the probe runs in the guest. Install a unit with
`DefaultDependencies=no` and `WantedBy=sysinit.target` that waits for
`/dev/tcp/127.0.0.1/22`, then logs in with `ssh -i keyC U@127.0.0.1` in a
loop and logs `/proc/uptime` with each result. Restart the VM three times:

```bash
incus restart REMOTE:<vm> --project P
incus exec REMOTE:<vm> --project P -- sh -c 'cat /root/probe/log.*; journalctl -b --no-pager | grep -ci penalt'
```

**PASS:** in every run the first login after port 22 opened succeeds, no
attempt ends with `Permission denied`, and the journal of that boot has no
`penalty` line. `systemctl show ssh -p ExecStartPre` lists the
`mountpoint -q /.sc/keys` wait.

Measured on 2026-12-11 (Ubuntu 26.04 VM, four restarts): port 22 opened at
7.1 s to 7.3 s, the first login succeeded every time, no penalty. The service
became active at 8.0 s to 8.1 s with the wait and at 7.7 s to 7.8 s in three
control restarts without it. Those control restarts refused no login either,
so that run shows that sshd waits for the mount and does not by itself show a
refusal without the wait. The refusals were measured earlier on another VM of
the same image (ADR-0035, fact 3).

### 13S-d — without the volume sshd still starts, and the check says so

Mask the profile's device on one Machine and restart it:

```bash
incus config device add REMOTE:<machine> sc-keys none --project P
incus restart REMOTE:<machine> --project P
incus exec REMOTE:<machine> --project P -- journalctl -b -u ssh --no-pager | grep sc-keys
sc connect p:<machine> -- true; echo $?
sc fix p:<machine> --only authorized-keys --check
incus config device remove REMOTE:<machine> sc-keys --project P
```

**PASS:** sshd starts about 30 s later than usual, and the journal has
`sc-keys: /.sc/keys not mounted after 30s, starting sshd anyway`. `sc connect`
with the baked key exits 0. The check prints `authorized-keys: mount-missing
(nothing is mounted at /.sc/keys; the sshd drop-in is installed)` and a
`repair:` line that names `sc-adm tenant keys-sync T`. On a Machine that never
had the setup, `sc fix p:<machine> --only authorized-keys` in this state
prints `- nothing installed: …`, writes neither file and exits 0. After the
device is back the check prints `effective` again.

### 13S-e — the check names a missing and a refused key file

```bash
incus storage volume file delete REMOTE:<pool> sc-keys/U --project P
sc fix p:<machine> --only authorized-keys --check
incus storage volume file push --uid 0 --gid 0 --mode 0666 with-keyc REMOTE:<pool> sc-keys/U --project P
sc fix p:<machine> --only authorized-keys --check
ssh -i keyC -o IdentitiesOnly=yes U@<machine ip> true; echo $?
sc connect p:<machine> -- true; echo $?
```

**PASS:** the first check prints `authorized-keys: file-missing (…)`, the
second `authorized-keys: file-refused (/.sc/keys/U has mode 666, sshd
StrictModes refuses group or world write)`. Both carry
`repair: the operator runs: sc-adm tenant keys-sync T`. The login with `keyC`
is refused and `sc connect` with the baked key exits 0. On a host without
idmapped mounts the state is `file-refused` with `belongs to 65534:65534` in
the reason; nothing else breaks there.

### 13S-f — the fleet step

```bash
sc-adm tenant keys-migrate T --check; echo $?
```

**PASS:** it prints the publication rows of Phase 13 and then one row per
Machine, `<incus project>/<machine> (<type>): <state>`, and on each running
Machine `; revoked keys: 0 removed, none present`. It exits 1 and names
the number of Machines that are not effective when any running Machine is in
another state, and exits 0 when every row reads `effective`, `stopped` or
`bare`. It installs nothing, publishes nothing and removes nothing: the state of every Machine
and `sc-adm tenant keys-sync T --check` read the same before and after.

On a **throwaway tenant** with one Machine that lacks the setup, one stopped
Machine and one `--bare` Machine:

```bash
sc-adm tenant keys-migrate T; echo $?
sc-adm tenant keys-migrate T; echo $?
sc-adm tenant keys-migrate; echo $?
```

**PASS:** the first run exits 0, every project reads `current`, the Machine
that lacked the setup reads `effective (was not-installed)`, the stopped one
`stopped` and the bare one `bare`. The second run prints no `(was …)` and
exits 0. Without a tenant, every tenant of the install is listed. No
`~/.ssh/authorized_keys` changed. A write run on a tenant with real projects
is not part of this phase: `keys-migrate` has no project filter. For one
project, the gated `TestLiveMachineKeys` drives the same code (Phase 13R
has `TestLiveRevokedKeys` for the removal):

```bash
SANDCASTLE_KEYS_LIVE_REMOTE=REMOTE SANDCASTLE_KEYS_LIVE_PROJECT=P SANDCASTLE_KEYS_LIVE_USER=U \
  go test ./internal/incusx -run 'TestLiveMachineKeys$' -count=1 -v
```

### 13S-g — `sc connect` names the cause of a refused key

Make the CLI's key unknown to one Machine: move its
`~/.ssh/authorized_keys` aside, with a volume file that does not hold the
CLI's key.

```bash
sc connect p:<machine> -- true
```

**PASS:** after ssh's `Permission denied (publickey…)`, `sc connect` prints
that the Machine reads the Tenant Authorized Keys and refused the key this CLI
offers, with `publish it: sc login` and
`sc fix p:<machine> --only ssh-key`. With the drop-in removed from the Machine
as well, it prints the state `not-installed` and
`repair: sc fix p:<machine> --only authorized-keys`. Restore the file.

### Cleanup

Delete the Machines and the throwaway project as in Phase 13, and remove the
`keyC` line from the volume by publishing: `sc-adm tenant keys-sync T`.

---

## Phase 13R — a revoke removes the key from every Machine (ADR-0039, #232) ⚠️ 13R-b to 13R-e PASS by hand 2026-12-11 on `miraculix` (Incus 7.7), one throwaway project with an Ubuntu 26.04 container and VM and a Debian 13 container, the strip driven by the gated `TestLiveRevokedKeys` with a key file playing the removed keys, not by a real tenant revoke; the strip rules of the fix round (a line that only mentions a revoked key stays, a dangling `authorized_keys2` link is no file, an unreadable one reads `REVOKED KEYS NOT CHECKED` with the counts kept) PASS the same way 2026-12-12 on a Debian 13 and an Ubuntu 26.04 container; 13R-a, 13R-f to 13R-h and the command forms on a hermetic install not yet run

A key removal records the key as removed on the tenant's infra project
(`user.sandcastle.v2.removed-keys`), publishes the Tenant Authorized Keys
without it, and removes its lines from `~/.ssh/authorized_keys` and
`~/.ssh/authorized_keys2` of the login user on every running Machine. The
removals are `sc-adm tenant revoke`, a revoke on `/admin/access`, a Login
Allowlist removal, `sc-adm kitchen destroy` and `sc-adm tenant
remove-ssh-key`. A key is removed only when it was recorded as removed and
nothing grants it today.

Run it on a **hermetic install** (`--simulate-github-token`, Phase 9 logins)
with a Shared Tenant `T` whose members are `$OWNER` and `$MEMBER` and a third
user `$OTHER`, each with a key of their own (Phase 13 of the Shared Tenants,
13a to 13d). `P` is an app project of `T` (short name `p`) with a running
container `ct`, a running VM `vm` and a container `off`. `U` is the login
user. Add one line by hand to `ct`, with a throwaway key that is granted
nowhere (`keyH`), so that the unmanaged count has something to find.

### 13R-a — a member revoke reaches every running Machine

```bash
incus stop REMOTE:off --project P
sc-adm tenant revoke T $MEMBER; echo $?
for m in ct vm; do
  ssh -i member_key -o IdentitiesOnly=yes U@<$m ip> true; echo "member $m $?"
  ssh -i owner_key  -o IdentitiesOnly=yes U@<$m ip> true; echo "owner $m $?"
  ssh -i other_key  -o IdentitiesOnly=yes U@<$m ip> true; echo "other $m $?"
done
incus project get REMOTE:<infra project of T> user.sandcastle.v2.removed-keys
```

**PASS:** the revoke exits 0 and prints `Revoked keys on the Machines of
tenant T:` with one row per Machine in the format of `keys-migrate`:
`<P>/ct (container): running; revoked keys: 1 removed, none present, 1
unmanaged line(s)` followed by `- removed SHA256:… (<comment>) from
~/.ssh/authorized_keys`, a row for `vm`, and `<P>/off (container): stopped:
stopped`. The member's login is refused on `ct` and `vm`. The owner and
`$OTHER` still log in. The removed-keys record holds the member's key with
`member $MEMBER` and a time. `sc-adm tenant keys-sync T --check` exits 0.

### 13R-b — a key that is granted again stays

Push a line with the member's key into `~/.ssh/authorized_keys` of `ct`, then
grant the key again as one of the tenant's own:

```bash
sc-adm tenant add-ssh-key T "$(cat member_key.pub)"
sc-adm tenant keys-migrate T; echo $?
ssh -i member_key -o IdentitiesOnly=yes U@<ct ip> true; echo $?
incus project get REMOTE:<infra project of T> user.sandcastle.v2.removed-keys
```

**PASS:** `keys-migrate` reports `0 removed` on `ct` and the pushed line is
still there. The login with the key succeeds. The removed-keys record still
holds the key as `member $MEMBER`: the tenant's own grant is another grant
than the one that was removed, and the record waits for the day nothing
grants the key. Remove it again with `sc-adm tenant remove-ssh-key T
"$(cat member_key.pub)"`: that run removes it from every running Machine and
the login is refused. Grant `$MEMBER` again (`sc-adm tenant grant T $MEMBER`)
and render: the `member $MEMBER` entry is gone from the record.

### 13R-c — a stopped Machine is cleaned by `keys-migrate`

```bash
incus start REMOTE:off --project P
ssh -i member_key -o IdentitiesOnly=yes U@<off ip> true; echo $?
sc-adm tenant keys-migrate T; echo $?
ssh -i member_key -o IdentitiesOnly=yes U@<off ip> true; echo $?
```

**PASS:** the first login succeeds: the Machine was stopped during the
revoke. `keys-migrate` exits 0 and its row for `off` reads `1 removed`. The
second login is refused.

### 13R-d — `--check` counts and removes nothing

Push a line with the member's key into `~/.ssh/authorized_keys` of `ct` again,
then:

```bash
incus exec REMOTE:ct --project P -- sha256sum /home/U/.ssh/authorized_keys     # before
sc-adm tenant keys-migrate T --check; echo $?
incus exec REMOTE:ct --project P -- sha256sum /home/U/.ssh/authorized_keys     # after
```

**PASS:** the row for `ct` reads `revoked keys: 0 removed, 1 STILL PRESENT, 1
unmanaged line(s)` with `! revoked SHA256:… (<comment>) in
~/.ssh/authorized_keys` and `? unmanaged SHA256:… (ED25519) in
~/.ssh/authorized_keys` for `keyH`. The command exits 1. The two `sha256sum`
lines are equal. A `keys-migrate` without `--check` removes the member's line
and keeps the `keyH` line.

### 13R-e — a repeat is a no-op

```bash
sc-adm tenant keys-migrate T; echo $?
sc-adm tenant revoke T $MEMBER; echo $?
```

**PASS:** every running row reads `0 removed, none present`, and both exit 0.
The repeated revoke works although `$MEMBER` is no member any more: it is how
a revoke whose strip failed is completed. `sc-adm --output json tenant revoke
T $MEMBER` prints one JSON value on stdout and the rows on stderr.

### 13R-f — the per-Machine key write honours a removal

`$GONE` is a member of `T` with a Personal Tenant. An approved device login
is valid for ten minutes, so it outlives an allowlist removal. Start two
device logins through the API, approve both in the browser as `$GONE` at the
`verification_uri` each answer names, and only then take `$GONE` off the
Login Allowlist on `/admin/allowlist`. Poll the first login with the key
`$GONE` had and the second with a fresh key:

```bash
A=$(curl -fsS -X POST https://$AUTH/api/device/start | jq -r .device_code)   # approve in the browser
B=$(curl -fsS -X POST https://$AUTH/api/device/start | jq -r .device_code)   # approve in the browser
# now remove $GONE from the Login Allowlist, then:
curl -fsS https://$AUTH/api/device/poll -d "$(jq -n --arg c "$A" --arg k "$(cat gone_key.pub)"   '{device_code:$c, ssh_public_key:$k}')" >/dev/null
curl -fsS https://$AUTH/api/device/poll -d "$(jq -n --arg c "$B" --arg k "$(cat gone_fresh.pub)" '{device_code:$c, ssh_public_key:$k}')" >/dev/null
for k in gone_key gone_fresh; do
  ssh -i $k -o IdentitiesOnly=yes U@<ct ip> true; echo "$k $?"
done
sc-adm tenant keys-migrate T --check; echo $?
```

**PASS:** both logins are refused on `ct`. The activity log has `the key of
$GONE is written to no Machine: the user is not on the Login Allowlist` for
each poll and no `login.ssh_key_distribution` span after the removal.
`keys-migrate --check` exits 0 and counts no unmanaged line for the fresh
key. Grant a suspended user to a second Shared Tenant: its Machines do not
get the key either.

### 13R-g — a member whose Personal Tenant is gone

Delete the Personal Tenant of a member `$LEFT` of `T` (`sc-adm tenant delete
$LEFT --yes --purge`), then `sc-adm tenant revoke T $LEFT`.

**PASS:** the removed-keys record of `T` holds the key of `$LEFT` as `member
$LEFT`, read from the published key file, and the strip removes it from
every running Machine. Repeat with a member for whom no key is left anywhere
(delete the key file from the `sc-keys` volume of every app project first):
the revoke exits 0 and warns `NO KEY OF $LEFT WAS REVOKED ON THE MACHINES`
with the two commands that find and remove the key.

### 13R-h — a tenant that does not render does not stop an allowlist removal

Make one Shared Tenant of `$GONE` fail its render (unset
`user.sandcastle.v2.cidr` on its infra project), then remove `$GONE` from
the Login Allowlist.

**PASS:** the page answers 200 with `$GONE is off the Login Allowlist` and
names the tenant that did not render. `$GONE` is off the list, the
certificate is deleted, and the removed-keys record of every Shared Tenant
holds the key. Restore the CIDR and run `sc-adm tenant rerender <tenant>`. Owner, mode and link count of every
`authorized_keys` file are what they were before 13R-a.

### The gated live test

`TestLiveRevokedKeys` in `internal/incusx` runs the same strip against the
running Machines of one **throwaway** app project. The keys in the
`SANDCASTLE_KEYS_LIVE_REVOKED` file play the tenant's removed keys; nothing is
stored on any tenant. The keys in the `SANDCASTLE_KEYS_LIVE_GRANTED` file are
held by the set, so a key in both files must stay. Bake the keys into the
Machines with cloud-init first and add one line by hand.

```bash
SANDCASTLE_KEYS_LIVE_REMOTE=<admin remote> SANDCASTLE_KEYS_LIVE_PROJECT=<throwaway Incus project> \
SANDCASTLE_KEYS_LIVE_USER=<login user> SANDCASTLE_KEYS_LIVE_GRANTED=<file> SANDCASTLE_KEYS_LIVE_REVOKED=<file> \
  go test ./internal/incusx -run TestLiveRevokedKeys -count=1 -v
# count only, removes nothing:
SANDCASTLE_KEYS_LIVE_CHECK=1 SANDCASTLE_KEYS_LIVE_REMOTE=… SANDCASTLE_KEYS_LIVE_PROJECT=… SANDCASTLE_KEYS_LIVE_USER=… \
SANDCASTLE_KEYS_LIVE_GRANTED=<file> SANDCASTLE_KEYS_LIVE_REVOKED=<file> \
  go test ./internal/incusx -run TestLiveRevokedKeys -count=1 -v
```

**PASS:** two counts in a row print the same rows. After the strip no running
Machine holds a revoked key, and a second strip removes nothing. With
`SANDCASTLE_KEYS_LIVE_CHECK` set the test stops after the counts.

Measured 2026-12-11 with three baked throwaway keys (one removed, one
granted, one removed and granted) and a fourth added by hand. Before the
strip all four logged in on every Machine. After it the removed key was
refused on every running Machine and the other three logged in. Owner, mode
and link count of the files were unchanged. The key was also removed from an
`authorized_keys2` line with `command="…"` options and from inside an old
marker block. A fourth Machine was stopped during the strip; after its start
the removed key logged in, and the next strip removed it. The check named the
hand-added key as unmanaged by fingerprint and removed nothing. A Machine
created without `ssh_authorized_keys` in its cloud-init ended with `status:
done` and no errors.

Three more cases were measured the same day. The strip does its file work as
the login user (`runuser`) on all three images. With the removed key still in
the published file of the project, the strip kept its line and the row read
`0 removed, 1 STILL PRESENT` with `… is still in the published key file and
was kept; publish with: sc-adm tenant keys-sync`; after a publication without
the key the next strip removed it. With `~/.ssh/authorized_keys2` a symlink
to a file only root can read, the row read `REVOKED KEYS NOT CHECKED`, the
test failed as it must, and the target was unchanged.

### Cleanup

Delete the throwaway project. On the hermetic install, tear the install down
as in Phase 0.


## Machine publication lifecycle: fresh nested-Incus E2E

Run this phase only in a new VM with a new **supported** Incus installation:
bootstrap it with `sc-adm install-incus`, not Debian's older Incus package.
The shared `/.sc/platform` payload uses the storage-volume file API available
in the supported Zabbly release. Install the Auth App with `--ingress
cloudflare` and `--simulate-github-token`; GitHub OAuth, browser approval, and
GitHub client credentials are prohibited. The nested VM
uses Tailscale for control-plane access only and keeps `tailscale set
--accept-routes=false`; a separate enrolled Tailnet client accepts the Tenant
subnet route.

The Public DNS Zone token needs `Zone:Read`, `DNS:Edit`, and account-level
`Cloudflare Tunnel:Edit`. Use a disposable subzone and Let's Encrypt staging.
The automated phase creates a disposable project and Machine, starts an HTTP
response on `:3000`, then runs both publication lifecycles:

```bash
SANDCASTLE_E2E=1 \
  SANDCASTLE_E2E_MACHINE_PUBLICATIONS=1 \
  SANDCASTLE_E2E_SIMULATED_GITHUB=1 \
  scripts/e2e.sh publications
```

**Machine Tunnel PASS:** `sc tunnel publish` creates a dedicated Machine
`cloudflared` connector and Sandcastle-owned Cloudflare Tunnel CNAME; public
HTTPS returns the Machine response. An identical publish preserves that CNAME,
`sc ls` renders it in `TUNNEL`, an occupied hostname is refused without
mutation, and repeated `sc tunnel unpublish` is safe while removing the
connector and CNAME. The gate exercises wildcard and omitted-hostname
unpublish; both inspect only that Machine's recorded publication, not zone DNS.
Publish two tunnels and verify a selective wildcard removes only its match;
omitting the hostname must then remove the remaining tunnel. Exercise the same
sequence for two Tailnet names. Both tunnel-over-Tailnet and Tailnet-over-tunnel
claims must fail before altering the existing publication or DNS.
Check the proxied CNAME's ID and target through the Cloudflare API: public DNS
returns Cloudflare edge A/AAAA records rather than the proxied CNAME itself.
Resolve transport probes through `SANDCASTLE_E2E_PDZ_RESOLVER` (default
`1.1.1.1`), then connect to the returned edge with the original HTTPS hostname.
Also check ordinary client resolution; if it differs, inspect the client's
upstream resolver before attributing NXDOMAIN to record creation. The isolated
driver's Incus gateway has been observed returning NXDOMAIN for records that
already resolve at the public resolver. Configure a working upstream on that
test client and verify ordinary curl as well. DNS removal must be checked at
the API and after recursive-cache expiry; absence of a public CNAME alone is
insufficient. Certificate readiness checks retry while issuance is pending.
Assert that the generated systemd unit starts `/.sc/platform/sbin/cloudflared`
(rather than a Machine-private `/usr/local` binary). No Machine receives the Cloudflare API token and the VM has no
inbound public service port.

**Direct-Machine Tailnet PASS:** `sc tailnet publish` creates the existing
Machine Public Hostname lifecycle: DNS-only direct A record(s) to the Machine's
tenant-bridge IPv4, DNS-01 certificate, and Machine-Caddy site block. The
record is never proxied and never targets the Tenant Sidecar's `100.x` address.
From the Tailnet client HTTPS reaches the Machine and serves its certificate;
assert the Machine's Caddy service override executes
`/.sc/platform/sbin/caddy` for start and reload;
the Machine holds the certificate/key but neither it nor the Sidecar holds the
Cloudflare API token. `sc tailnet publish` (default `--wait`) returns ready on
this staging install: its probe accepts a Let's Encrypt staging leaf valid for
the name and prints `HTTPS ok (…, Let's Encrypt staging certificate)` (before
2026-11-25 it timed out after 5 min with `x509: certificate signed by unknown
authority`, so the driver never got past the publish). Repeating publish is idempotent; `sc ls` renders the
requested view in `TAILNET`; repeated `sc tailnet unpublish` safely removes DNS
and the Machine-Caddy site according to Machine Public Hostname cleanup. The
gate also verifies a shell-quoted hostname wildcard and an omitted hostname
select only Tailnet publications recorded on that Machine.

Run `VERBOSE=1` for both paths. It must show immediate progress before a long
wait and Cloudflare method/path/status/duration traces, with credentials
redacted. Direct-Machine Tailnet output must name Machine/subnet-route
resolution and must not invent a Sidecar-IP API step.

Legacy Sidecar-backed publications are transition-only: after upgrading the
nested install, verify they keep their existing target and work until explicit
unpublish, DNS-propagation wait, and a new direct-Machine publish. No command
may retarget a live hostname automatically. This legacy migration is a separate
opt-in E2E run using the prior release artifact; it is not part of the fresh
installation gate above.


## Project certificate acceptance (supersedes per-derived-name orders)

Use the disposable `skorfmann/tod0s` project on its confirmed install. Deploy
updated Auth App and platform payload before testing; record the ACME directory,
project certificate serial, order-log baseline and test start time. Do not
switch networks automatically.

1. `sc project set-domain tod0s tod0s.tc42.uk --dry-run` must plan one project
   certificate; the real command followed by `sc project status tod0s --json`
   must show SANs `tod0s.tc42.uk` and `*.tod0s.tc42.uk`, state and expiry.
2. `sc create tod0s:x1 --alias console-x1` must print `served by project
   certificate`. Serve a test backend on port 3000 and verify HTTPS for
   `x1.tod0s.tc42.uk` and `console-x1.tod0s.tc42.uk` after first boot. Compare
   the peer leaf serial/SANs to the project certificate. No derived/alias
   row or order may appear in the Auth Database or Auth App journal.
3. Add `admin-x1.tod0s.tc42.uk` with `sc hostname add`; verify the same leaf
   and no new order. List/remove the alias; removing the derived name must fail.
4. Use `incus copy x1 x2 --project <actual-incus-project>` with no `-c`
   overrides, then start x2. Verify destination public names contain only
   `x2.tod0s.tc42.uk`, raw cert-state is `project`, raw cert-not-after is empty,
   and `sc ls --json` resolves shared state/expiry. HTTPS uses the same leaf.
5. `sc delete tod0s:x2 --dry-run` must not mutate. Delete for real and verify
   its A/wildcard records disappear and no x2 certificate row remains.
6. Add `'*.x1.tod0s.tc42.uk'` explicitly and verify one per-name wildcard order.
   Create a separate machine with `--hostname web12.tc42.uk`; verify its
   per-name order remains. A two-label alias also gets a per-name order.
7. Verify renewal on a staging deployment: all running machines receive the
   new project serial; a stopped machine receives it on start without an order.
   Unset-domain drops the project row and clears the Caddy selector. Private
   tenant-CA certificate files must remain unchanged throughout.

PASS requires positive journal/DB evidence of the exact order set. A crt.sh
query can corroborate production issuance, but absence there alone is not
proof because certificate transparency indexing may lag. Record live timing
and any unavailable acceptance checks separately from unit tests.


## Phase 13 — Shared Tenants (ADR-0029, `docs/spec/shared-tenants.md`) ✅ 13a–13h PASS 2026-09-22 (13a–13g 2026-09-21)

One tenant, several users. Membership is Tenant Metadata (`v2.members` on
the infra project), every member's login key is authorized on the tenant's
machines, and every member's certificate covers every project. Automation:
`scripts/e2e-shared-tenant.sh`, run on the enrolled Tailnet **client** of a
fresh `--simulate-github-token` install.

**Prerequisites (the feature's own):**
- Two users have completed `sc login` on the install from the client:
  `$OWNER` (thieso2, the client's default key) and `$MEMBER` (skorfmann,
  `--ssh-public-key ~/.ssh/skorfmann_ed25519.pub`, a second key so the
  machine can be shown to authorize both). Each login leaves a remote named
  after its DNS suffix (`thieso2sh`, `skorfmannsh`); the script switches
  users with `sc remote switch <suffix>`.
- The client and the tenant's sidecar share one tailnet, with a
  `tag:sandcastle` autoApprover (Prerequisites above).
- The admin side runs where the admin Incus socket is
  (`SANDCASTLE_E2E_ADMIN_EXEC="incus exec big:<vm> --"` when the install
  lives in a VM), with `SANDCASTLE_INCUS_PROJECT_PREFIX=<prefix>`.
- **Cloudflare ingress hostname depth.** The install's `--auth-hostname`
  must sit directly under the Cloudflare zone (`sh-shared.tc42.uk`):
  Cloudflare's universal certificate covers one label, so a deeper name
  (`x.e2e.sc.tc42.uk`) answers TLS handshake failures from the edge.

```bash
set -a; . ./.env.sc2; set +a
SANDCASTLE_E2E_ADMIN_EXEC="incus exec big:sc-shared-e2e --" SANDCASTLE_E2E_PREFIX=sh \
  scripts/e2e-shared-tenant.sh
```

| Step | PASS criteria |
|---|---|
| **13a** prerequisite | both users list their Personal Tenant; `sc-adm tenant create … --member never-logged-in` is **refused** with ``must run `sc login` `` and creates nothing |
| **13b** create | `sc-adm tenant create moyn-dev --member $OWNER --member $MEMBER --tailscale-authkey … --dns-suffix moyn` prints `Member <u> granted [<prefix>-moyn-dev <prefix>-moyn-dev-default]` for both; `sc-adm tenant users moyn-dev` lists both; `v2.members` on `<prefix>-moyn-dev` = `skorfmann,thieso2`; the default profile's `ssh_authorized_keys` carries **both** members' keys |
| **13c** switch | as `$MEMBER`: `sc tenant list` shows `moyn-dev … member`; `sc tenant switch moyn-dev` enrols the Incus remote `moyn` (certificate-based, `https://<sidecar tailnet ip>:8443`, pinned to `<prefix>-moyn-dev-default`), records `remote_tenants/remote_auth_tokens/remote_brokers/installs[moyn]`, sets `remote: moyn`, `tenant: moyn-dev`, `project: default`; a second switch is a no-op |
| **13d** machine | `sc create web` in the shared tenant; `ssh dev@<ip>` succeeds with **both** the owner's default key and `-i ~/.ssh/skorfmann_ed25519` |
| **13e** project | `$MEMBER`: `sc project create api` (through the auth-app tenant plane, `X-Sandcastle-Tenant: moyn-dev`); `$OWNER` after `sc tenant switch moyn-dev` sees `web` and creates `api:svc` — the other member's certificate was extended with `<prefix>-moyn-dev-api` |
| **13f** scoping | `sc tenant switch $OWNER` back: `sc ls` no longer shows the shared machines (personal remote re-activated) |
| **13h** new device | as `$MEMBER` with a fresh `HOME` (a new device): `sc login <auth> --simulate-token … --as $MEMBER --ssh-public-key …` mints a certificate that already carries every project of `moyn-dev` (infra, `default`, `api`); `sc tenant switch moyn-dev` then `sc incus list` on the shared default project and on `api` both succeed (before the fix: `User does not have permission for project`). Requires `SANDCASTLE_E2E_AUTH_HOST` and `SANDCASTLE_E2E_SIMULATE_TOKEN` |
| **13i** hand-built project | give the tenant an extra project whose `default` profile was configured by hand (no `user.sandcastle.kind`, an `eth0` on a custom managed network, `restricted.devices.nic=managed`); `sc-adm tenant grant moyn-dev <user>` succeeds, logs `skip <prefix>-moyn-dev-<project>: its default profile was not rendered by Sandcastle`, renders the member's key into every Sandcastle-owned project, and leaves the hand-built profile byte-for-byte unchanged (before the fix: `update profiles of …: Only managed network devices are allowed`, aborting the remaining projects) |
| **13j** similar names (#279) | a second Shared Tenant `$MEMBER-team` with `$OWNER` as its only member, and `$MEMBER` holding no trust entry under `sandcastle-<prefix>-$MEMBER`: `sc-adm tenant grant moyn-dev $MEMBER` fails with `no live restricted certificate` and leaves `$OWNER`'s entry (which holds `<prefix>-$MEMBER-team-default`) unchanged; `sc-adm tenant users $MEMBER` does not list `$OWNER`. Ownership of a project is read from its `user.sandcastle.tenant`, never from the name alone. Covered by Go tests; not yet part of a live run |
| **13g** revoke | `sc-adm tenant revoke moyn-dev $MEMBER` prints `members: $OWNER`; `$MEMBER`'s `sc tenant list` no longer lists it and `sc tenant switch moyn-dev` is refused with `not accessible`; the profile no longer carries the member's key |

Since ADR-0039 a revoke also removes the member's key from every running
Machine of the tenant, and the member's `ssh` to `web` is refused while the
owner's still logs in. That criterion was not part of the runs below;
Phase 13R-a has it.

Live run 2026-09-21 (`big:sc-shared-e2e`, Incus 7.4, install prefix `sh`,
Auth Hostname `https://sh-shared.tc42.uk`, client `big:e2e-pdz-client`):
see `docs/e2e-runs/2026-09-21-phase13-shared-tenants.md`; 13h added and the whole
phase re-run 2026-09-22, see `docs/e2e-runs/2026-09-22-phase13-shared-tenants-13h.md`.

## Phase 14 — Path navigation: `sc cd` / `pwd` / `ls <path>` / `mkdir` / `rm` (ADR-0030, ADR-0032) ✅ 14a–14i PASS 2026-09-21 (remote form); install form (ADR-0032) and 14j ⚠️ not yet run

The four levels as a tree walked with a slash grammar, additive to the colon
grammar. Run on the enrolled Tailnet **client** of a `--simulate-github-token`
install with at least two projects (`default`, `web`) and one machine
(`web:dev`); a second enrolled install (any) makes 14g meaningful. Unit
coverage: `go test ./internal/cli -run 'TestCdPwdLs|TestPathToMachine|TestResolvePath|TestInstall|TestLsInstall|TestLsLists|TestCdInto|TestCdWrites|TestMachineJSON|TestPathCompletion'`. `<install>` is the first label of the install's Auth Hostname.

| Step | PASS criteria |
|---|---|
| **14a** pwd | inside a project directory `sc pwd` prints `/<install>/<tenant>/<project>`; `sc pwd --json` carries `install`, `remote` (the enrolled Incus remote), `tenant`, `project`, `level: project` |
| **14b** cd | `sc cd web` (from `default`) prints `/<install>/<tenant>/web`; `.sandcastle.yml` has `project: web`, no `level`; `sc project list` marks `web`; `sc cd nope` fails with `project nope not found`; `sc cd ./dev` fails with `is a machine` |
| **14c** up | `sc cd ..` prints `/<install>/<tenant>`; `.sandcastle.yml` has `level: tenant`, `previous: /<install>/<tenant>/web`, `project: web` kept; `sc ls` lists the project names; `sc create x` is refused with `not in a project`; `sc connect dev -- hostname` resolves `web:dev` through the tenant-wide lookup and `sc connect nope` is refused with `no machine "nope" in any project`; `sc cd -` returns to `/<install>/<tenant>/web` |
| **14d** globs | from `web`: `sc ls '../*'` prints every project under a `path:` header; `sc ls -d '../*'` the paths only; `sc ls -l ..` a `PROJECT DOMAIN IMAGE` table; `sc ls -R ..` the machines of every project; `sc ls ../web/d*` prints `/<install>/<tenant>/web/dev`; `sc ls -d '../**'` lists every project and machine of the tenant; `sc ls '/**/web/*'` the machines of project web; `sc stop /<install>/<tenant>/web/dev`, `sc start ./dev` and `sc restart '/**/dev'` act on `web:dev` |
| **14e** mkdir/rm | `sc mkdir ../api` creates project api (visible in `sc project list`); `sc mkdir -p ../api2/dev` creates project api2 and machine `api2:dev`; `sc rm ../api --yes` deletes the empty project; `sc rm -r ../api2 --yes` deletes `api2:dev` then api2 (interactively, `sc rm -r ../api2` asks ONCE — "Delete project … and its 1 machine (dev)?" — never a second "Delete project" prompt; `-f` asks nothing); `sc mkdir /` and `sc rm ..` are refused with the install/tenant guidance |
| **14f** home/root | `sc cd /` prints `/`; `sc ls` lists the installs (one per Auth Hostname, not one per remote) and `sc ls -l /` shows `INSTALL AUTH REMOTES`; `sc ls /<install>` lists every tenant the install's Auth App lists, `-l` adds `TENANT ROLE SHARED REMOTE`; `sc cd /<install>` writes `level: install`; `sc cd` (no argument) returns to the global config's `/<install>/<tenant>/<project>` |
| **14g** cross-remote | with a second enrolled install: `sc cd /<other install>/<its tenant>/<its project>` switches to the remote enrolled for that tenant (as `sc remote switch` does) and `sc ls` lists that install's machines; `sc cd /<other install>/<unlisted tenant>` fails with `install <other install> does not list tenant`; `sc c /<other install>/<tenant>/<project>/<machine> -- true` from the first install runs without a durable switch (`sc pwd` unchanged); `sc ls <other>:<project>` reports `<its tenant>@<other>:<project>`, not the current tenant |
| **14h** completion | `sc completion zsh` emits a script; `sc __complete cd ../` lists the sibling projects with a trailing `/`; `sc __complete connect ./` lists the project's machines; `sc __complete cd /` lists the installs and `sc __complete cd /<install>/` its Auth App's tenants |
| **14i** compatibility | with `.sandcastle.yml` at project level, `sc ls`, `sc ls -a`, `sc ls 'gbrain:*'` keep their filters (output is now the position line plus names; `-l` restores the table), and `sc c web:dev`, `sc remote switch`, `sc project switch`, `sc tenant switch` behave exactly as in Phases 7c/13 |
| **14j** install form (ADR-0032) | on a client with two remotes for one tenant name on two installs (e.g. `moyn-dev` on obelix and `moyn-dev-miraculix` on miraculix): `sc ls /` shows each install once; `sc ls -d /miraculix/moyn-dev/default/*` and `/obelix/moyn-dev/default/*` list different machines; `sc ls --json /miraculix/moyn-dev/default` entries carry `path` `/miraculix/…` and `remote_path` `/moyn-dev-miraculix/…`; `sc ls -d /moyn-dev-miraculix/moyn-dev/default` prints `/miraculix/moyn-dev/default` and a `note:` on stderr; `sc cd /<install>/<listed tenant without a remote>` enrols the tenant's remote (named `<dns-suffix>-<install>` when another install already uses the suffix) and `sc remote list` shows it; a `.sandcastle.yml` written by an older binary with `level: remote` is read as the install level; with the install's Auth App unreachable `sc ls /<install>` lists the enrolled tenants and notes the list may be incomplete |

Live run 2026-09-21 (`big:sc-shared-e2e`, client `big:e2e-pdz-client`, branch
`feat/path-navigation`): see `docs/e2e-runs/2026-09-21-phase14-path-navigation.md`.

## Phase 15 — Per-machine scratch volume (`/scratch`, #210) ⚠️ not yet run

Every new machine gets a custom volume `<m>-scratch` at `/scratch`, carrying
`/tmp`, `/var/tmp` and the XDG cache, never snapshotted or backed up. Run on
the enrolled client of a `--simulate-github-token` install, in project
`default`. The guest files (`sc-scratch-setup`, `sc-scratch.service`,
`/etc/profile.d/sc-scratch.sh`) come from the project's cloud-init document,
which the Auth App renders: on a project created by an older release, run
`sc project rerender default` against an Auth App on this release first, or
new machines get the volume but no unit (`sc fix <m> --only scratch` and a
restart repair one machine). Run every guest step on a container AND a VM
(Ubuntu 26.04 found the ordering bug the early unit fixes). Unit coverage: `go test ./internal/tenant -run Scratch` and
`go test ./internal/incusx -run 'Scratch|CreateMachine|MachineDelete'` and `go test ./internal/cli -run Scratch`.

| Step | PASS criteria |
|---|---|
| **15a** container | `sc create s1` prints a `Scratch: /scratch on volume s1-scratch (100GiB)` line; `incus storage volume show <pool> s1-scratch --project <p>` shows `user.sandcastle.scratch: "true"`, `size: 100GiB`, no `snapshots.schedule` value, and `used_by` lists only `s1`; `incus config device show s1` has a `scratch` disk at `/scratch` with that source |
| **15b** VM | `sc create s2 --vm --scratch-size 20GiB`: the volume has `size: 20GiB`; inside, `findmnt /scratch` shows `virtiofs` and `touch /scratch/tmp/x` works as the login user |
| **15c** guest binds | inside `s1` and `s2`, after first boot and again after `sc restart`: `systemctl is-system-running` prints `running` and `systemctl --failed` lists nothing (no `226/NAMESPACE` from a PrivateTmp service); `hostnamectl` prints the machine's hostname; `findmnt /tmp` and `findmnt /var/tmp` show bind mounts whose source path ends in `/tmp` and `/var-tmp` of the scratch volume; `stat -c %a /tmp /var/tmp` prints `1777` twice; `systemctl is-enabled sc-scratch` is `enabled`, and after the restart `systemctl is-active sc-scratch` is `active` (on first boot cloud-init runs the setup itself and restarts the PrivateTmp services, so the unit is only enabled); in `s2` (VM) `findmnt -n /scratch \| wc -l` prints `1` (the unit mounted the share, the Incus agent did not mount it again) |
| **15d** caches | the default profile installs no Go, pip or zsh, so first `sudo apt-get update && sudo apt-get install -y golang-go python3-pip`. In an interactive `sc connect <m>` shell: `echo $XDG_CACHE_HOME` and `bash -lc 'echo $XDG_CACHE_HOME'` both print `/scratch/cache/<user>`, and `stat -c '%a %U' /scratch/cache/<user>` prints `700 <user>`; a non-interactive `ssh <m> 'echo $XDG_CACHE_HOME'` prints nothing (documented). Then `mkdir /tmp/h && cd /tmp/h && go mod init h && printf 'package main\nfunc main() {}\n' > main.go && go build` and `python3 -m pip download --no-deps -d /tmp/dl requests`: `du -s /scratch/cache/<user>/go-build /scratch/cache/<user>/pip` prints two non-zero sizes. `XDG_CACHE_HOME=/elsewhere bash -lic 'echo $XDG_CACHE_HOME'` prints `/elsewhere`. With the dir loosened (`chmod 755 /scratch/cache/<user>`), a fresh login shell (`env -u XDG_CACHE_HOME bash -lc true`) sets it back to `700` |
| **15e** quota | in `s2` (20GiB), `dd if=/dev/urandom of=/scratch/tmp/big bs=1M count=21000` fails (urandom, because ZFS compression stores zeros as nothing) with `Disk quota exceeded` (EDQUOT from the ZFS quota); `df /home /` before and after shows no change in free space |
| **15f** snapshots | `incus snapshot create s1` (or waiting for a scheduled run) creates no snapshot of `s1-scratch` (`incus storage volume snapshot list <pool> s1-scratch --project <p>` is empty); a pool with `volume.snapshots.schedule` set still gives the new volume no schedule |
| **15g** delete | `sc delete s1 --yes` removes `s1` and `s1-scratch`; `incus storage volume list <pool> --project <p>` shows no `*-scratch` orphan. With a scratch volume that cannot be deleted (e.g. attached to a second instance by hand), `sc delete` exits non-zero naming the volume and the `incus storage volume delete` command |
| **15h** opt-out and legacy | `sc create s3 --no-scratch` creates no volume, `/tmp` stays on the root disk, `systemctl --failed` lists nothing, and after `sc restart s3` `systemctl is-active sc-scratch` is `active` (the unit ran and found no volume); `sc create s4 --scratch-size lots` fails before anything is created; a machine created by an older binary (no unit) boots unchanged with no failed units; in a project not yet re-rendered, a new machine gets `/scratch` but `systemctl cat sc-scratch` fails until `sc project rerender` (new machines) or `sc fix <m> --only scratch` (that machine) |
| **15i** project delete | a project holding machines with scratch volumes is deleted by `sc project delete` without a volume-in-use or volume-left error |
| **15j** migration | on a tenant with a machine `old` created by a pre-#210 binary (container, running) and a stopped VM `oldvm`: `sc-adm tenant scratch-migrate <tenant> --check` lists both as `would attach` and creates nothing (`incus storage volume list` unchanged); the real run reports `old` as `attached (live)` and `oldvm` as `attached (mounted at next start)`, and `old` sees `/scratch` without a restart; a second run reports every machine as `already has scratch` and changes nothing; the sidecar is never listed. A pre-#210 `--bare` machine is listed as `skipped (bare machine: re-create it to get scratch)` by both runs and gets no volume; a hand-made unmarked `<m>-scratch` volume makes `--check` report that machine `FAILED` with the same reason as the real run. Run without `SANDCASTLE_INCUS_PROJECT_PREFIX` against a non-default install (obelix): stderr notes the install and the run proceeds. With a second app project, `--check --project <short>` and `--project <full incus name>` list only that project's machines, and `--project nope` fails naming `"nope"` before touching anything. Then `sc fix old --only scratch` and `sc restart old`: `findmnt /tmp` shows the bind. A file put in `/var/tmp` before the restart (`touch /var/tmp/keep`) is still there after it, now on the volume (`ls /scratch/var-tmp/keep`); data in the old `/tmp` is not copied and nothing is deleted |

---

## Phase 16 — Native Incus Mirror ⚠️ not yet run

On a client whose `~/.config/incus` already holds an admin `client.crt`,
`sc login` enrolls into `~/.config/sandcastle/incus`. The mirror copies each
Sandcastle remote into `~/.config/incus` with the Sandcastle keypair as
`clientcerts/<remote>.crt`/`.key`, so plain `incus` reaches it. Unit coverage:
`go test ./internal/config -run NativeMirror` and
`go test ./internal/cli -run SyncNativeIncusMirror`.

| Step | PASS criteria |
|---|---|
| **16a** login | `sc login <auth-hostname>` prints ``Plain `incus` remotes in ~/.config/incus: added <remote>.``; with no `INCUS_CONF`, `incus list <remote>:` lists the tenant's machines, and `incus list <admin-remote>:` still works with the admin identity |
| **16b** untouched | `~/.config/incus/client.crt`, `default-remote`, aliases and every admin remote are byte-identical before and after; a native remote that already had the Sandcastle remote's name is left as-is and the login prints `Note: not mirroring <name>: …` |
| **16c** idempotent | `sc update --check` shows `native incus mirror … N remote(s) current`; a second `sc login` leaves `~/.config/incus/config.yml` unmodified (same mtime) |
| **16d** removal | after the remote is dropped from `~/.config/sandcastle/incus` (`INCUS_CONF=~/.config/sandcastle/incus incus remote remove <remote>`), `sc update --yes` removes it and its `clientcerts`/`servercerts` files from `~/.config/incus` |
| **16e** opt-out | with `SANDCASTLE_INCUS_NATIVE_MIRROR=0` (or `incus_native_mirror: false` in `~/.config/sandcastle/config.yml`) no sync runs and `sc update --check` shows no mirror row; mirrors made earlier stay |

---

## Phase 35 — Sidecar ingress: public names through the tenant sidecar (ADR-0036, ADR-0037, ADR-0038) ⚠️ 35a to 35p run 2026-12-12 on `8525660a` with Let's Encrypt staging, `moyn-dev.net` and the tailnet: 3 FAIL (35n-2, 35n-5, 35n-6), 35e, 35g and 35n-4 in part, 35o n/a; the credential-free script: 81 PASS, 0 FAIL 2026-12-12 on an install upgraded from `origin/main` (see [Run record and script](#run-record-and-script))

The tenant sidecar ends TLS for a Project's public names and routes each
request by name and port to a Machine's forwarder, which passes it to an open
port on the Machine's loopback. A new Project Domain claim starts on
`sidecar-only` routing unless the install is deployed with
`--default-project-routing=machine` or `sidecar` (#376); a claim made before
keeps its routing until it is flipped. Default Project Domains stay off until
the install is deployed with `--default-project-domains`.

Steps 35a to 35p need a Cloudflare zone, an install deployed with the staging
`--acme-directory`, and a client on the Tenant Tailnet. Their core is scripted
as phases 10 to 12 of the script; the rest is run by hand. Staging certificates are not browser-trusted: the
checks pass `-k` to curl and read the issuer, not trust. The parts that need
no credential run from `scripts/e2e-sidecar-ingress.sh`; see
[Run record and script](#run-record-and-script).

Names used below: tenant `T`, a throwaway project `P` with the Project Domain
`D = e2e-<run>.<zone>`, Machines `m1` and `m2` in `P`, and the sidecar's
bridge address `S` (`.3` of the tenant network). `https_code <url>` is
`curl -sk -o /dev/null -w '%{http_code}' <url>`.

Unit coverage without an install:
`go test ./internal/sidecarroute ./internal/tenant -run 'Proxy|Decide|Nft|ServiceUnit|Seal|Parse|Forwarder|SCPort|PublishPort'`,
`go test ./internal/authapp -run 'SidecarRouting|ProjectRouting|DefaultProjectDomain|FreshClaim|ReplacedDomain|BuildRouteTable|AMachineWithoutAMarker'`,
`go test ./internal/incusx -run 'PushSidecarRoutes|SidecarRouteStatus|MachineCertificateRemove|TenantSidecars'`
and `go test ./internal/cli -run 'Host|Port'`.
`TestForwarderCaddyfileServesOpenPortsOnly` runs only with a `caddy` binary on
PATH or in `SANDCASTLE_TEST_CADDY`.

| Step | What | PASS criteria |
|---|---|---|
| **35a** NIC filtering | `sc create P:m1 --port 8080`, `sc create P:m2`; then `incus config show m1 --expanded --project <P's Incus project>` | `eth0` carries `security.ipv4_filtering: "true"` and `security.mac_filtering: "true"`; the sidecar's NIC carries neither. Both Machines get their DHCP address (`sc ls --json` `privateIP` set) and keep it across `sc restart`. Inside `m2`, `sudo ip addr add <m1's address>/32 dev eth0` and then `sudo arping -c 3 -I eth0 -s <m1's address> S` get no reply, and `sudo ip link set eth0 address 02:00:00:00:00:01` stops all traffic from `m2` until it is set back (spoofed frames are dropped). `ping -c 1 S` from `m2` with its own address works |
| **35b** forwarder | inside `m1`: `systemctl is-active sandcastle-forwarder.service`, `ss -ltn`, `cat /etc/sandcastle/forwarder/machine.env`, `ls /etc/sandcastle/ports.d` | the unit is `active` and listens on `:61080`; `machine.env` holds `SANDCASTLE_MACHINE=m1` and `SANDCASTLE_SIDECAR=<the sidecar's bridge IPv4>`; `ports.d` holds exactly `8080` (the default port from `--port`) and is owned by the login user. In `m2` it holds `3000`. `sc ls --json` lists `defaultPort` `8080` for `m1` and `null` for `m2`, which was created without `--port` (the forwarder still opens 3000). From `m2`, `curl -s -o /dev/null -w '%{http_code}' -H 'X-Sandcastle-Machine: m1' -H 'X-Sandcastle-Port: 8080' http://<m1's address>:61080/` is `403`: the forwarder answers only the sidecar. From the sidecar (`incus exec` into it) the same request with `X-Sandcastle-Machine: m2` is `421`, and with `X-Sandcastle-Machine: m1` and a port that is not digits it is `400` |
| **35c** ports.d and `sc-port` | inside `m1` as the login user: `sc-port open 9000`, `sc-port list`, `sc-port url 9000`, `sc-port close 9000`, `sc-port open 0`, `sc-port url 9001`; and over a non-login shell: `ssh <m1> sc-port list` | `open` prints `open 9000  https://9000-m1.D` and creates `ports.d/9000`; `list` prints `8080` and `9000`, sorted, one per line; `url` prints `https://9000-m1.D`; `close` prints `closed 9000` and removes the file. `sc-port open 0` exits 2 naming `0` and opens nothing. `sc-port url 9001` prints the URL and warns on stderr that 9001 is closed. `sc-port` is on the non-login PATH (`/usr/local/bin/sc-port`). The forwarder needs no reload: a request to a port opened a moment ago passes (35h) |
| **35d** `sc port` | from the client: `sc port open P:m1 9100 9101`, `sc port list P:m1`, `sc port list P:m1 --json`, `sc port close P:m1 9101`, `sc stop P:m2 && sc port open P:m2 9100` | `open` prints the open list it leaves (`8080 9100 9101`); `list` prints the same; `--json` carries `machine` and `openPorts`; after `close` the list is `8080 9100`. The files are owned like `ports.d`, so `sc-port close 9100` as the login user in `m1` works. The stopped `m2` is refused before any exec with `start it with: sc start P:m2`. Then `sc start P:m2` |
| **35e** routing refusals | `sc project routing P` on a Project without a domain; `sc project set-domain P D`; `sc project routing P sidecar` then `sc project routing P machine` (P on `machine`, where 35f starts); `sc project routing P sidecar-only`; on a tenant with a legacy sidecar tailnet publication, `sc project routing P sidecar` | Without a domain the read reports `machine` and a set exits non-zero with `claim one with sc project set-domain`. `set-domain` prints `routing: sidecar-only` (a new claim, #376), and `sc project routing P` prints `sidecar-only`. After the two moves it prints `machine`. `machine` to `sidecar-only` is refused and names `sc project routing P sidecar`. A legacy publication refuses the flip, names its hostnames and `sc tailnet unpublish`, and the routing stays `machine`. No DNS record changes in any of the refusals |
| **35e-1** a new claim starts on `sidecar-only` (#376) | a throwaway project `P2`: `sc project create P2 --domain D2` (`D2 = e2e2-<run>.<zone>`); wait for `*.D2` at `S` and `certs/D2/` on the sidecar; then `sc create P2:m3 --port 8080` with a server on `127.0.0.1:8080` in `m3`; time `https_code https://m3.D2/` from the moment the server runs; `ls /etc/sandcastle/tls/` in `m3`. Then, on a tenant with a legacy sidecar tailnet publication, `sc project set-domain P3 D3`. Clean up `P2` and `P3` | `create` prints `routing: sidecar-only`, and `sc project routing P2` reads `sidecar-only`. The Auth App installs `sandcastle-route.service` on the sidecar if no Project of `T` had done so. `*.D2` resolves to `S` before `m3` exists, and no `m3.D2` record is written. **A Machine created in a fresh Project with a domain serves valid TLS without waiting for the five-minute reconcile:** `https://m3.D2/` answers 200 from the 8080 server, with the staging certificate of `*.D2` from the sidecar, within two minutes of the server starting (the issue saw `tlsv1 alert internal error` for five minutes under `machine`). `m3` never holds `/etc/sandcastle/tls/D2/` (the script looks 8 times over 40 s after the first 200, past the reconciler's settle passes, so a certificate pushed and then retired is caught), and the Auth App journal has no `caddy setup marker missing … not pushed` line for `m3`. With the legacy publication, `set-domain P3 D3` exits 0, prints `routing: machine` and a `note:` line naming the publication, `sc tailnet unpublish`, `sc project routing P3 sidecar` and `sc project routing P3 sidecar-only`; `sc project routing P3` reads `machine`. A claim made before the update reads the routing it had, and `set-domain` with another domain keeps it. Scripted as `11a` to `11a5` A project that already has an `sc hostname add` name before its first claim starts on `machine`, its names keep their records at the Machine, and the `note:` names `sc project routing <p> sidecar`. |
| **35f** flip to `sidecar` | `sc project routing P sidecar`, then watch `dig +short A <name> @1.1.1.1` and the sidecar (`incus exec sidecar --project <T's infra project> -- …`) | The command prints `project P routing changed from machine to sidecar`; repeating it prints `project P already routes sidecar`. On the sidecar, `sandcastle-route.service` is active and listens on `S:443` and `S:80`; `/etc/sandcastle/route/table.json` lists `m1.D` at port 8080 and `m2.D` at 3000; `/etc/sandcastle/route/served-version` equals the table's `version`; `/etc/sandcastle/route/certs/` holds the Project Certificate of `D`. **DNS flips only after the sidecar is verified:** the first `*.D` record at `S` appears in the pass after the served version matched (the Auth App log has the push before the record change), and while the sidecar is unverified (stop the unit before the flip, or make `served-version` read-only) the per-Machine records stay at the Machines' addresses. Once verified: `*.D` resolves to `S`, the per-Machine A records `m1.D` and `m2.D` are gone, and no `*.m1.D` record exists. The Machines still hold `/etc/sandcastle/tls/D/` |
| **35g** Route Table push | `sc hostname add P:m1 admin-m1.D --port 9100`; `sc delete P:m2 --yes` then `sc create P:m2`; restart the proxy and replace its table by hand with an older copy | The add prints `Opened port 9100 on machine P:m1` and `sc port list P:m1` lists 9100. After each change the sidecar's `table.json` changes within one reconcile pass and `served-version` follows it: `admin-m1.D` maps to `m1` port 9100, the recreated `m2` has its new address. No DNS record changes for any of it. A websocket held open to `https://m1.D` across the changes stays open. A table edited by hand is replaced on the next pass and the served version matches again |
| **35h** names and port names | `https_code https://m1.D/` with a server on `127.0.0.1:8080` in `m1`; `https://admin-m1.D/` with a server on `[::1]:9100`; `https://9100-m1.D/`; `https://8080-m2.D/` | `m1.D` answers from the 8080 server, `admin-m1.D` from the `::1`-only 9100 server, `9100-m1.D` the same. The service sees `Host: m1.D`, `X-Forwarded-Proto: https` and `X-Forwarded-For` the client's tailnet address, and neither `X-Sandcastle-*` header. A server-sent event stream arrives unbuffered. `8080-m2.D` (a port name on a Machine without that port open) is 404 with `X-Sandcastle: port-closed`. `sc hostname add P:m2 8123-m2.D` is refused: an alias may not look like a port name |
| **35i** URL ports | `https_code https://m1.D:9100/`, `https://m1.D:443/`, `https://m1.D:40000/`; `nft list ruleset` on the sidecar | `:9100` answers from the 9100 server: the nft rule on the sidecar redirects ports 1024 to 32767 on `S` to the proxy, except 53 and 9443. `:40000` (outside the range) does not connect. `dig @S` still answers and the signer on `S:9443` still answers its own protocol |
| **35j** closed ports and unknown names | `curl -sk -D - https://5432-m1.D/`; `https://ghost.D/`; `https://admin.m1.D/`; `http://m1.D/` | `5432-m1.D` is 404 with `X-Sandcastle: port-closed` and a body naming `sc-port open 5432`. `ghost.D` is 404 from the sidecar, without the `port-closed` header. `admin.m1.D` resolves through `*.D` and fails the TLS handshake (no certificate covers two labels). `http://m1.D/` redirects to `https://m1.D/` |
| **35k** wrong Machine (421) | make the table stale: on the sidecar, swap `m1`'s and `m2`'s addresses in `table.json` by hand right after a pass, then request `https://m1.D/` before the next pass | the answer is 421 from `m2`'s forwarder, never a page from `m2`'s services. The next pass rewrites the table and the request reaches `m1` again |
| **35l** `sc host` | `sc host P:m1`, `sc host admin-m1.D`, `sc host 9100-m1.D`, `sc host https://m1.D:9100/x`, `sc host --ip P:m1`, `sc host --ports P:m1`, `sc host --json P:m1`; a Machine named `add`: `sc create P:add`, `sc host P:add` | Each prints `machine  P:m1 (running)`, its address, `connect  sc connect P:m1`, the `ssh` line with `HostKeyAlias m1.P.<suffix>` and the `https` lines; the URL form adds a `url` line with port 9100. `--ip` prints only the address. `--ports` adds `ports  8080 9100`. The JSON carries every field. `sc host add` alone is the hostname verb; `sc host P:add` describes the Machine. Nothing is started: `sc stop P:m2; sc host P:m2` shows `stopped` and address `-`, and `sc host --ip P:m2` fails |
| **35m** flip to `sidecar-only` | `sc project routing P sidecar-only` | **Certificates retire only after DNS points at the sidecar:** in the first pass the Machines keep `/etc/sandcastle/tls/D/`, and they lose it only in a later pass, after `*.D` resolved to the verified sidecar. Then `ls /etc/sandcastle/tls/` in `m1` holds no `D` and no per-name directory of its names, and `https://m1.D/` still answers through the sidecar. `sc project status P` keeps `certState` `issued`. A per-name certificate of an explicit name outside `D` stays on the sidecar only |
| **35n** roll back | `sc project routing P machine` | Within two passes the per-Machine A records return at the Machines' addresses, `*.D` is gone, and the certificates are pushed to the Machines again (`/etc/sandcastle/tls/D/cert.pem` present). With no other sidecar-routed Project left in `T`, the sidecar gets an empty table and its `certs/` directory is emptied. `sc fix --only ssh-key` lists the public names in the managed SSH block again |
| **35n-1** the way back needs `sidecar` | with `P` on `sidecar-only`: `sc project routing P machine`; then `sc project routing P sidecar` | The move is refused (HTTP 409), names `sc project routing P sidecar`, and the routing stays `sidecar-only`. No record changes. The move to `sidecar` is accepted and the next passes push the certificates to the Machines again |
| **35n-2** records wait for the certificate | with `P` on `sidecar-only` and the certificates gone from the Machines: `sc project routing P sidecar && sc project routing P machine` without waiting between them; watch `dig +short A m1.D @1.1.1.1`, `ls /etc/sandcastle/tls/D/` in `m1` and the sidecar's `table.json` | **A record returns only to a Machine that holds the certificate:** while `/etc/sandcastle/tls/D/cert.pem` and `key.pem` are missing in `m1`, `*.D` stays at `S`, no `m1.D` record exists, the sidecar's table still lists `m1.D` and `https://m1.D/` answers through the sidecar. The per-Machine records appear only in a pass after the one that pushed the certificate. **The sidecar keeps the name for the record's TTL:** its `table.json` lists `m1.D` and `certs/D/` exists for at least 70 s (TTL 60 s plus 10 s) after the pass that first read `m1.D` at the Machine, and both are gone within one pass after that, without waiting for the five-minute pass. `curl --resolve m1.D:443:S https://m1.D/` answers 200 through the sidecar during those 70 s, so `https://m1.D/` answers with a valid certificate at every point. The same wait holds forwards: under `sidecar-only`, `/etc/sandcastle/tls/D/` stays on `m1` for at least 70 s after `*.D` was first read at `S` and after the pass that first read `m1.D`'s own record gone (a name held for its forwarder, 35n-5, keeps its own record longer) |
| **35n-3** a Machine started after the roll back | with `P` on `sidecar-only`: `sc stop P:m2`; `sc project routing P sidecar`, `sc project routing P machine`; wait until `*.D` is gone; `sc start P:m2` | The stopped `m2` holds nothing back: `m1.D` returns and `*.D` goes without it. After the start, no `m2.D` record is written until a pass has read `/etc/sandcastle/tls/D/` in `m2`; then the record appears at `m2`'s address |
| **35n-4** held names in the status | during 35n-2, before the certificate is on `m1`: `sc project routing P` and `sc project routing P --output json`; again after the records returned | The text lists `N names have not returned to their machine:` with one line per name, `m1.D: the record stays at the sidecar: … does not hold certificate D yet`. The JSON carries `held` with `name`, `machine`, `place` `sidecar` and `reason` `certificate-not-installed`. After the records returned the line is gone and the JSON has no `held` field. A Machine without a per-name Caddy Setup Marker (an image older than ADR-0028) keeps its name in the list with `reason` `no-setup-marker`, and the Auth App journal has one `WARN` line for it |
| **35n-5** records wait for the forwarder | with `P` on `machine` and `m1` running, **after `P` went through `sidecar` and back once** (so an earlier pass saw the forwarder active): in `m1`, `systemctl disable --now sandcastle-forwarder` and make `/.sc/platform/sbin/forwarder-setup` fail (or test on a Machine without the platform payload); `sc project routing P sidecar`; `sc project routing P` and `sc project routing P --output json`; then `systemctl enable --now sandcastle-forwarder` in `m1` and wait one pass | **A name's own record moves to the sidecar only after a pass saw the forwarder active:** `*.D` goes to `S`, `m1.D` stays at `m1`'s address and `https://m1.D/` answers from the Machine with a valid certificate. The pass asks `m1` again although an earlier pass saw its forwarder active, so no request answers 502 through the sidecar. The text lists `1 name has not moved to the sidecar:` with `m1.D: the record stays at the Machine: the forwarder (sandcastle-forwarder.service) is not active on …`. The JSON carries `held` with `name` `m1.D`, `machine` `m1`, `place` `machine` and `reason` `forwarder-missing`, and the Auth App journal has one `WARN` line. Under `sidecar-only` the certificate stays on `m1` while it is held. After the forwarder is active, `m1.D` is deleted and the name answers through the sidecar. A Machine whose forwarder is only stopped is repaired by the pass itself: it runs `forwarder-setup` once, and once more after each `sc project routing` change, and the records move in the same pass. A stopped Machine is not asked and its names move |
| **35n-6** the proxy unit and its served version | on the tenant sidecar, with `P` on `sidecar`: `systemctl is-active sandcastle-route`; `systemctl show sandcastle-route -p CapabilityBoundingSet -p ProtectSystem -p NoNewPrivileges -p DropInPaths`; `cat /etc/sandcastle/route/served-version`; `nft list table ip sandcastle-route`; then `systemctl stop sandcastle-route` and repeat the last two; wait one pass | **The sandboxed unit runs in the sidecar container:** the unit is `active`, shows `CapabilityBoundingSet=cap_net_bind_service`, `ProtectSystem=strict`, `NoNewPrivileges=yes`, `https://m1.D/` and `https://m1.D:8123/` answer. `DropInPaths` lists `/run/systemd/system/service.d/zzz-lxc-service.conf` (the LXC generator, which sets `NoNewPrivileges=no`) before `/etc/systemd/system/sandcastle-route.service.d/zzzz-sandcastle-route.conf`, which sets it back. `ProtectProc`, `ProtectControlGroups` and `ProtectKernelTunables` are not criteria: the generator resets them in every container and the unit does not set them. A unit that does not start under `NoNewPrivileges=yes` in the container (`journalctl -u sandcastle-route`) is a FAIL of this row; record the host's kernel and AppArmor state with it. `served-version` holds the version of `table.json`. After the stop the `sandcastle-route` nft table and `served-version` are both gone. The next pass starts the unit and loads the table again, and `served-version` returns. A certificate directory with an unreadable pair under `/etc/sandcastle/route/certs/` removes `served-version` within seconds and the Auth App journal reports `the proxy reports no served Route Table version` |
| **35o** Default Project Domains | redeploy the Auth App with `--default-project-domains` (staging, a zone covering the Auth Hostname); `sc project create q`; `sc project list -l`; `sc project set-domain q e2e2-<run>.<zone>` then `sc project unset-domain q`; then redeploy without the flag | `q` gets `q.<suffix>.<auth hostname>` within one pass, marked `(default)` in `sc project list -l`; existing Projects without a domain are backfilled, at most 10 new defaults in 7 days. `set-domain` replaces the default; `unset-domain` returns to the default in the same request; unsetting the default itself is refused. Over HTTPS the Auth App's cookies are `__Host-sandcastle_session` and `__Host-sc_login_next`. Without the flag nothing new is claimed |
| **35o-1** cross-origin posts are refused | signed in to the Auth App in a browser over HTTPS; from a page served at `https://m1.D/` (same site under a Default Project Domain), submit a form `POST https://<auth hostname>/device` with `action=approve` and `user_code=<a code from sc login on another computer>`; then the same POST from the Auth App's own page; then `curl -X POST -H 'Authorization: Bearer <token>' -H 'Origin: https://m1.D' https://<auth hostname>/api/projects` | The cross-origin POST gets `403` and the device login is not approved. The same-origin POST works. A bearer-token request without a session cookie is not affected by the Origin header |
| **35o-2** old cookies after the upgrade | a browser that holds `sandcastle_session` from before the upgrade opens `https://<auth hostname>/` after `sc-adm update` | The response carries `Set-Cookie: sandcastle_session=; Path=/; Max-Age=0; HttpOnly; Secure`, the user signs in once and then holds `__Host-sandcastle_session`. CLI logins keep working without a new login |
| **35p** cleanup | `sc project routing P machine`, `sc delete P:m1 P:m2 P:add --yes`, `sc project delete P --yes` | no `*.D` record and no per-Machine record left in the zone; the claim is released |

The deprecated internal DNS stack (ADR-0036) is not part of this phase: the
Machine Private Hostname keeps resolving through the sidecar CoreDNS and its
Caddy keeps serving the Tenant-CA leaf under every routing (Phase 8b and 8c).

### Run record and script

**Result with the tenant-wide NIC filter check.** ✅ 86 PASS, 0 FAIL, run `20261212-162148`, on the same install
with the binary of the commit that added `9c1` to `9c5`. Before the run, on that install: the `default` profile of
the sibling project `services` was stripped of both filters, and `sc project routing boxes sidecar` on the Launch
Project, which was on `sidecar` already, printed `re-rendered the profiles of services`; the profile and the running
Machine `kitchen` had both filters again. With the profile's `user.sandcastle.kind` removed as well, the same
command and `sidecar-only` were refused with the `incus profile device set` command for that profile.

**Result on an upgraded install.** ✅ 81 PASS, 0 FAIL, run `20261212-160402`, on the install that Phase 36 had
just made from `origin/main` `2ee1e932` and moved to this branch. The run before it, `20261212-153633` on the same
kind of install, failed 7 checks: the new Machine had no forwarder and no `ports.d` (`3a` to `3c`), its NIC was
not filtered (`5a`, `5b`, `5e`), and `9e` read a Route Table from before the flip. The tenant still had `main`'s
Machine profile, because the upgrade ran `payload-sync` and no profile re-render. The script now runs
`sc-adm tenant rerender <tenant>` after `payload-sync` on an install it keeps (`1b3`), which is what
`sc-adm update --all` does after the binaries, and `9d` waits for the test Machine's name in the table. The Auth
App also re-renders a project's profile before it stores a move from `machine` to `sidecar`: on the earlier
install, moving the Launch Project to `machine` and back to `sidecar` put the filters on its profile and on three
running Boxes, which kept their addresses; on one of them a spoofed address got no answer.

**Earlier result.** ✅ 76 PASS, 0 FAIL on 2026-12-12 on `big:sc-e2e-srv` + `big:sc-e2e-cli` (Incus 7.7), on the
branch head that includes the forwarder's sidecar-only source check (`4b2`) and `sc-adm tenant payload-sync`
(`1b2`). An earlier run on build `005626c9` had 73 PASS, 1 FAIL: `sc-port` was not on PATH in a
non-interactive shell (script check `3g`), fixed since. A fresh install (`E2E_FRESH=1`) and a re-run on it both converge.

`scripts/e2e-sidecar-ingress.sh` runs the credential-free part of this phase on two disposable VMs of an Incus remote, with no Cloudflare,
Tailscale or GitHub credential. The server VM gets `sc-adm install --ingress none --simulate-github-token <random>`
and the proxy device `e2eedge` (Prerequisites). The client VM resolves the Auth Hostname through `/etc/hosts` and
reaches the tenant network through a static route via the server VM. The server VM masquerades the client towards
the CIDR pool, because Machines route `10.0.0.0/8` to the sidecar (DHCP option 121) and would answer a 10.x client
there.

```sh
SC_BIN=bin/linux-amd64/sandcastle E2E_REMOTE=big E2E_SRV=sc-e2e-srv E2E_CLI=sc-e2e-cli scripts/e2e-sidecar-ingress.sh
scripts/e2e-sidecar-ingress.sh 3 4        # named phases only; 1 and 2 must have passed once
E2E_FRESH=1 scripts/e2e-sidecar-ingress.sh  # remove the install under the prefix first
```

**Inputs.** All are environment variables with defaults: `SC_BIN` (the binary under test,
`bin/linux-amd64/sandcastle`), `E2E_REMOTE` (`big`), `E2E_SRV` and `E2E_CLI` (the two VMs, `sc-e2e-srv` and
`sc-e2e-cli`), `E2E_PREFIX` (`sc2`), `E2E_AUTH_HOST` (`auth.sidecar-e2e.test`), `E2E_CIDR_POOL`
(`10.91.0.0/16`), `E2E_USER` (`e2eside`), `E2E_MACHINE` (`fw1`), `E2E_HAND_DOMAIN` (the hand-wired Project
Domain of 35-8), `E2E_SEED_ZONE` (the seeded zone of 35-9, `sidecar-e2e.test`) and `E2E_FRESH` (`0`).
Positional arguments name the phases to run. Script check `Nx` belongs to row 35-N below.

A re-run keeps the install, moves the binary under test into every appliance, recreates the test Machine and
rewrites every hand-wired file. Each check prints `PASS|FAIL|INFO <id> <assertion>` and the line it was judged
on; logs are in `logs/sidecar-ingress-e2e/<UTC time>/`. Checks marked **hand** use a setup that the product
would make with credentials (script ids ending in `h`); checks marked **seeded** stand on a database row that
stands in for a credential. 35-1 to 35-7 and the Auth App's push in 35-9 take the product path.

| Check | PASS when |
|---|---|
| **35-1** install | `sc-adm install --ingress none --simulate-github-token …` exits 0, `sandcastle-auth-app` is active, `curl http://<auth-host>/healthz` from the client is 200 |
| **35-2** client | `sc login http://<auth-host> --simulate-token … --as <user> --skip-setup` exits 0, `sc tenant list` shows the tenant, `sc create fw1` exits 0, the Machine is RUNNING with cloud-init done, and `sc connect fw1 -- hostname` answers |
| **35-3** forwarder and open list | on the Machine `sandcastle-forwarder.service` is active and listens on `61080`; `/etc/sandcastle/ports.d/3000` exists (no `--port`); `sc port open fw1 8123` prints `open ports 3000 8123`, `sc port list` the same, `sc port close fw1 8123` drops it; `sc-port open 8124` as the login user over ssh creates `ports.d/8124` owned like `ports.d`; `sc-port url 8124` without a Project Domain says `has no domain`; **`sc connect fw1 -- command -v sc-port` prints a path ending in `/sc-port`, `/usr/local/bin/sc-port` on a current build** (a non-interactive shell finds it) |
| **35-3b** default port | `sc port default fw1` prints `default port 3000 (Sandcastle's default)`; `sc port default fw1 8123` prints `default port 8123`, and afterwards the key `user.sandcastle.v2.default-port` and `/etc/sandcastle/default-port` both hold `8123`; `sc port default fw1 default` unsets the key and removes the file. Script checks 3l to 3o |
| **35-4** data path | with a server bound to `127.0.0.1:8123` and port 8123 open, `curl -H 'X-Sandcastle-Machine: fw1' -H 'X-Sandcastle-Port: 8123' http://<machine-ip>:61080/` from the tenant sidecar is 200 with the server's body, and from the server VM it is 403; port 8125 (closed) is 404 with `X-Sandcastle: port-closed` and a body naming `sc-port open 8125`; `X-Sandcastle-Machine: not-fw1` is 421 |
| **35-5** NIC filtering | the Machine's expanded `eth0` has `security.ipv4_filtering: "true"` and `security.mac_filtering: "true"`, the sidecar's NIC has neither; from the Machine `curl https://<server-vm>:8443/1.0` answers 200 from its own address and nothing (`000`) with `--interface` on an added unused address (`.250`) or on the sidecar's `.3` |
| **35-6** `sc host` | `sc host fw1` prints the Machine's address and `sc host --ip fw1` only that; after `sc stop fw1`, `sc host fw1` prints `address -` and `sc host --ip fw1` fails with `has no address`; after `sc start fw1` the Machine has the same DHCP address and the forwarder still reaches 8123 |
| **35-7** routing without a domain | `sc project routing default` prints `routing: machine (no project domain)`; `sc project routing default sidecar` fails with `has no project domain; claim one with sc project set-domain`; `sc project set-domain` for a name no Public DNS Zone covers fails with `no Public DNS Zone covers` |
| **35-8** proxy, **hand** | `sandcastle-admin sidecar route --listen <sidecar>:443 --http-listen <sidecar>:80` on the sidecar, with a self-signed `*.D` certificate in `/etc/sandcastle/route/certs/D/`, a hand-written Route Table (`fw1.D` and `alias-fw1.D` to 8123) and the nft ruleset of `sidecarroute.NftRuleset`: `served-version` equals the table's version; `https://fw1.D`, `https://8123-fw1.D`, `https://fw1.D:8123` (nft dnat) and `https://alias-fw1.D` verify against the certificate and reach 8123; `https://ghost.D` is 404 `sandcastle: no route for this name`; `https://8125-fw1.D` is 404 `port-closed`; `https://8123-alias-fw1.D` is 404 (port names apply to Machine names only); `http://fw1.D/x` is 308 to `https://fw1.D/x`; a name no certificate covers fails the TLS handshake; a chunked event stream on 8126 (five ticks, one a second) arrives through both hops with the first byte in under 2.5 s and all five ticks |
| **35-9** proxy, product push, **seeded** zone and **hand** certificate | with a `public_dns_zones` row whose token is a dummy: `sc project set-domain default D` claims D and prints the routing it starts on (`9a1`; `sidecar-only` unless a check refuses it), `sc project routing default sidecar` moves it to `sidecar`, a sibling Project `nicsib` whose `default` profile NIC was stripped of both filters is re-rendered by a repeat of `sc project routing default sidecar`, which prints `re-rendered the profiles of nicsib` (`9c1` to `9c3`); with that profile also stripped of `user.sandcastle.kind` (hand-built) the repeat is refused and names `incus profile device set default eth0 security.ipv4_filtering=true security.mac_filtering=true --project <prefix>-<tenant>-nicsib` (`9c4`), and after that command it is accepted and renders nothing (`9c5`). Not run live, covered by unit tests: a NIC set on one Machine is refused the same way with `incus config device set <machine> <device> …` and causes no re-render of a filtered profile; a refusal after a re-render names the re-rendered Projects in the error and in `rendered_projects`; and a refusal for a Project already on the sidecar says that it stays exposed until the NIC is filtered; the Auth App installs `sandcastle-route.service`, the nft ruleset and a Route Table that routes `fw1.D` to the Machine at port 3000 (`derived: true`) and is served (`served-version` = table version); the Machine gets `/etc/sandcastle/project-domain` and `sc-port url 8124` prints `https://8124-fw1.D`; with the self-signed certificate put back before each request (every push prunes unknown certificate directories), `https://fw1.D` reaches 3000, `8123-fw1.D` and `fw1.D:8123` reach 8123, `ghost.D` is 404, `8125-fw1.D` is 404 `port-closed`; `sc project routing default machine` and `unset-domain` return to `routing: machine (no project domain)` |

The credential-free run cannot reach the Auth App ordering the Project Certificate, the `*.D` wildcard record,
public DNS or the tailnet path. Steps 35a to 35p cover those; their run is below.

### Rerun of the scripted credentialed phases after the fixes

**Run.** 2026-12-12, 12:24 to 12:27 UTC, build `ec2fc1a0`, same install and client, run id `r12121224`
(`D` = `e2e-r12121224.moyn-dev.net`): `E2E_ZONE=moyn-dev.net E2E_CF_TOKEN_FILE=… E2E_TS_KEY_FILE=…
scripts/e2e-sidecar-ingress.sh 10 11 12`. **27 of 27 checks pass**, including the rows that failed in the run below
(35n-2 the TTL wait before a name leaves the sidecar, 11o and 11p the return to the Machine after its certificate
was read back), real Let's Encrypt staging certificates (11f), port names and URL ports over the tailnet (11g to
11j), and cleanup (12b: no record of the run left in `moyn-dev.net`; 12c: the zone registration removed). The
previous attempt, `r12121219` on `3b39182e`, failed only 11e: the served version and the wildcard record were
written in the same second and the check compared whole seconds. 11e now compares at sub-second resolution
(`1797078341.679` before `1797078342.461`).

### Run record of 35a to 35p (credentials)

**Run.** 2026-12-12, 10:13 to 11:30 UTC, build `8525660a` (`bin/linux-amd64/sandcastle` sha256 `ce80e391…`), on
the same install (`big:sc-e2e-srv`, prefix `sc2`, `--ingress none`, simulated GitHub) and client. Mostly by hand;
the core of it is now scripted as phases 10 to 12 (below). Names: `T` = `e2eside`, `P` = `p35`,
`D` = `e2e-r1212a.moyn-dev.net`, `S` = `10.91.0.3`, `m1` = `10.91.0.4` (`--port 8080`), `m2` = `10.91.0.5`.

**Setup, the product way.** `sc-adm auth-app deploy … --acme-directory <Let's Encrypt staging>` on the
existing appliance (the env file and the journal name the staging directory). The seeded `sidecar-e2e.test` row
of 35-9 was deleted from the Auth DB first: its token does not decrypt, so `sc-adm public-dns-zone list` and
`remove` fail on it (`decrypt token for public DNS zone sidecar-e2e.test: illegal base64 data`). Then
`sc-adm public-dns-zone add moyn-dev.net --token-file <file in the client VM>`. The client joined the tailnet with
`tailscale up --auth-key file:<key file> --accept-routes --accept-dns=false`; the tenant sidecar joined with
`sc login --force --tailscale-auth-key file:/root/.e2e-ts-key` (the key file placed in the sidecar, read there
by `tailscale up`), and the login's routing check passed (`route 10.91.0.0/24 is served by peer
"sc-auth-sidecar-e2e-test-e2eside"`, `probe … connected via this machine's tailnet address`). The static route of
phase 1 and the `ip e2e-client` masquerade were removed, so every check from the client used the tailnet
(`ip route get 10.91.0.4` → `dev tailscale0 table 52`, and the Incus remote moved to the sidecar's tailnet
address). `sc tailscale up` could not be used: see the defects below.

| Step | Result | Evidence |
|---|---|---|
| 35a | ✅ PASS | `eth0` of both Machines has `security.ipv4_filtering` and `security.mac_filtering` `"true"`, the sidecar NIC neither; addresses kept across `sc restart`; from `m2` with `m1`'s address added, `arping -s 10.91.0.4 S` gets 0 responses; with the MAC set to `02:00:00:00:00:01` (the address put back by hand: `systemd-networkd` drops it on a MAC change) `ping S` gets 0 of 3, with the real MAC 2 of 2 |
| 35b | ✅ PASS | forwarder `active` on `*:61080`; `machine.env` `SANDCASTLE_MACHINE=m1`, `SANDCASTLE_SIDECAR=10.91.0.3`; `ports.d` `8080` (`m1`), `3000` (`m2`), owner `dev`; from `m2` 403; from the sidecar `X-Sandcastle-Machine: m2` 421, port `abc` 400. `sc ls --json` has `defaultPort` 8080 for `m1` and `null` for `m2`, as `usage.html#default-port` says (stored only with `--port`); the row said 3000 and is corrected |
| 35c | ✅ PASS | `open 9000  https://9000-m1.D`; `list` `8080`, `9000`; `closed 9000`; `sc-port open 0` exits 2 (`0 is not a port number from 1 to 65535`); `url 9001` warns `port 9001 is closed`; `/usr/local/bin/sc-port`; `ssh dev@m1 sc-port list` works |
| 35d | ✅ PASS | `p35:m1: open ports 8080 9100 9101`, the JSON has `machine` and `openPorts`, after close `8080 9100`; `sc-port close 9100` as `dev` works; the stopped `m2`: `machine p35:m2 is stopped; start it with: sc start p35:m2`. The first try, right after `sc stop`, went through to the exec and failed with `Instance is not running` |
| 35e | ⚠️ PASS in part | without a domain `routing: machine (no project domain)` and the set fails with `claim one with sc project set-domain`; after `set-domain` it reads `machine`; `machine` to `sidecar-only` is refused naming `sc project routing p35 sidecar`; no record changed. The legacy-publication refusal was not run (no legacy publication on this tenant) |
| 35f | ✅ PASS | `routing changed from machine to sidecar`, then `already routes sidecar`. With `served-version` blocked (a directory at its path) the push failed (`the proxy reports no served Route Table version`) and `m1.D`, `m2.D` stayed at the Machines for 2 min. Unblocked: `served-version` written 10:27:30, `*.D` → `S` created 10:28:30, the two Machine records deleted 10:28:32. The unit listens on `S:443` and `S:80`, `table.json` lists `m1.D` 8080 and `m2.D` 3000, `certs/D/` holds the staging certificate (`CN=(STAGING) Artificial Amaranth YE1`, SAN `*.D`, `D`); no `*.m1.D` record (the name resolves through `*.D`); the Machines keep `tls/D/` |
| 35g | ⚠️ PASS in part | `Opened port 9100 on machine p35:m1`; the table and served version changed within 7 s, `admin-m1.D` → 9100; no record changed; a table edited by hand was replaced by the next pass. The recreated `m2` got the same address, so no address change could be seen. The websocket was not run |
| 35h | ✅ PASS | from the client over the tailnet: `m1.D` 200 from the 8080 server, `admin-m1.D` and `9100-m1.D` 200 from the `[::1]:9100` server, `8080-m2.D` 404 `x-sandcastle: port-closed`; the service sees `Host: m1.D`, `X-Forwarded-Proto: https`, `X-Forwarded-For: 100.65.44.124, 10.91.0.3` (the client's tailnet address first, the forwarder adds the sidecar), no `X-Sandcastle-*`; an event stream: first byte 0.045 s, 5 ticks in 5.05 s; `sc hostname add p35:m2 8123-m2.D` is refused (`an alias may not look like a port name`) |
| 35i | ✅ PASS | `m1.D:9100` 200 from 9100, `:443` 200, `:40000` does not connect; the rule is `ip daddr S tcp dport 1024-32767 tcp dport != 9443 dnat to S:443`; `dig @S m1.p35.e2eside` answers; the signer on `S:9443` answers its own 404 |
| 35j | ✅ PASS | `5432-m1.D` 404 with `x-sandcastle: port-closed` and `sc-port open 5432`; `ghost.D` 404 `sandcastle: no route for this name` without the header; `admin.m1.D` resolves to `S` and fails the handshake (alert 80); `http://m1.D/x` 308 to `https://m1.D/x` |
| 35k | ✅ PASS | `m1`/`m2` addresses swapped in `table.json`: `https://m1.D/` 421 `This request is for another Machine.`; the next pass (10:33:34) rewrote the table and `m1.D` answered 200 again |
| 35l | ✅ PASS | every form prints `machine p35:m1 (running)`, the address, `connect`, the `ssh` line with `HostKeyAlias m1.p35.e2eside` and the `https` lines; the URL form adds `url … -> port 9100`; `--ip` prints `10.91.0.4`; `--ports` adds `ports 8080 8126 9100`; `sc host p35:add` describes the Machine `add`; stopped `m2`: `address -`, `--ip` fails `has no address`. Every `https` line shows the default port, also `admin-m1.D` (port 9100), the known limit in `usage.html` |
| 35m | ✅ PASS | the certificates left `m1`, `m2` 2 s after the flip, in the first pass: the names already resolved to the verified sidecar since 10:28, which is the ADR-0037 rule (the row's "first pass keeps" holds only for a direct move); `https://m1.D/` 200 through the sidecar; an explicit name outside `D` (`api-r1212a.moyn-dev.net`) got its own staging certificate on the sidecar only. `sc project status --json` reads `certState` `installed`, not `issued` |
| 35n | ✅ PASS | the sidecar's table became `"routes": null` and `certs/` empty (`no name resolves to the sidecar any more`); records back at the Machines; `tls/D/cert.pem` back on `m1`; `sc fix p35:m1 --only ssh-key` writes `Host m1.p35.e2eside admin-m1.D api-… m1.D 10.91.0.4` |
| 35n-1 | ✅ PASS | `PUT …/routing` 409, `cannot move straight to machine … run sc project routing p35 sidecar first`; routing stayed `sidecar-only` |
| 35n-2 | ❌ FAIL | the order holds: certificates installed 10:39:04–05, records set 10:39:12, sidecar cleared 10:39:22 (and 10:43:47 / 10:43:54 / 10:44:04 in the second run). But `https://m1.D/` does not answer at every point: the sidecar drops the routes one pass (about 10 s) after the records moved, while the records have TTL 60, so a client still holding the `*.D` answer gets a TLS failure. Measured with `--resolve m1.D:443:S`: 200 until 10:44:04, then `000` (alert 80) from 10:44:09 |
| 35n-3 | ✅ PASS | with `m2` stopped: `m1.D` returned and `*.D` went (10:43:54) without `m2`; after `sc start` the pass logged `m2.D: no record is written yet: … does not hold certificate D yet`, installed it (10:45:23), and set the record in the next pass (10:45:28) |
| 35n-4 | ⚠️ PASS in part | text `5 names have not returned to their machine:` with `m1.D: the record stays at the sidecar: sc2-e2eside-p35/m1 does not hold certificate D yet`; `--output json` `held` with `place` `sidecar`, `reason` `certificate-not-installed` (with a file blocking `tls/D` on `m1`: `machine-unreadable`); after the records returned `held` is `null`. The row said `-o json`, which is not a flag of `sc project routing`; it now says `--output json`. After the blocker was removed the certificate went in at 10:48:30 but the records returned only at 10:53:31, the next timed pass. The `no-setup-marker` case was not run |
| 35n-5 | ❌ FAIL | on `m1`, whose forwarder an earlier pass had seen active, `systemctl disable --now sandcastle-forwarder` and the flip to `sidecar` moved `m1.D` to `S` in the first pass, with no hold and no `WARN`; `https://m1.D/` answered 502 through the sidecar. After `sc restart p35:m1` (a lifecycle event) the hold works (`WARN … the record stays at the Machine: the forwarder … is not active`, `m1.D` stays at `m1`) but `sc project routing p35` lists no held name and `--output json` has `held: null`. After `systemctl enable --now` the records moved at the next timed pass (11:03:32). The stopped-only repair was not run |
| 35n-6 | ❌ FAIL (one criterion) | the unit is `active`, `CapabilityBoundingSet=cap_net_bind_service`, `ProtectSystem=strict`, but `NoNewPrivileges=no` (see the defects); `served-version` equals the table's version; `m1.D` and `m1.D:9100` 200. After `systemctl stop` the `sandcastle-route` nft table and `served-version` are gone; the next timed pass (11:08:31) started the unit, loaded the table, and `served-version` returned. An unreadable pair in `certs/bad.example/` removed `served-version` within 2 s; the next pass pruned that directory and the proxy served again, so the journal line `the proxy reports no served Route Table version` was not logged for it (it was logged in 35f) |
| 35o | n/a | the Auth Hostname `auth.sidecar-e2e.test` is not under `moyn-dev.net`, so no zone covers it |
| 35o-1, 35o-2 | n/a | the Auth App is served over plain HTTP here (`--ingress none`), so no `__Host-` cookie and no HTTPS session |
| 35p | ✅ PASS | `sc project routing p35 machine`, `sc delete` of `m1`, `m2`, `add`, `sc project delete p35 --yes` (`released project domain`); the Cloudflare API lists no record with `r1212a` (11:15:40); the sidecar's table is empty and its last certificate (`api-r1212a…`) was cleared at 11:15:49 |

**Defects found.**

- **`sc tailscale up` targets a sidecar that does not exist.** `sc tailscale up e2eside --auth-key file:…` from the
  client fails with `run tailscale up in sc2-e2eside-default: User does not have permission for project "sc2-e2eside"`;
  with admin credentials on the server it fails with `Instance not found`. `tenant.TailscaleInstanceName` returns
  the Incus project name, while the tenant sidecar is the instance `sidecar` in `sc2-e2eside`. `sc tailscale
  status` fails the same way. `usage.html` still documents both.
The four 35n defects below are fixed on `impl/cred-fix`, each with a unit test that failed before the fix. The
fixes were **not** run with credentials: rows 35n-2, 35n-5 and 35n-6 above state what the next run must see.

- **35n-5: a forwarder seen once is never asked again.** `forwarderSeen.active` (zone_reconcile.go) is "not asked
  about again" until a lifecycle event of the Machine. A forwarder stopped after that is not noticed, the names
  move to the sidecar, and they answer 502. Repro: a Project on `sidecar`, back to `machine`; in `m1`
  `systemctl disable --now sandcastle-forwarder`; `sc project routing P sidecar`; `m1.D` goes to `S` at once.
- **35n-5: forwarder holds are not in the routing status.** With the hold active (`WARN … the record stays at the
  Machine`) `sc project routing P` prints no held line and the JSON has no `held`.
- **35n-2: cached answers lose the sidecar too early.** The sidecar clears its routes and certificates one pass
  after the records moved, which is shorter than the record TTL (60 s).
- **35n-6: `NoNewPrivileges=yes` does not hold in the sidecar container.** The LXC generator's
  `/run/systemd/system/service.d/zzz-lxc-service.conf` sets `NoNewPrivileges=no` (and `ProtectProc`,
  `ProtectControlGroups`, `ProtectKernelTunables` back) for every service, after the unit's own setting.

**Script.** Phases 10 to 12 of `scripts/e2e-sidecar-ingress.sh` run the core of this record and run only when
named: `E2E_ZONE=moyn-dev.net E2E_CF_TOKEN_FILE=/root/.e2e-cf-token scripts/e2e-sidecar-ingress.sh 10 11 12`,
with `E2E_TS_KEY_FILE` (a key file in the client VM) to join the tailnet. Phase 10 checks the staging directory
(redeploying when it is not set), deletes the seeded row of 35-9, registers the zone, joins the tailnet and
removes the static route and masquerade of phase 1. Phase 11 claims `D` for a throwaway project, flips to
`sidecar` and checks that the served version came before `*.D`, the staging certificate on the sidecar, `m1.D`,
`9100-m1.D`, `m1.D:9100`, a closed port and an unknown name over the tailnet, `sidecar-only`, the refused move to
`machine` and the way back with the certificate installed before the records returned. Phase 12 deletes the
project, checks the zone for records of the run through the Cloudflare API and removes the zone (keep it with
`E2E_ZONE_KEEP=1`). Running phase 1 again restores the static route. Run on 2026-12-12 on `8525660a` (run id
`r12121116`): 25 PASS, 0 FAIL, 0 SKIP; the served version was written at 11:17:16 and `*.D` created at 11:17:17, the
certificate went back on `m1` at 11:17:39 and the records at 11:17:49.

**Left after the run.** No record of either run in `moyn-dev.net` (the Cloudflare API and the zone's name servers
answer NXDOMAIN), no zone registration, the tenant sidecar and the client logged out of the tailnet, the token
and key files deleted from the VMs. The tailnet devices `sc-auth-sidecar-e2e-test-e2eside` and
`sc-e2e-cli-p35` stay listed in the admin console until someone deletes them: the auth key cannot. The staging
certificates stay in Let's Encrypt's staging log. The client is back on the static route and its Incus remote on
`sc-e2e-srv:8443` (`sc login --force --skip-setup`), so the credential-free run works as before.

---

## The Kitchen: Phases 8f and 17 to 32

The Kitchen (PRD #252) is proven by these phases. `scripts/kitchen-e2e.sh run` runs them in a
throwaway VM, in this order; `scripts/kitchen-e2e.sh list` prints the step ids. A step that needs
a credential the runner does not have prints `SKIP` with the reason.

| Phase | What | Issue | Runner step ids | Needs credentials |
|---|---|---|---|---|
| setup | the VM, the install, two people, a Shared Tenant | #252 | `s1` to `s5` | no |
| 17 | what the Kitchen needs from `sc` | #254 | `17a` to `17f` | no |
| 18 | `sc-adm kitchen deploy` | #256 | `18a` to `18q` | no, except `18h` and parts of `18n` and `18q` (a Cloudflare token and a Public DNS Zone) and the second half of `18k` (a GitHub release with the Kitchen's asset) |
| 8f | the Box image | #255 | `8f-build`, `8f-try`, `8f-promote` | no |
| 19 | launch a Box for an issue | #258 | `web-edge`, `launch-a` to `launch-g`; against the mock GitHub `mock-up`, `mock-deploy`, `mock-signin`, `mock-app`, `mock-launch`, `mock-box`, `mock-push`, `mock-renew`, `mock-renew-access`, `mock-access`, `mock-codex` | no, except `launch-g` (19g, 19h: a real GitHub App and a browser) |
| 20 | the Box list, jobs and launch log | #261, #413, #421, #423, #428 | `pages-a`, `pages-b`, `pages-f`, `pages-h`, `mock-pair` | no |
| 21 | pull request and repository targets, pasted links | #259 | `targets-a`, `targets-c`, `targets-f`, `mock-pull`, `mock-repo` | no |
| 22 | repository secrets | #264, #325 | `secrets-1`, `secrets-3`, `secrets-4`, `secrets-6`, `secrets-8`, `secrets-9`, `secrets-7` | no |
| 23 | a terminal in the browser | #262, #296, #324 | `terminal-a` to `terminal-i` | no |
| 24 | read a Box's agent sessions live | #263 | `sessions-a`, `sessions-b`, `sessions-e`, `sessions-f` | no |
| 25 | delete a Box and keep its archive | #265 | `delete-b`, `delete-c`, `delete-d`, `delete-e`, `delete-h`, `delete-j`, `delete-i` | no |
| 26 | Cleanup of idle Boxes, and Kitchen admins | #266 | `cleanup-a`, `cleanup-c` to `cleanup-i`, `cleanup-f2` | no |
| 27 | a Box has its own HTTPS hostname | #260 | `mock-nohost` (27a), `mock-hosts` (27b to 27g, skipped); `scripts/e2e-kitchen-hostnames.sh` | 27a no; 27b to 27g yes: `SANDCASTLE_E2E=1`, `SANDCASTLE_E2E_CLOUDFLARE_TOKEN`, `SANDCASTLE_E2E_PUBLIC_DNS_ZONE` |
| 28 | `sc connect <target>` from a terminal | #268 | `ct-a`, `ct-c`, `ct-e`, `ct-l`, `ct-i`, `ct-h` | no |
| 29 | a summary of each deleted Box in the brain | #267 | `mock-brain`, `mock-brain2` | no (the mock is the model and the brain) |
| 30 | the Kitchen's own GitHub App | #277 | `app-a`, `app-c`, `app-e`, `app-f`, `app-h`, `app-j` | no (the mock creates the App) |
| 31 | the Box list carries the terminal, stop, delete and archives | #261 with #262, #265 | none of its own; `delete-e` reads the Deleted view | no |
| 32 | what the slices share after integration | #252 | none; the Kitchen's feature tests | no |
| 33 | `sc` commands for the web pages | #302 | `cli-list-*`, `cli-pair-*`, `cli-sess-*`, `cli-arch-*`, `cli-job-*`, `cli-secret-*`, `cli-status-*`, `cli-token-*` (#314), `cli-cleanup-*`, `cli-life-*`, `cli-jot-a` (#388) | no |
| 34 | sibling repositories for a Box | none yet | `siblings-a` (written, not yet run) | no |
| 37 | Repository secrets from 1Password | #379 | none yet (by hand, not yet run) | yes: `SANDCASTLE_E2E_1PASSWORD_TOKEN` and `SANDCASTLE_E2E_1PASSWORD_VAULT`; without both the phase is skipped |
| 39 | Personal jot access on Boxes | #388 | manual, no live run recorded | two test jot identities for the live check |
| 40 | agent plugins in every Box | #390 | `40a`, `40c-config`, `40d`, `40g` (written, not yet run); `40b`, `40e` skipped | no; the Box reaches the real GitHub for the plugins' releases |
| 42 | Repository images | #395 | none yet (by hand; the commands measured on the local Kitchen E2E) | no; a Kitchen with a GitHub App (the mock's will do) |
| 43 | Boxes act as their launcher on GitHub (`--box-token launcher`) | #409 | none yet (by hand, not yet run) | no, except 43h (a real GitHub App installed on two owners) |
| 44 | an infra Box deploys to a second install | #429 | none yet (by hand, not yet run) | a second install whose Incus trusts a test client certificate; simulated GitHub |
| 46 | a Box asks for a grant on GitHub (`[[github.grants]]`) | #435 | none yet (by hand, not yet run) | no for 46a to 46f (simulated GitHub or kitchen-mock); 46g needs a real GitHub App with Workflows: Read and write |
| 48 | admission by network, any repository a person can read (`--admission network`) | #407 | none yet (by hand, not yet run) | no; simulated GitHub |

### Results of the Kitchen phases

A phase or step counts as run only with a record: a run, a date and a commit.
Three kinds of record exist.

- **The VM runner.** The last complete run is `20261205-175344` on
  2026-12-05, built from `6f72170` with the runner at `c3a70a8`: 100 ok,
  1 recorded (`18p`), 0 FAIL and 4 SKIP of 105 steps. Its `results.md` is in
  `logs/kitchen-e2e/20261205-175344/` of the checkout that ran it, which is
  not committed. Pull request #297 has the counts, the skips and the partial
  steps in the comment "End-to-end run on 6f72170". The runner said `ok` to
  steps that ran only in part: `18k` (no `sc-adm update --yes`), `18n` and
  `18q` (no published tunnel), `pages-a` (it accepts a job that ends
  `failed`), `pages-f`, `pages-h` (no Kitchen without `--herdr-links`),
  `mock-brain2` (no third try), `ct-h` (no user without Tenant Access) and
  the `last_used_at` part of `ct-l`. No complete run used a later commit.
  The Phase 33 steps came later and have never run.
- **gutemine.** A real install on host de01, prefix `gutemine`, Shared Tenant
  `moyn`, with the Kitchen at `https://gutemine-kitchen.moyn.dev` and its own
  GitHub App. It was run by hand on 2026-12-06 and 2026-12-07. The Kitchen
  was deployed again as fixes merged: `6f72170` (2026-12-06 13:56 UTC),
  `b867a69` (14:54), `efbd4eb` (17:03), `6d70129` (19:13) and `e0a0440`
  (2026-12-07 11:44). The records are the operator's change log, the deploy
  output, the Kitchen's job and archive records read back with `sc` on
  2026-12-07, and a read-only run on 2026-12-07 from 13:29 to 13:45 UTC with
  `sc` built at `e0a0440`. A step done by hand names the criteria that were
  observed. The others were not checked.
- **Not run.** Neither of the two.

| Phase | VM runner, `6f72170`, 2026-12-05 | gutemine, by hand | Not run |
|---|---|---|---|
| 8f | `8f-build`, `8f-try`, `8f-promote` ok | 2026-12-06: the build in `/gutemine/moyn/boxes` printed `== 5. remove: done`, and `kitchen-box-20261206-135603` was promoted to `kitchen-box-latest`. Every Box below started from it. `box.sh tools` and the second promote not checked | on an arm64 host |
| 17 | `17a` to `17f` ok | 2026-12-06: `sc create try1 --nesting --kvm`, deleted after. 17a's output not checked | 17b to 17f on an install |
| 18 | `18a` to `18g`, `18i`, `18j`, `18m`, `18o` ok. `18k`, `18n`, `18q` in part. `18p` recorded. `18h` SKIP | 18a: the deploy printed the Kitchen, the Launch Project, the restricted credential and `Health` (2026-12-06). 18h: `Published: https://gutemine-kitchen.moyn.dev (Machine Tunnel)`, and `/healthz` answered from outside on 2026-12-07. `sc tunnel list` and a deploy that prints `Nothing changed.` not checked. 18g: a changed setting rewrote `/etc/kitchen/env` and restarted the units | 18k's `sc-adm update --yes`, 18n and 18q with a published tunnel, 18o2. 2026-12-16: gutemine moved to the tailnet by hand (`sc tunnel unpublish`, then `sc hostname add services:kitchen gutemine-kitchen.moyn.dev --port 8080`). Checked: the name resolves to the sidecar's 10.131.1.3, Let's Encrypt certificate, `/healthz` and the sign-in redirect over the tailnet, a Box reaches `/healthz` and `/api/github-token`, and the Cloudflare edge answers 403. The deploy's own 18h path was not run on gutemine |
| 19 | `web-edge`, `launch-a` to `launch-f`, `mock-up`, `mock-deploy`, `mock-signin`, `mock-launch`, `mock-box`, `mock-push`, `mock-renew`, `mock-access` ok. `launch-g` and `mock-codex` SKIP | 2026-12-06: three launches of the repository target `moyn-dev/sandcastle-incus` (jobs 1, 4 and 6), each `done` in 58 s with the five phases `machine`, `files`, `secrets`, `box` and `pairing` | 19g and 19h: an issue target against real GitHub |
| 20 | `pages-b`, `mock-pair` ok. `pages-a`, `pages-f`, `pages-h` in part | 20h: `/herdr-add` answered `200` with `content-disposition: attachment; filename="herdr-add"` (2026-12-07). A Box was added to Herdr with `hc machine add --via 'sc connect …'` (2026-12-06). The jobs and the launch log read with `sc`, not on the pages | 20c to 20e with a second person |
| 21 | `targets-a`, `targets-c`, `targets-f`, `mock-pull`, `mock-repo` ok | 21g in part: the repository launches of Phase 19. The clone's branch and the thread list not checked | 21a to 21f: pull request and issue targets, pasted links |
| 22 | `secrets-1`, `secrets-3`, `secrets-4`, `secrets-6`, `secrets-7` ok | none | all on an install |
| 23 | `terminal-a` to `terminal-h` ok | none recorded | all on an install |
| 24 | `sessions-a`, `sessions-b`, `sessions-e`, `sessions-f` ok | none | all on an install |
| 25 | `delete-b`, `delete-c`, `delete-d`, `delete-e`, `delete-h`, `delete-j`, `delete-i` ok | 25b: stop job 7 `done`. 25d: delete jobs 3, 5 and 8 `done`, job 8 with `machine`, `pack`, `fetch`, `verify`, `keep` and `delete` all `done`. 25e in part: archives 1 to 3 listed, and a session of archive 2 read with `sc` (2026-12-07). Pages not checked | 25c, 25f to 25j on an install |
| 26 | `cleanup-a`, `cleanup-c` to `cleanup-i`, `cleanup-f2` ok | 26h in part: mode `report`, and the scheduler started run 1 in `report` with `"by":null` and no notes at 2026-12-06 15:00 UTC | act mode (26d to 26g), 26b with a non-admin |
| 27 | `mock-nohost` (27a) ok. `mock-hosts` (27b to 27g) SKIP | 2026-12-06 14:15 UTC. 27b: the deploy with `--launch-domain boxes.gutemine.moyn.dev` named `project domain boxes.gutemine.moyn.dev` under `Changed:` and printed `Box hostnames:`. 27d: the Box's name resolved to its private address. 27e: a valid Let's Encrypt certificate, a production one, not staging. 27f in part: the router answered `204` and T3 `200`; the job page's links not checked | 27c, 27g |
| 28 | `ct-a`, `ct-c`, `ct-e`, `ct-i` ok. `ct-h` and `ct-l` in part | none. `sc box launch` shares the launch code of `sc connect <target>` | all on an install |
| 29 | `mock-brain` ok. `mock-brain2` in part | 2026-12-06: deployed with a brain and a summary model. 29f in part: after the slug fix (`efbd4eb`) a second Box of the same name and day got the page `…-2026-12-06-2`. The page's content and the archive's `brain` field not checked | 29a to 29e on an install |
| 30 | `app-a`, `app-c`, `app-e`, `app-f`, `app-h`, `app-j` ok | 30a in part: the deploy printed `GitHub App: not set up yet` and a one-time link (2026-12-06). The App `moyn-gutemine` was created through it at 14:05 UTC. 30f in part: `sc kitchen status` was signed in as `thieso2`, a Kitchen admin. 30g through `sc`, not the page: `sc kitchen github-app --json` had `"sign_in":"stored"`, one installation on `moyn-dev` and `"missing":[]` (2026-12-07) | 30b to 30e, 30h to 30j on an install |
| 31 | `delete-e` reads the Deleted view, ok | `sc box list --deleted` listed archives 1 to 3 (the API, not the page) | 31a on the page, 31b |
| 32 | no step. The Kitchen's feature tests | none | 32a to 32g as steps |
| 33 | none: the steps came after the run | see the status table under Phase 33 | every `cli-*` step on the runner, and every step that needs a second person or a browser |
| 37 | none: the phase came after the run | none | all |


---

## Phase 17 — What the Kitchen needs from `sc` (#254) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ gutemine by hand, in part (17a only, 2026-12-06)

The Kitchen drives Sandcastle only through `sc`. This phase checks the three
things it relies on: host access set by the create call, named state and
address in `sc ls --json`, and a clean stdout from `sc connect -q … -- <cmd>`.
Run on the enrolled client of a `--simulate-github-token` install, in project
`default`, on an Incus host with `/dev/kvm`. Unit coverage:
`go test ./internal/incusx -run 'HostAccess|FirstStart|DidNotCreate|FailedRemoval'` and
`go test ./internal/cli -run 'HostAccess|ListJSONNames|ConnectQuiet|KitchenFlags'`.

| Step | PASS criteria |
|---|---|
| **17a** host access at creation | `sc create k1 --nesting --kvm --vsock` prints a `Host access: security.nesting, /dev/kvm, …` line and the machine reaches `running` with no stop and start (`sc incus info k1` shows one start in its log). `sc incus config get k1 security.nesting` prints `true`. `sc incus config device show k1` has `kvm` (`unix-char`, `source: /dev/kvm`, `mode: "0666"`) and `vsock`, `vhost-vsock`, `vhost-net` (`unix-char`, `required: "false"`). Inside, `/dev/kvm` is the character device 10:232 and root opens it; its mode there is what the image's udev rules make of it (Debian 13: `crw-rw---- root kvm`, whatever mode Incus gave the device, which is why `box.sh` puts the login user in the group `kvm`). `sudo apt-get install -y incus`, an `incus admin init --preseed` that names the bridge's address (as `scripts/kitchen-setup.sh` does; `--auto` finds no free subnet inside a Machine) and `sudo incus launch images:alpine/edge inner </dev/null` start a nested container. On Debian 13 first set root's line in `/etc/subuid` and `/etc/subgid` to `root:1000000:65536` and restart Incus: the package gives root the ids 1000000 to 1001000000, the same range the host's Incus gave the Machine, so a nested container asks for ids past its end and fails with `newuidmap: write to uid_map failed` |
| **17b** opt-in and refusals | `sc create k2` (no flags) has no `security.nesting` and none of the four devices, and its output has no `Host access:` line. `sc create k3 --vm --kvm` fails naming `--vm` before anything is created (`sc ls --json` has no `k3`, no `k3-scratch` volume). `sc create k4 --kvm --dry-run --json` prints `"kvm": true` and creates nothing |
| **17c** named list fields | Two JSON shapes carry the names. The project listing, `sc ls --json` with no argument, has `machines[]` where `k1` has `"state": "running"`, `"running": true` and a non-empty `"privateIP"`. The path listing, `sc ls --json .`, has `listings[0].entries[]` where `k1` has `"state": "running"` and `"privateIP"` equal to `fields[3]`, and `fields` still has six entries in the order `MACHINE TYPE STATE IP CREATED RENDERED`. After `sc stop k2`, the project listing shows `k2` with `"state": "stopped"`, no `running` key and `"privateIP": ""`, and the path listing shows it with `"state": "stopped"` and no `privateIP`. `sc ls --json 'default:k*'` carries `state` the same way as the project listing |
| **17d** clean stdout | with `k2` stopped, `sc c -q --yes k2 -- 'printf "%s\n" "$HOME"' 2>/dev/null` prints exactly one line, the home directory, while stderr has `Machine … started.` Without `-q` (stop `k2` again) the same command prints the `started.` line on stdout before the home, as before. `sc incus exec k1 -- head -c 50000000 /dev/zero \| wc -c` prints `50000000` (the #250 fix) |
| **17e** missing `/dev/kvm` | Needs a second Incus host without `/dev/kvm`, or one where `/dev/kvm` is absent (a nested host without KVM passthrough); skip and say so when there is none. There, `sc create k5 --kvm` fails with Incus's `The required device path doesn't exist` and a last line `The machine k5 did not start and was removed, with the scratch volume k5-scratch this create made.` `sc ls --json` has no `k5`, and `sc incus storage volume list <pool>` has no `k5-scratch`. `sc create k5` then succeeds, without `machine already exists`. A failed first start without the flags is not cleaned up: that create still starts the machine in its one create call, as before #254 |
| **17f** cleanup | `sc delete k1 --yes`, then the same for `k2` and `k5` (`sc delete` takes one machine), removes the machines and their scratch volumes |

## Phase 18 — The Kitchen: `sc-adm kitchen deploy` (#256, `kitchen/docs/adr/0001-rust-on-laravel-rust-driving-sc.md`) ✅ runner PASS 2026-12-05 on `6f72170`, 18h skipped, 18k, 18n and 18q in part; ⚠️ gutemine by hand, in part (18h, 2026-12-06)

`sc-adm kitchen deploy` puts the Kitchen on a Machine in a services project of a
Shared Tenant, gives it a certificate restricted to the Launch Project, and
serves its hostname on the tailnet through the tenant sidecar; `--publish`
puts it on the public internet through a Machine Tunnel instead. This phase uses the simulated GitHub
token and a locally built Kitchen binary, so it needs no GitHub App. Unit
coverage: `go test ./internal/incusx -run 'Kitchen|ScopedCertificate'` (deploy,
an interrupted deploy, one Kitchen per tenant, destroy and its reruns, the
record against a Machine's own stamp, a member grant against the Kitchen's
certificate, the extra settings kept, replaced and removed across
deploys and updates),
`go test ./internal/cli -run 'Kitchen|UpdateTargets'` and
`go test ./internal/update -run Kitchen`.

Setup. Phase 13 has run, so a Shared Tenant exists (below: `kt`, prefix `sc2`),
and the operator is one of its members and has run `sc login`. The tenant was
created with `--member` only, so it has no SSH key of its own: 18n depends on
that. Build the
Kitchen for the host's architecture with `mise run kitchen:build`; the binary
is `bin/kitchen`.
On a Mac, also pass `--sc-binary bin/linux-<arch>/sandcastle`.

```bash
sc-adm kitchen deploy --tenant kt --hostname kitchen.$ZONE \
  --launch-project boxes --github-org acme --admins $GITHUB_LOGIN \
  --simulate-github-token "$KITCHEN_SIM_TOKEN" \
  --kitchen-binary bin/kitchen --no-publish
```

| Step | PASS criteria |
|---|---|
| **18a** deploy, unpublished | the command above exits 0 and prints `Kitchen: machine kitchen in project services of tenant kt (Incus project sc2-kt-services)`, `Launch Project: …/kt/boxes (Incus project sc2-kt-boxes)`, `Credential: certificate <12 hex>, restricted to sc2-kt-boxes`, `Health: ok`-style body of `/healthz`, `Not reachable by name. Run this command again without --no-publish …` and a `Changed:` line. stderr carries `WARNING: simulated GitHub mode ENABLED for the Kitchen at kitchen.$ZONE. … DO NOT run this in production.` `incus project list` shows `sc2-kt-services` and `sc2-kt-boxes`. Neither the token nor a client secret appears in stdout or stderr. `incus project get sc2-kt user.sandcastle.v2.kitchen` prints a JSON record with `"project":"services"`, `"machine":"kitchen"`, the hostname, a `fingerprint` and an `sshKey`; `incus project get sc2-kt user.sandcastle.v2.sshkey` is as empty as before the deploy |
| **18b** `/healthz` | `incus exec --project sc2-kt-services kitchen -- curl -s -o /dev/null -w '%{http_code}' -H "Host: kitchen.$ZONE" http://127.0.0.1:8080/healthz` prints `200`; the same request without the `Host` header prints `400` (production trusted hosts). If the image has no `curl`, `sc-adm kitchen status` reports `Health:` with the body instead |
| **18c** units | `incus exec --project sc2-kt-services kitchen -- systemctl is-active kitchen-web kitchen-queue kitchen-bake kitchen-scheduler.timer` prints `active` four times, and `systemctl show -p ExecStart --value kitchen-bake` names `queue:work --queue=bakes` (bakes of Repository images have their own worker, so a Launch never waits behind one, #395); `stat -c '%a %U:%G' /etc/kitchen/env /etc/kitchen/app.key` prints `600 root:root` twice and `stat -c '%a %U' /var/lib/kitchen/.config/sandcastle/incus/client.key` prints `600 kitchen`; `journalctl -u kitchen-web` shows no secret |
| **18d** deploy twice | the same command a second time exits 0 and ends with `Nothing changed.`; `sha256sum /etc/kitchen/app.key /etc/kitchen/env` in the Machine and the certificate fingerprint on the `Credential:` line are the same as after 18a; `systemctl show -p ActiveEnterTimestamp kitchen-web` is unchanged (no restart), although the run did `kitchen migrate --force` and `kitchen secrets:leftovers` (#338) again, and its output has no `Repository secrets` line because no secret is left over; `/etc/kitchen/restart-pending` does not exist |
| **18e** credential scope, allowed | `incus exec --project sc2-kt-services kitchen -- sudo -u kitchen -H sc list` exits 0 and lists the Launch Project (empty at first); `sudo -u kitchen -H sc create probe` creates a Machine in `sc2-kt-boxes`; `sudo -u kitchen -H sc connect probe -- true` exits 0 (the Kitchen's SSH key is on the Machine); `sudo -u kitchen -H sc delete probe --yes` removes it |
| **18f** credential scope, refused | `sudo -u kitchen -H sc ls 'services:*'` and `sudo -u kitchen -H sc create services:intruder` both fail with `project services not found in tenant kt` and create nothing (`sc` has no `--project` flag; the Kitchen's credential does not see the services project at all); `incus config trust list --format json` on the host shows the entry `kitchen-sc2-kt` with `restricted: true` and `projects: ["sc2-kt-boxes"]` only; `sc-adm kitchen status` prints `Credential: restricted to sc2-kt-boxes` |
| **18g** a setting changes | the deploy with `--admins $GITHUB_LOGIN,other` exits 0, the last line is exactly `Changed: /etc/kitchen/env, restart of the units`, `ActiveEnterTimestamp` of `kitchen-web` is new, the app key and the certificate are the same, `/healthz` answers |
| **18g2** extra settings are kept (#622) | write `kitchen.env` with `KITCHEN_PROXY_URL=http://proxy.example.com` and `KITCHEN_PROXY_API_KEY=k-622`, and deploy with `--env-file kitchen.env`: the output has `Extra settings set by --env-file: KITCHEN_PROXY_URL, KITCHEN_PROXY_API_KEY`. Deploy again **without** `--env-file`: it ends with `Nothing changed.`, prints `Extra settings kept: KITCHEN_PROXY_URL, KITCHEN_PROXY_API_KEY`, and `sha256sum /etc/kitchen/env` is the same as before. Deploy with a file holding only `KITCHEN_PROXY_URL=http://proxy2.example.com`: `grep KITCHEN_PROXY /etc/kitchen/env` shows the new URL and the same key, in the same order. Neither value appears in stdout or stderr of any of these runs, nor in `--output json` (`extraEnv` holds names only). `sc-adm update --yes` (18k) leaves `sha256sum /etc/kitchen/env` unchanged |
| **18g3** an extra setting removed on purpose (#622) | the deploy with `--unset-env KITCHEN_PROXY_API_KEY` prints `Extra settings removed by --unset-env: KITCHEN_PROXY_API_KEY` and `Extra settings kept: KITCHEN_PROXY_URL`; `/etc/kitchen/env` has no `KITCHEN_PROXY_API_KEY` line, and the URL line is in place. The same command again prints no `removed` line and ends with `Nothing changed.`. `--unset-env KITCHEN_ADMINS` is refused with `--unset-env KITCHEN_ADMINS is written by the deploy itself; use its flag`, and `--env-file` holding `KITCHEN_PROXY_URL=…` with `--unset-env KITCHEN_PROXY_URL` is refused with `is both set by --env-file and removed by --unset-env`; both before anything is deployed. `--unset-env 'KITCHEN_X=v-622'` is refused with `--unset-env number 1 is not a setting name`, and `v-622` appears nowhere in the output. Remove the URL too (`--unset-env KITCHEN_PROXY_URL`) to leave the Kitchen as 18g left it |
| **18g4** a hand-edited line the deploy cannot read (#622) | append to `/etc/kitchen/env` on the Machine the three lines `KITCHEN_CERT="a`, `FRAG=p-622` and `b"` (one value over several lines). The deploy exits non-zero with `line <n> of /etc/kitchen/env is not a single-line NAME=value`, where `<n>` is the line of `KITCHEN_CERT`; neither `FRAG` nor `p-622` appears in stdout or stderr, and `sha256sum /etc/kitchen/env` and `incus project get sc2-kt user.sandcastle.v2.kitchen` are unchanged, also when the run names a new `--hostname`. `sc-adm kitchen status` still exits 0. A line `KITCHEN_NOTE='hand written'` instead is kept: after the deploy `grep KITCHEN_NOTE /etc/kitchen/env` prints it exactly as written, and the output names it under `Extra settings kept:`. Remove the lines (by hand, or `--unset-env KITCHEN_NOTE`). A line `KITCHEN_PROXY_URL<U+00A0>=x` (a non-breaking space before `=`), or one with a byte that is not UTF-8, is refused the same way by its number; remove it. A `kitchen.env` whose second line is a pasted token such as `c2stZTJlLTYyMg==` is refused with `line 2` and the token, or any part of it, appears nowhere in the output. The same holds for a padded Base32 token such as `KRSXG5BNGYZDE===` on a line of its own, and for a `kitchen.env` line `KITCHEN_PROXY_API_KEY=e2e-622-marker<U+FDD0>` (a noncharacter): each is refused with `line 2`, and neither the token nor `e2e-622-marker` appears in the output or anywhere in the Machine's journal since the deploy started (`journalctl -b --since "<deploy start>"` piped to `grep -c e2e-622-marker` prints `0`; migrations run in an unnamed transient unit, so filter by time, not by unit, and search for the marker because systemd rewrites the noncharacter before it logs). A kept line `KITCHEN_E2E_PAD="=="` refuses the deploy by its line number until a deploy with `--unset-env KITCHEN_E2E_PAD` removes it. A line `KITCHEN_NOTE==literal` is kept as `KITCHEN_NOTE="=literal"`. With `/etc/kitchen/env` converted to CRLF and `KITCHEN_ADMISSION="network"` in it, `sc-adm kitchen status` prints `Admission: network` and `sc-adm kitchen admission organization` reports the change from `network`; convert the file back to LF afterwards |
| **18h** tailnet (default) | with a Public DNS Zone covering `kitchen.$ZONE`, a Project Domain on `services` with sidecar routing, and the operator logged in, the deploy without flags prints `Reachable on the tailnet: https://kitchen.$ZONE` and `Changed: … tailnet hostname kitchen.$ZONE, open port 8080`; `sc hostname list services:kitchen` shows the name `explicit` with port `8080`; `sc port list services:kitchen` lists `8080`; `dig +short kitchen.$ZONE @1.1.1.1` is the sidecar's private address; on the tailnet `curl -s https://kitchen.$ZONE/healthz` answers and `/auth/github/redirect` redirects to an `https://kitchen.$ZONE/auth/github/callback`; a Box of the Launch Project reaches `/healthz` by the name; off the tailnet the name does not answer; no Machine Tunnel is provisioned; a further deploy prints `Nothing changed.`. With `services` on `machine` routing or without a Project Domain the deploy exits non-zero after `/healthz` and names `sc project set-domain services` |
| **18h2** `--publish` | the deploy with `--publish` prints `Published on the public internet: https://kitchen.$ZONE (Machine Tunnel)`; `curl -s https://kitchen.$ZONE/healthz` answers from outside; `sc tunnel list` shows the hostname on `services:kitchen` port `8080`; a further deploy with `--publish` prints `Nothing changed.`; a further deploy **without** `--publish` keeps the tunnel and prints `sc tunnel unpublish services:kitchen --hostname kitchen.$ZONE`; after that unpublish and the DNS record's removal, a deploy without flags claims the tailnet name (18h). `--publish --no-publish` is refused before anything is deployed |
| **18i** without a login | on an operator box with no `sc login`, the deploy without `--no-publish` deploys, then exits non-zero with `the Kitchen is deployed and answers /healthz, but https://kitchen.$ZONE does not reach it: …` and names `--no-publish` |
| **18j** status | `sc-adm kitchen status` prints the Machine, `running`, the version, the hostname, the Launch Project, `GitHub: SIMULATED. … DO NOT run this in production.` (this phase deploys with the simulate token), the three units, `Health:`, `Machine Tunnel:` and `Credential:` |
| **18k** update | `sc-adm update --check` lists a `kitchen` row; with a release that carries `kitchen-linux-<arch>.tar.gz`, `sc-adm update --yes` replaces `/usr/local/bin/kitchen` and `/usr/local/bin/sandcastle`, runs `kitchen migrate --force` and `kitchen secrets:leftovers` (#338; with `--verbose` the log has `list the repository secrets from before GitHub's repository id`; the output has no `Repository secrets` line because none is left over, and the update places none), writes `kitchen-bake.service` when a Kitchen deployed before it lacks it, restarts `kitchen-web`, `kitchen-queue` and `kitchen-bake` (new `ActiveEnterTimestamp` on each), and `/healthz` answers. With a release that has no Kitchen asset the run prints `FAIL kitchen …`, exits non-zero, updates the other components and leaves the Kitchen serving its old binary |
| **18l** an install without a Kitchen | on an install where no Kitchen is deployed, `sc-adm update --check` and `sc-adm update --yes` print what they printed before this phase existed: no `kitchen` row, no download of the Kitchen asset |
| **18m** an interrupted deploy | `incus exec --project sc2-kt-services kitchen -- touch /etc/kitchen/restart-pending` puts the Machine in the state a deploy leaves when it dies after writing a file and before the restart. The deploy command then exits 0 with `Changed: restart of the units`, `ActiveEnterTimestamp` of `kitchen-web` is new and the mark is gone. One more deploy ends with `Nothing changed.` |
| **18n** one Kitchen per tenant | the deploy with `--machine kitchen2`, and the deploy with `--project tools`, both exit non-zero, name `machine kitchen in project services` and `sc-adm kitchen destroy --tenant kt`, and create nothing (`incus list --project sc2-kt-services` still shows one Machine, no project `sc2-kt-tools`). With the tunnel of 18h published, the deploy with `--hostname cook.$ZONE` exits non-zero and names `sc tunnel unpublish services:kitchen --hostname kitchen.$ZONE` |
| **18o** a Machine that calls itself a Kitchen | as a member of `kt`: `sc create fake` in the default project, then `sc incus config set fake user.sandcastle.kind kitchen`. `sc-adm update --check` still lists one `kitchen` row, `sc2-kt-services/kitchen`; `sc-adm kitchen status` shows one Kitchen; `sc-adm kitchen destroy` on a terminal (answer no) asks `Delete the Kitchen sc2-kt-services/kitchen with its database?` and prints `delete canceled`; without a terminal it prints `refusing to destroy the Kitchen without --yes`. As that member, `sc incus project set sc2-kt user.sandcastle.v2.kitchen '{}'` is refused by Incus, and the record is unchanged. `sc delete fake --yes` |
| **18o2** a Kitchen record that cannot be read (optional, restores the record) | save the record: `incus project get sc2-kt user.sandcastle.v2.kitchen`. Set it to `{`: `incus project set sc2-kt user.sandcastle.v2.kitchen '{'`. `sc-adm update --check` exits 0, prints `warning: the Kitchen of sc2-kt is skipped:` on stderr and lists a `kitchen` row `sc2-kt` with the note `not updatable:`; the `auth-app` and `broker` rows are unchanged. `sc-adm update --yes` prints `ok` for the auth-app and the broker, `FAIL kitchen sc2-kt:` and exits non-zero. On a host with a second install, `sc-adm update --check --prefix <other>` prints no warning and no `sc2-kt` row. Write the saved record back; `sc-adm update --check` lists `sc2-kt-services/kitchen` again |
| **18p** who can reach what (accepted, #278) | a member of `kt` who is not an operator connects to the Kitchen's Machine (`sc connect services:kitchen`) and `sudo cat /etc/kitchen/env` prints the file. This is the documented limit, not a pass or fail of this phase: record that it still holds, and close #278 when it stops |
| **18q** destroy | with the tunnel published, `sc-adm kitchen destroy --yes` refuses and names `sc tunnel unpublish services:kitchen --hostname kitchen.$ZONE`, and removes nothing. After that unpublish, `sc-adm kitchen destroy --yes` exits 0 on this tenant, which has no SSH key of its own: the Machine is gone, `incus config trust list` has no `kitchen-sc2-kt`, `incus project get sc2-kt user.sandcastle.v2.kitchen` is empty, `incus profile show default --project sc2-kt-boxes` no longer has the Kitchen's key, and `sc2-kt-boxes` with its Machines is in place. A second `sc-adm kitchen destroy --yes` says `no Kitchen is deployed on this install`. A deploy afterwards works again (new app key, new certificate) |

Known limit, to check in 18e: `sc` on the Kitchen's Machine reaches the host's
Incus API at `https://<tenant gateway>:<host port>` from the tenant bridge. If
the host's firewall does not admit that, pass `--incus-address` with an address
that the Machine can reach, and record it here.

## Phase 19 — Kitchen: launch a Box for an issue (#258) ✅ runner PASS 2026-12-05 on `6f72170`, 19g, 19h and `mock-codex` skipped; ⚠️ gutemine by hand, in part (a repository target, 2026-12-06)

Run after the Kitchen is deployed (the Kitchen deploy phase) on a
`--simulate-github-token` install, with `KITCHEN_SIMULATE_GITHUB_TOKEN` set on
the Kitchen, the image `kitchen-box-latest` in the Launch Project and the
Kitchen's queue worker running. `K` is the Kitchen's URL, `ORG` its
`KITCHEN_GITHUB_ORG`, `P` the Launch Project's Sandcastle Path
(`KITCHEN_LAUNCH_PROJECT`). The client must be on the Tenant's network.
Feature coverage without an install: `mise run kitchen:test` (`tests/launch.rs`,
`tests/box_github_token.rs`), and `scripts/kitchen-smoke.sh bin/kitchen`, which
launches through a stand-in `sc`.

Simulated GitHub is not GitHub: the Box gets a simulated token, so `box.sh`
stops in phase 4 at the step `github`. Steps 19a to 19f therefore prove the
Kitchen's side up to a Box that has its files and secrets. Steps 19g and 19h
need a Kitchen with a real GitHub App; skip them and say so when there is none.

```bash
curl -sS -c jar -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-kitchen \
  -d read="$ORG/kitchen" -d issues="$ORG/kitchen#7" -d pulls="$ORG/kitchen#8" "$K/auth/simulate"
page() { curl -sS -b jar "$1" | sed 's/&quot;/"/g; s|\\/|/|g'; }
launch() { curl -sS -b jar -c jar -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' "$K/$ORG/kitchen/issues/$1"; }
```

| Step | PASS criteria |
|---|---|
| **19a** launch page | `page $K/$ORG/kitchen/issues/7` has `"component":"Launch/Show"` and `"label":"<ORG>/kitchen#7"`. `curl -sS -o /dev/null -w '%{http_code}' -b jar $K/$ORG/other/issues/1` and the same for `$K/not-the-org/kitchen/issues/7` print `404` |
| **19b** refusals create nothing | `launch 99` redirects back to `/…/issues/99`, and `page` of it shows a `"refusal"` (does not exist). `launch 8` answers `303` to `/…/pull/8`: the number is a pull request (Phase 21). `sc ls --json $P` lists no `e2e-kitchen-kitchen-99` and no `e2e-kitchen-kitchen-8` |
| **19c** launch | `launch 7` prints `303 $K/jobs/<id>` (or `302`). `sc ls --json $P` soon lists `e2e-kitchen-kitchen-7` with `"state": "running"` |
| **19d** the job by phase | Poll `page $K/jobs/<id>` until `"state"` is `done` or `failed`. With simulated GitHub it ends `"state":"failed"`, phases 1 `machine`, 2 `files` and 3 `secrets` have `"outcome":"done"`, phase 4 `box` has `"outcome":"failed"`, and `"failure"` names phase 4. The page holds no `simulated:`, no `ghs_` and no `kitchen_box_` (a token or the renewal secret) and no `Pairing URL`. It holds no `slow connect` either: the Kitchen runs every `sc` with `SANDCASTLE_CONNECT_CACHE=0`, because its user has no Auth App login |
| **19e** the Box got its files and secrets | `sc connect -q $P/e2e-kitchen-kitchen-7 -- 'ls ~/.kitchen-setup/box/box.sh && bash ~/.kitchen-setup/box/github-token.sh renew && echo renewed'` prints the path and `renewed`: the Box renewed its token at `$K/api/github-token` with its renewal secret. `curl -sS -o /dev/null -w '%{http_code}' -d secret=kitchen_box_guess0123456789abcdefghij $K/api/github-token` prints `403`, and the same with `-d refresh_token=nope` prints `410` (the route of a Box launched before #296). The renewal log: on the Kitchen appliance `journalctl -u kitchen-web --no-pager \| grep 'a Box renewed its GitHub token' \| grep box=e2e-kitchen-kitchen-7 \| tail -n 1` has `client=<address>` and `secret="current"` (the launch log reached phase 4, which is the Box's signal that it wrote its secret, so the secret of a Launch before it renews nothing: `kitchen/tests/launch.rs` covers the handover, the e2e only the line), and `journalctl -u kitchen-web -u kitchen-queue --no-pager \| grep -c kitchen_box_` prints `0`. With simulated GitHub a renewal follows the simulated roster as a real one follows GitHub. No person's token on the Box: `sc connect -q $P/e2e-kitchen-kitchen-7 -- 'grep -c "^GH_TOKEN=ghs_" ~/.kitchen-setup/env; grep -l GH_RENEWAL_SECRET ~/.kitchen-setup/github-renewal; ls ~/.kitchen-setup/github-refresh; grep -rl "GH_REFRESH\|ghu_\|ghr_" ~/.kitchen-setup'` prints `1`, the github-renewal path, an `ls` error, and no file |
| **19f** relaunch reuses the Box, one job at a time | `launch 7` twice in a row: the second answers with the first one's job page while it is unfinished. That holds for as long as an attempt of the first can run: an unfinished job is given up as lost only 75 minutes after its latest attempt began (after its creation when no attempt began), and the queue ends an attempt after 30 (#339; no step waits that long, `kitchen/tests/one_launch.rs` covers it with the clock moved and a Launch stalled in phase 3). After it ends, `sc ls --json $P` still lists one `e2e-kitchen-kitchen-7`, and the new job's phase 1 has `"outcome":"already"`. `page $K/` lists the Box once with its state and its last job |
| **19g** real GitHub: pairing link | On a Kitchen with a real GitHub App, sign in in a browser, open `$K/$ORG/<repo>/issues/<n>` for a real issue and launch. The job ends `done` with five phases. The launcher sees the pairing link, the thread link and the app link for 15 minutes; a second member with read access sees the phases and no link; the log holds no `token=`. The pairing link opens T3 on the Box |
| **19h** real GitHub: connect | `sc connect $P/<login>-<repo>-<n>` lands in the Box (the Box name of a repository of the Kitchen's organization; another owner's is `<login>-<owner>-<repo>-<n>`, #407); `gh api repos/<owner>/<repo> --jq .full_name` succeeds (`gh auth status` cannot: the token is the Kitchen's App's, not a person's), `git config user.name` is the launcher's name, and `git -C ~/<repo> status` shows the branch `issues/<n>` |
| **19-mock** against kitchen-mock | `scripts/kitchen-e2e/steps/60-mock-github.sh`. `mock-app`: the admin's `/setup/github-app?replace=true` manifest flow at the mock stores the Kitchen's App, and `$K/admin/github-app` lists `"missing":[]`. `mock-box`: on the Box `gh api repos/$ORG/kitchen` succeeds, `gh api user` fails with `403`, `git config user.name` is the launcher's name, `~/.kitchen-setup/env` has `GH_TOKEN=ghs_` and no `ghu_`, `ghr_` or `GH_REFRESH`. `mock-push`: `$M/_mock/requests` records the push by `installation:<id>`, and the commit's author is the launcher. `mock-renew`: `github-token.sh renew` adds two `POST /app/installations/<id>/access_tokens` at the mock, both by `repository_ids`: one for the repository's metadata, with which the Kitchen asks `GET /repos/<repo>/collaborators/<login>/permission`, and the Box's own (the mock refuses a mint for any repository but the ones asked for, and any permission not granted). The mock mints GitHub's long token (`ghs_<app id>_<JWT>`, with `.` and `-`), and `~/.kitchen-setup/env` holds it whole. `mock-renew-access` (#296, written and not yet run): the mock sets the launcher to `read` on the repository, and after `github-token.sh renew` a `git push` from the Box is refused while `gh api repos/<repo>` still answers; set to `none`, the renewal prints the Kitchen's `403` sentence and the Box keeps its files; set to `write` again, the next renewal pushes again. No launch runs in between. A Kitchen without its own App (feature coverage, `tests/launch_without_app.rs`): the launch page and `sc box launch` refuse with the sentence that names `/setup/github-app`, the person's grant is still there and no job exists; `sc-adm kitchen deploy` ends with the `WARNING` (`internal/cli/kitchen_test.go`). A missing permission (feature coverage, `tests/launch.rs` `a_permission_the_app_lacks_stops_the_launch_with_what_to_accept`): the launch log names the permission and the installation page to accept it on, and the job fails with `Nothing was created or changed.` |
| **19i** cleanup | `sc delete $P/e2e-kitchen-kitchen-7 --yes` |

### Secrets the user gives in a session

After Launch, inspect the managed section in `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md`. Both must name
`~/.sc-secrets`, mode `0600`, as the one place for every secret, and for a GitHub PAT point to the installed
`github-access` skill, the `sc-eph-` naming prefix, one-day expiry and narrow repository permissions. Check that the
skill's creation link prefills the name, owner, expiry and permissions, and directs the user to select the repository.

In one session, ask the agent for a task that needs a dummy API key. It must ask for the key once, save it in
`~/.sc-secrets`, and name the entry without its value. In a new session on the same Box, and after a new Launch of it,
the same task must use the saved entry without asking. Generalization in the scratch Box must remove the file. The
explanation must distinguish loss of the local copy from provider revocation. The reuse check has not been run yet
(2026-12-22).

## Phase 20 — Kitchen: the Box list, jobs and launch log (#261) ✅ runner PASS 2026-12-05 on `6f72170`, 20a, 20f and 20h in part; ⚠️ gutemine by hand, in part (2026-12-06, 2026-12-07)

Run after Phase 19 on the same Kitchen, with the same `K`, `ORG` and `P`, and
with `--herdr-links` given to `sc-adm kitchen deploy`. Three simulated people:
`e2e-kitchen` launches, `e2e-reader` can read the repository, `e2e-outsider`
cannot. Feature coverage without an install: `mise run kitchen:test`
(`tests/box_list.rs`). No step needs a browser: the pages are read as the
Inertia page object in the HTML, and the toast's state is JSON.

```bash
signin() { curl -sS -c "jar-$1" -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login="$1" -d read="$2" \
  -d issues="$ORG/kitchen#7,$ORG/kitchen#9" -d closed="$ORG/kitchen#9" "$K/auth/simulate" >/dev/null; }
as() { local who=$1; shift; curl -sS -b "jar-$who" -c "jar-$who" "$@" | sed 's/&quot;/"/g; s|\\/|/|g'; }
signin e2e-kitchen "$ORG/kitchen"; signin e2e-reader "$ORG/kitchen"; signin e2e-outsider "$ORG/elsewhere"
post() { curl -sS -b "jar-$1" -c "jar-$1" -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' "$K$2"; }
```

| Step | PASS criteria |
|---|---|
| **20a** launch and toast | `post e2e-kitchen /$ORG/kitchen/issues/7` prints a redirect to `$K/jobs/<id>`; sign `e2e-kitchen` in again (the launch takes the person's grant from the session; the Box gets the Kitchen's installation token instead). While the job runs, `as e2e-kitchen "$K/?view=mine"` has `"job_toast":{"id":<id>,…,"state":"running"` (or `queued`). `as e2e-kitchen -H 'Accept: application/json' $K/jobs/<id>/state` prints JSON with that state. Poll it every 3 s: it ends `done` or `failed` (with simulated GitHub, `failed` in phase 4, as in 19d). The first page after the end has `"job_toast"` with the final state, or none when the poll saw the end; the page after that has `"job_toast":null` |
| **20b** my Boxes | `as e2e-kitchen "$K/?view=mine"` has `"component":"Dashboard"`, `"view":"mine"` and one row with `"machine":"e2e-kitchen-kitchen-7"`, `"state":"running"`, `"path":"$P/e2e-kitchen-kitchen-7"` and a `"herdr_link":"herdr-add://sc/<P without its leading slash>/e2e-kitchen-kitchen-7"`. `$K/boxes` answers `302 $K/?view=mine`. The row's `issue_state` is what a webhook recorded, so `null` with simulated GitHub: `as e2e-kitchen -H 'Accept: application/json' $K/boxes/e2e-kitchen-kitchen-7/status` has `"issue_state":"open"` once its first ask, which runs behind the answer, has ended (ask again for up to 30 s) |
| **20c** others' Boxes | `as e2e-reader "$K/?view=others"` lists `e2e-kitchen-kitchen-7` with `"launcher":"e2e-kitchen"`. `as e2e-outsider "$K/?view=others"` lists no row and does not contain `e2e-kitchen-kitchen-7` |
| **20d** jobs | `as e2e-reader $K/jobs` has `"component":"Jobs/Index"` and the launch's id under `"past"` (or `"running"`). `as e2e-outsider $K/jobs` does not contain `e2e-kitchen-kitchen-7` |
| **20e** launch log | `as e2e-reader -o /dev/null -w '%{http_code} %{redirect_url}' $K/boxes/e2e-kitchen-kitchen-7/log` prints `302 $K/jobs/<id>` of the newest launch. The same for `e2e-outsider` prints `404`, and so does `$K/jobs/<id>/state` |
| **20f** a new pairing link | Needs a Box whose launch reached `box.sh secrets` (19d leaves one). A pairing link is a way into the Box, so `e2e-reader` signs in again with `write="$ORG/kitchen"` first (#296; with read access the answer is `404`, step 23h). `post e2e-reader /boxes/e2e-kitchen-kitchen-7/pairing` prints `303 $K/boxes/e2e-kitchen-kitchen-7/pairing`; that page, for `e2e-reader`, has `"links":{"pairing_url":"http://<private IP>:3773/pair#token=…"` with `"minutes_left":15`. For `e2e-kitchen` the same page has `"links":null`. With simulated GitHub `box.sh pair` may give no link; then the answer is a `302` back with a `status` that says the Box gave no pairing link, and the page has `"links":null` |
| **20g** a stopped Box | `sc stop $P/e2e-kitchen-kitchen-7`, then `post e2e-reader /boxes/e2e-kitchen-kitchen-7/pairing`: the next page's `status` says it is not running, and `as e2e-reader $K/?view=others` shows `"state":"stopped"` and no `"herdr_link"` |
| **20h** herdr handler | `curl -sS -D - -o /dev/null $K/herdr-add` shows `200` and `content-disposition: attachment; filename="herdr-add"`. On a Kitchen deployed without `--herdr-links` it is `404` and every row has `"herdr_link":null` |
| **20h2** sc-connect handler | `curl -sS -D - -o /dev/null $K/sc-connect` shows `200` and `content-disposition: attachment; filename="sc-connect"`, with and without `--herdr-links`. On a computer where `bash sc-connect install` ran, the button **Open in your terminal** of a running Box opens a terminal in the Box |
| **20h3** Progress of an issue 🚧 written, not yet run on an install; covered by feature tests (`tests/box_status.rs`) | With a Box for an open issue `<n>` on the branch `issues/<n>`: before any pull request its card on the Dashboard says **Issue open** and `No pull request yet`, or that an agent works or waits. Open one pull request from `issues/<n>` and one from `issues/<n>-docs`. Within 90 seconds the card lists both, newest first, with their states, and `as <login> $K/boxes/<box>/status` has both under `"pulls"` and the one from `issues/<n>` under `"pull"`. A pull request from `issues/<n>1` is not listed. After the merges and the issue's close the card says **Issue closed** and `Done` |
| **20i** launch and delete in place, the running count (#413) 🚧 written, not yet run | `e2e-kitchen` signs in again. `curl -sS -b jar-e2e-kitchen -c jar-e2e-kitchen -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' -d return=/?view=mine "$K/$ORG/kitchen"` launches the repository's Box and prints `303 $K/?view=mine`, not a job's page. `as e2e-kitchen "$K/?view=mine"` has that Box's row (call its `machine` `R`) with `"job":{"id":<id>,"kind":"launch","state":"queued"` (or `running`) and `"running_jobs":` at least 1. `as e2e-reader $K/jobs` has `"running_jobs":` equal to the number of entries under `"running"` on that page; `as e2e-outsider $K/` has `"running_jobs":0` while only Phase 20's jobs run. The same POST with `-d return=/jobs` (or any value but `/` and `/boxes`) starts no job and is answered with a redirect back carrying an error for `return`. Once the launch ended, `curl … -X DELETE -H 'Content-Type: application/json' -d '{"return":"/"}' "$K/boxes/R"` prints `303 $K/`, and `as e2e-kitchen $K/` shows `R`'s row with `"kind":"delete"`; when the delete is done, `R` is under `"deleted"` and no longer under `"boxes"`. In a browser, `/boxes` keeps its URL through Launch again and Delete, its row reads `launching`/`deleting` within one poll (3 s), and the nav reads `Jobs · N running` |
| **20j** a visible Box ID, and a pasted link launched from the list (#421) 🚧 written, not yet run | `as e2e-kitchen "$K/?view=mine"` gives every row an `"id"` of the form `B-<n>`, and the job page of its launch (`as e2e-kitchen $K/jobs/<id>`) has `"box_id"` with the same ID. `curl -sS -b jar-e2e-kitchen -c jar-e2e-kitchen -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' -d return=/ --data-urlencode url=$ORG/kitchen#9 "$K/launches"` prints `303 $K/`, not a job's page or the launch page. `as e2e-kitchen $K/` then has the row for issue 9 with its own `"id"` and `"job":{"id":<id>,"kind":"launch","state":"queued"` (or `running`), and `"running_jobs":` at least 1. Signed in again, the same POST while that launch runs prints `303 $K/` with `"status":"<machine> has an unfinished launch already."` on the next page. `-d url=elsewhere/repo#1` and `-d url=$ORG/kitchen#999999` print `303 $K/` and start no job, with a sentence as `status`; neither shows an error page. A second paste with the same cookie jar finds no GitHub token (the launch handed it to the Box). With simulated GitHub it prints `303 $K/` and the next page's `status` is `Sign in again, then launch the Box.`; with real GitHub it prints `303 $K/auth/github/redirect`, and the sign-in comes back to the list with `You are signed in with GitHub again. Nothing was launched yet: launch the Box once more.` Once a Box was deleted (Phase 25), the Deleted view's entry has the `"box_id"` it had, and a launch of the same target gets a new, higher ID. In a browser, the header's launch field launches on Enter and stays on the page (on the Dashboard its row reads `launching` within one poll), `/go`'s **Open** still goes to the launch page, and the T3 links sheet shows the Box's ID above its machine name |
| **20k** CPU and memory of a running Box (#423) 🚧 written, not yet run on an install; covered by feature tests (`tests/box_usage.rs`, `tests/box_status.rs`) | Needs one running and one stopped Box of the Launch Project (`sc start $P/e2e-kitchen-kitchen-7` after 20g, and stop another). Two minutes later, `as e2e-kitchen $K/boxes/e2e-kitchen-kitchen-7/status` has `"usage":{"points":[…]` with at least two points, the newer with a number for `"cpu_percent"`, a `"memory_limit_bytes"` above 0 and `"stale":false`; the stopped Box's status has `"usage":null` or `"stale":true` once three minutes have passed since it stopped. In a browser, the running Box's card on the Dashboard (`$K/`) has a line with `CPU <n>%`; a click on it shows `CPU <n>%` and `<used> / <limit> GiB`, each with a sparkline, and nothing under a stopped row (no zeros). The values refresh within 45 seconds without a reload. Stale: on the Kitchen's Machine `systemctl stop kitchen-scheduler.timer` for four minutes (no new sample, as when `sc stats` fails): the status answers `"stale":true` with the last samples, and the row dims its values and reads `stale · <n> min ago`. `systemctl start kitchen-scheduler.timer` and within two minutes `"stale":false` again. A failing `sc stats` itself (samples kept, nothing written, nothing pruned) is covered by `a_failed_sample_keeps_the_last_samples_and_the_status_marks_them_stale` |
| **20l** Agent activity of a running Box (#423) 🚧 written, not yet run on an install; covered by feature tests (`tests/box_activity.rs`, unit tests in `box_activity.rs`) | After 20k, with the running Box `e2e-kitchen-kitchen-7`: in the Box, run one prompt in Claude Code or Codex that runs a shell command (for example `ls`). Two minutes later `as e2e-kitchen $K/boxes/e2e-kitchen-kitchen-7/status` has `"activity":{"points":[…]` with at least two points, `"total"` with `"tool_calls"` above 0, `"agents"` naming the agent used with its `input` and `output`, `"last_tool"` with the command's `kind` and `text`, `"last_prompt"` with the first line of the prompt, and `"stale":false`. Redaction: give the Box's repository a secret `E2E_PHRASE` (eight characters or more) on its secrets page (`$K/<owner>/<repo>/secrets`), launch again, and send a prompt that contains its value; within two minutes `last_prompt.text` shows `[secret]` in its place, and `sqlite3` on the Kitchen's database finds no row of `box_activity_samples` whose `last_prompt` holds the value. In a browser, the running Box's card on the Dashboard (`$K/`), with its line of numbers opened, shows `<n> tokens/h` and `<n> tool calls/h`, each with a sparkline, `<n> errors/h` (red above 0), a muted `total … tok · … tools · … err` line whose hover lists each agent, `Last: <kind> <text>` with its time and `failed` when it failed, and `Prompt: “…”` with its time; long texts are cut with the full text on hover. Nothing shows for a stopped row. Stale: as in 20k, with `kitchen-scheduler.timer` stopped for four minutes the status answers `"activity":{…"stale":true}` and the lines dim with `stale · <n> min ago`. A Box whose read fails still gets its usage sample (`a_box_that_cannot_be_read_still_gets_its_usage_and_holds_up_no_other`), and the status runs no `sc` (`the_status_of_a_running_box_carries_its_activity_and_runs_no_sc`) |
| **20m** Statistics of a Box and across Boxes (#427) 🚧 written, not yet run on an install; covered by feature tests (`tests/box_stats.rs`, `tests/box_retention.rs`, `tests/mcp_stats.rs`, `tests/activity_script.rs`, `go test ./internal/cli -run Stats`) | After 20l, with the running Box `e2e-kitchen-kitchen-7`. **sc stats**: on the Kitchen's Machine `sc stats --project <Launch Project> --json` shows for the running Box `diskReadBytes`, `diskWriteBytes`, `networkRxBytes`, `networkTxBytes` and `processes` beside the keys of 20k, unchanged, and a stopped Box shows `name` and `state` only. **Box page**: in the Box run `dd if=/dev/zero of=/tmp/e2e bs=1M count=200 conv=fsync` and `curl -s https://example.com >/dev/null`, and one prompt that runs a shell command. Three minutes later `$K/boxes/e2e-kitchen-kitchen-7/stats?range=1h` shows the Box with charts for CPU, memory against its limit, disk and network I/O, tokens by agent and model, and tool calls and errors; the disk write chart rises in the minute of the `dd`. The threads table names the T3 thread with its agent, tool calls and an Open in T3 link; the tools table names `command_execution`; nothing on the page shows a command's text. Switching to `24h`, `7d` and `30d` keeps the page and widens the buckets; a stretch without samples (stop `kitchen-scheduler.timer` for five minutes, then start it) is a gap in the lines, not a drop to zero. The page refreshes while open. **Access**: as `e2e-reader` (reads the repository) the page opens; as `e2e-outsider` the page is `404`, as for the Box's Sessions page. **Across Boxes**: `$K/stats` lists the Box with its CPU, memory, I/O, tokens and errors, sorts by each column, and names the busiest Boxes and the tokens by agent and model; for `e2e-reader` it lists only Boxes of repositories they read. **Deleted**: after Phase 25's delete of the Box, its archive page links to `Statistics of the last 30 days`, which opens the same history with `?archive=<id>`, and `$K/stats?range=24h` lists the Box as deleted. **MCP**: `tools/call` `box_stats` with `{"box":"e2e-kitchen-kitchen-7","range":"1h"}` answers `stats.buckets` and `stats.totals`. **Retention**: covered by `tests/box_retention.rs` (minute rows for 24 hours, 15-minute rows for 30 days, deleted with the archive) |
| **20n** Dashboard, Jobs and Settings under one header (#428) 🚧 written, not yet run on an install; covered by feature tests (`tests/box_list.rs`, `tests/box_list_in_place.rs`, `tests/home.rs`) and `scripts/kitchen-smoke.sh` | **Dashboard**: `as e2e-kitchen $K/` has `"component":"Dashboard"`, `"view":"active"`, rows only for the person's Boxes that run or have an unfinished launch, and `"counts":{"active":<a>,"mine":<m>,"others":<o>,"deleted":<d>}` with `<a>` ≤ `<m>`. `"$K/?view=mine"` adds the stopped ones, `"$K/?view=others"` and `"$K/?view=deleted"` are the views of 20c and 31a. After a launch took the session's GitHub token, `$K/` is `200` and `"others":null`, `"deleted":null`. **Old links**: `curl -sS -b jar-e2e-kitchen -o /dev/null -w '%{http_code} %{redirect_url}\n' "$K/boxes?view=others"` prints `302 $K/?view=others`, and `$K/boxes` prints `302 $K/?view=mine`. **Launch from the header**: `curl -sS -b jar-e2e-kitchen -c jar-e2e-kitchen -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' -d url=$ORG/kitchen#7 -d return=/jobs "$K/launches"` prints `303 $K/jobs`, and `$K/` then has the Box's row with its `launch` job. With `url=elsewhere/kitchen#7` and `return=/settings` it prints `303 $K/settings` and the next page's `status` is `elsewhere/kitchen#7 was not found, or you cannot read it.` **Settings**: `as e2e-kitchen $K/settings` has `"component":"Settings/Show"` and `"links"` with `"jot":"/jot"`, `"cleanup":"/cleanup"`, `"statistics":"/stats"`, `"sign_out":"/sign-out"`, `"github_app":"/admin/github-app"` for a Kitchen admin and `null` for anyone else, and `"mcp_url":"$K/mcp"`. **In a browser**: one header row with Kitchen, Dashboard, Jobs (a count badge while jobs run), Settings, the launch field and the avatar; on a phone-width window the field wraps below. The filter dropdown shows a count per view and keeps the choice in the URL, so the back button returns to it. Jot and Cleanup are no longer in the header, only on Settings |
| **20o** T3 threads that wait for you on the Dashboard (#462) 🚧 written, not yet run on an install; covered by feature tests (`tests/t3_attention.rs`, `tests/dashboard_attention.rs`, `tests/mcp.rs`, `tests/activity_script.rs`) | With the running Box `e2e-kitchen-kitchen-7`: in its T3 start a thread that asks the person something (a prompt such as `Ask me which file to edit before you edit it`), and leave a second thread working. Within 20 seconds, without a reload, the Dashboard (`$K/`) shows four tiles (waiting for you, working, the estimated cost of the last hour, tokens in the last hour; no looping or stalled tile and no failing pull requests tile since #551) and under **Waiting for you** one entry with a `Waiting` chip, the thread's title, the Box ID, the machine, its agent as `claude` or `codex` (never T3's `claudeAgent`), `for <age>`, which ticks, and the question, with Open in T3 and Terminal. `as e2e-kitchen $K/` has `"attention":{"summary":{"waiting":1,…},"waiting":[{"box_id":"B-<n>","machine":"e2e-kitchen-kitchen-7",…,"live":{"health":{"state":"waiting",…},…},"can_reach":true}]}`, and `as e2e-kitchen $K/boxes/e2e-kitchen-kitchen-7/status` has `"threads":{"stale":false,"threads":[…]}` with one `"state":"waiting"` thread carrying its `"question"`. The list below is a grid of cards, one per Box, with no `waiting for you` or `working` chips above it: the Box's card shows its ID, state badge, target, pull request chips and Connect on top; a T3 section with the T3 status, `N linked · N connected now` and its threads; CPU, memory, tokens and tool calls with sparklines, the totals, `Last:` and `Prompt:`; and the last launch with every button at the bottom. The card lists each thread (at most five, those that need a look first) with a health chip, its title over the question, the running tool or the newest tool with its text (`command: <the command>`, not `command_execution`), the agent (`claude`) and the last activity; `"detail":{"agent":"claude",…,"last_tool":{…,"text":"…"}}` in the status; **Threads table** opens Thread, Agent, State, Prompts, Tool calls, Errors and Last activity. Answer the question in T3: within 20 seconds the entry leaves the list and the waiting tile counts one less. **Redaction**: with the repository secret `E2E_PHRASE` of 20l, a question that quotes its value shows `[secret]` on the Dashboard and in the status, and so does a thread's tool line for a command whose text holds the value (ask a thread to run `echo <the value>`). **No page reaches a Box**: on the Kitchen's Machine, `journalctl -u kitchen-web` and the process list show `sc connect … bash -s` from the server's `t3-attention` tick about every 15 seconds per running Box, and loading `$K/`, its 15-second poll of `attention` and the row status add none. **Stale** (#468): stop the Box's T3 (`sc connect -q $P/e2e-kitchen-kitchen-7 -- systemctl --user stop t3`); within a minute the card reads `T3 did not answer · threads as of <age>` and still lists the threads, dimmed, with `was` in their chips, the status has `"threads":{"stale":true,"observed_at":"<the last read>","threads":[…]}`, the waiting entry is gone and the waiting and working tiles count none of them, while the card's tokens, `Last:` and `Prompt:` (read without T3) stay undimmed. Start T3 again (`systemctl --user start t3`): within a minute the card shows the threads live again and the entry returns. **Each agent** (#468): in T3 start one thread with Claude Code, one with Codex and one with agy (`antigravity`); each card line and the Threads table show its agent as `claude`, `codex` and `agy`, matching the per-agent totals in the `total` line's tooltip. **A busy Box**: with the Box's load average above its core count (for example a parallel `cargo build`), the card keeps its T3 status and threads live; `{ echo questions=true; cat kitchen/src/actions/t3.sh; } | sc connect -q $P/e2e-kitchen-kitchen-7 -- bash -s` from this checkout finishes in well under 15 seconds and prints its three lines. **Who sees what**: as `e2e-reader`, the status of the Box shows its threads; `e2e-reader`'s own Dashboard counts and lists nothing of it. A launcher-alone Box's status is `404` for anyone but its launcher |
| **20p** Context, cost per turn and cache rebuilds (#524) 🚧 written, not yet run on an install; covered by feature tests (`tests/session_context.rs`, `tests/session_turns.rs`) | After 20o, with the running Box `e2e-kitchen-kitchen-7` and a Claude Code thread in its T3 that has run a few turns. Wait for a capture and its index (up to 20 minutes, or `kitchen sessions:index` on the Kitchen's Machine after a capture). **Box card**: the thread's **Why and details** reads `peak context <n>k · $<x>/turn, last $<y> · as of <age>`, its line shows its context now, and **Threads table** has Context, Peak, $/turn and Last turn; a Codex thread shows its context without a cost; a thread started after the capture shows none of it. `as e2e-kitchen $K/boxes/e2e-kitchen-kitchen-7/status` has `"context":{"agent":"claude","session":"<id>","turns":<n>,"context_tokens":<n>,"peak_context_tokens":<n>,…,"as_of":"<capture time>"}` on that thread. **Large context**: a thread past 200,000 tokens of context (a long session, or ask it to read large files) shows on the Warnings page (`$K/warnings`) as `Large context` with its Box, title and context (`warnings[…].kind` is `large_context`), not on the Dashboard, and MCP `attention` answers it in `large_context` with `thread`, `title`, `box` and `context_tokens`. **MCP**: `box_stats` answers `sessions` with the thread's session and its `thread`; `search_sessions` with `{"min_peak_context":200000,"sort":"peak_context"}` lists the large session first with `turns`, `peak_context_tokens`, `rebuilds` and `turn_cost_usd`; `{"min_over_200k_share":2}` is refused. **Rebuilds**: leave the thread idle for over an hour, then send one more prompt; after the next capture and index `$K/stats` lists it under **Cache rebuilds** with its time, session, Box, context, cache write and `After` of about an hour, and `export.jsonl` gives the session `rebuild_turns` with the same numbers. **Who sees what**: `e2e-reader` sees the context on the status and the rebuild on `$K/stats`, but nothing of it on their own Warnings page; `e2e-outsider` sees no rebuild and exports none |
| **20p-2** What happened in a session (`kitchen/docs/session-insights.md`) 🚧 written, not yet run on an install; covered by feature tests (`tests/session_insights.rs`) | After 20p, with a Claude Code thread in the Box's T3 that edited a file, ran a test and answered a second prompt. After the next capture and its index, `as e2e-kitchen $K/stats/sessions/<id>` of the Claude Code session has the prop `"insight":{"via":"t3","effort":…,"permission_mode":…,"model_seconds":<n>,"tool_seconds":<n>,"waiting_seconds":<n>,"interruptions":<n>,"tested":"passed",…,"findings":[…],"series":[…]}`; a session started with `claude` in the terminal has `"via":"direct"`; an agy session has `null` for its times. An archive the Kitchen indexed before the update has an `insight` once `kitchen sessions:index` ran, and keeps its rating |
| **20p-3** What works, on the Statistics page (`kitchen/docs/session-insights.md`, "Tasks") 🚧 written, not yet run on an install; covered by feature tests (`tests/task_statistics.rs`, `tests/task_outcomes.rs`, `tests/github_app/webhooks.rs`) | After 20p-2. `as e2e-kitchen $K/stats` has the prop `tasks` with `numbers.tasks` ≥ 1, five `funnel.stages` whose counts never rise, and `unread` 0 once `kitchen sessions:index` ran; before that, the page says how many archives are not read and shows no zero for what it does not know. Open the Dashboard with a pull request from the branch of the issue's Box: `funnel.from_github` is then ≥ 1, and still is after the Box is deleted. A Box launched for the whole repository adds to `repository_sessions` and to no other number. `?task_size=small`, `?compare=permission` and the session filters `via`, `effort`, `tested` and `loops` stay in the URL together. MCP `search_sessions` with `{"loops":"yes"}` lists the same sessions as the page. On an install with a real App: after the next run of the queue `sessions` (15 minutes), a merged pull request has `state` `merged` in `pull_outcomes`. A person who reads none of the repositories gets `numbers.tasks` 0 |
| **20q** Live health of each thread 🚧 written, not yet run on an install; covered by feature tests (`tests/dashboard_attention.rs`, `tests/activity_script.rs`, `tests/box_activity.rs`, the unit tests of `health.rs` and `live.rs`) | After 20o, with the running Box `e2e-kitchen-kitchen-7`. The sampler runs each minute, so allow two minutes for each step. **Healthy**: a thread that works has a `✓ Healthy` chip; its **Why and details** names the rule, what it does now with a ticking age, context with its share of the model's window, cost (`not available` for Codex and agy), context growth, the last edit, test run, commit and push, and its modes. **Looping**: ask a Claude Code thread to run `ls /nonexistent-e2e` in three separate calls and then `sleep 240`: the chip says `↻ Looping`, the thread is on the Warnings page with `ls /nonexistent-e2e failed 3 times with the same error`, and `status` has `"health":{"state":"looping","times":3,…}`. After a `git commit --allow-empty -m e2e` in the thread it is healthy again. **Slow**: ask for `sleep 5` three times and then `sleep 400`: after five minutes the chip says `◷ Slow`, and the thread is not on the Warnings page. **Stalled**: covered by tests alone. **Direct** (#481): in the Box's terminal run `claude` and give it a task: the card lists the session with `claude direct` and a health, also with T3 stopped, and once, not twice, for a session a T3 thread runs. Repeat with `codex` and `agy`; what an agent does not record reads `not available`, never 0. **Redaction**: with the secret `E2E_PHRASE` of 20l, a running `sleep 300 # <the value>` shows `[secret]` on the card and in `box_activity_samples.threads`. **Controls**: every card, that of a stopped Box and of one without threads too, keeps its buttons (Terminal, Open in your terminal, Add to herdr, Agent sessions, T3 links, Open in T3, Stop, Launch again or Start, Delete) under the rules they had. **Stale**: with `kitchen-scheduler.timer` stopped for four minutes a working thread's chip reads `was …` and it leaves the Warnings page; a waiting thread stays under **Waiting for you**, since T3 still answers. **MCP**: `attention` has `needs_a_look` with each thread's `health`, and `box_status` has `t3.health` with a count per health |
| **20r** Warnings (#551) 🚧 written, not yet run on an install; covered by feature tests (`tests/warnings.rs`, `tests/dashboard_attention.rs`, `tests/session_context.rs`, `tests/box_status.rs`, `tests/mcp.rs`) | After 20q, with a looping thread on `e2e-kitchen-kitchen-7` and an open pull request of a Box whose checks fail. The navigation has **Warnings** after Dashboard, with a badge of the count on every page (`$K/`, `$K/jobs`, `$K/stats`), which a screen reader reads as `<n> warnings not dismissed`; with no warning there is no badge. `$K/warnings` lists the looping thread (chip, Box ID, machine, title, reason, `for <age>`, Open in T3 and Terminal) and the pull request once, with its title linked, also when two Boxes share it; with none it says `No warnings.`, and at phone width (390 px) each entry is one column. `as e2e-kitchen $K/warnings/count` answers `{"count":<n>}`. **Dismiss** on the looping thread: the entry goes, the badge counts one less, the header reads `1 dismissed · Show them again`, and it stays so after a reload and after `systemctl restart kitchen` on the Kitchen's Machine; as `e2e-reader` the Warnings page lists nothing of the Box. **Dismiss all** empties the list, however many entries it has; **Show them again** brings every entry back. **A new occurrence**: dismiss the looping thread, let it commit (`git commit --allow-empty -m e2e`) so it is healthy, then make it loop again: within a minute it is listed again and counted. **Pull requests from the cards**: with the Dashboard open, push a commit that makes the Box's pull request fail its checks: within a minute of the card showing it, the Warnings page and its badge list it; re-run the failed check on the same commit until it passes: it leaves the list within a minute of the card showing the pass, and a failure after that is a new warning within 11 minutes. Close every Dashboard tab: the warning keeps following GitHub through the `pull-refresh` tick (20v); with `KITCHEN_PULL_REFRESH=false` it stays as the cards last saw it, and no GitHub request is made for it. Dismiss it on a pull request two Boxes share, delete one of the two Boxes: it stays dismissed. With a Box of the same repository on another branch, stop the Box the pull request came from: its dismissal stays, also after the other Box's card has polled. **A compacted context**: dismiss a large context, run `/compact` in its thread and let it grow past 200,000 tokens again: once a capture's index has read it (at most 15 minutes) it is listed again as new. **A Box that does not answer clears nothing**: stop its T3 for three minutes while the thread is dismissed and still loops, and another of its warnings is not: that warning leaves the badge after about 2 minutes; start T3 again: it is counted again and the looping thread is still dismissed. **A stopped Box pins nothing**: with a pull request two Boxes share, stop one, let the pull request's checks pass: it leaves the list within a minute of the running Box's card showing the pass. A stopped Box's looping thread stays listed for up to 2 minutes, with its kind, Box and age and `Details unavailable while the Box does not answer.`, and the page does not break. **Not listed is not seen**: give the Box's branch eleven newer pull requests, so its card lists ten without the failing one: its warning leaves the badge after about 2 minutes, and when the card lists it failing again it is the same warning, still dismissed. **An older failure stays closed**: with a pull request two Boxes share, let the checks pass, have only one Box's card show the pass, then delete that Box: the other Box's older failing status does not list it again; a failure its card shows later does. **A recorded compaction**: run `/compact` in a thread with a large context and send nothing more: once a capture's index has read it, its large-context warning leaves the list. **The page and the badge update by themselves** within 20 seconds, and `journalctl -u kitchen-web` shows no `sc connect` from loading `$K/warnings`, its 15-second poll or the count. MCP `attention` still answers `waiting`, `needs_a_look`, `large_context` and `unknown` |
| **20q** `handoff_thread` (#524) 🚧 written, not yet run on an install; covered by `tests/t3.rs` and a recorded run on a Box | After 20p, with a Claude Code thread on `e2e-kitchen-kitchen-7` that has run a few turns. MCP `handoff_thread` with `{"box":"e2e-kitchen-kitchen-7","thread":"<id>","note":"Reply with the word PONG."}` answers `{"thread":"<new id>","from":"<id>","link":"…"}`. `show_thread` of the new thread: it replies PONG; T3's thread read of it has `contextHandoffs[].strategy` `full_thread_summary`, `lineage.parentThreadId` the old id, and its provider instance is `claudeAgent-handoff` with the old thread's model. `list_threads`: the old thread is settled. A second `handoff_thread` from the new thread hands off back to `claudeAgent`. `e2e-reader` (no reach) gets a refusal and no thread starts; a thread id `--help` is a `422` |
| **20r** Update / relaunch box (#552) 🚧 written, not yet run on an install; covered by `tests/dashboard_attention.rs`, `tests/launch.rs` and `images/boxtest/tools.sh` | On a Kitchen whose table of releases (`latest.tsv`, #574) names a newer `npm:t3` than the running Box `e2e-kitchen-kitchen-7` runs: open the Dashboard; the card shows **Update / relaunch box** directly below its `Relaunch brings` line, above the threads (#564), and Stop, Start and Delete stay in the bottom row; then **Update / relaunch box** and confirm with **Restart T3 now** unchecked, then **Update / relaunch box** again with it checked. | The card first shows `T3 <old> running · <new> available` and one **Update / relaunch box** button, no **Update T3** and no **Launch again**. The sheet shows **Restart T3 now** `<old> → <new>`, unchecked. After the first confirm the card shows `T3 <old> running · <new> installed`, T3's threads kept running, and the sheet still offers the restart. After the second the job's log has `T3 <old> runs and <new> is installed: restarting T3`, the card shows `T3 <new> running`, the sheet offers no restart, and the Box's threads are still listed. Another person who sees the Box gets the versions and no button. |
| **20s** T3 on the card from the tick (#552) 🚧 written, not yet run on an install; covered by `tests/box_t3_list.rs` | With 10 or more running Boxes on the Dashboard: watch the Kitchen's Machine (`journalctl -u kitchen-web -f`, or `ps` for `sc connect`) for a minute, then stop one Box's T3 (`sc connect <box> -- systemctl --user stop t3`) and watch its card for three minutes. | Showing the Dashboard, with its stream open, starts no `sc ls` and no `sc connect` beyond the `t3-attention` tick's one `sc ls` and one read per running Box every 15 seconds. `GET /boxes/<box>/t3` answers `observed_at`, `age_seconds` and `stale`, and a stale answer has `unused_link: false`. The stopped T3's card keeps its last threads with `as of <n>s ago`, then `as of <m>m <ss>s ago`, ticking, without an unused link's countdown, and says `T3 unavailable · last read …` only after about two minutes, and then shows no `T3 … running` line, no flame border and no waiting dot. A Box the tick has no read for says `T3 unavailable` at its first failed ask, not `Checking T3…` for a minute. |
| **20t** The Dashboard waits for no `sc` and no GitHub (#567) 🚧 written, not yet run on an install; covered by `tests/box_list.rs`, `tests/box_list_in_place.rs`, `tests/box_status.rs`, `tests/compression.rs` and `tests/terminal.rs` | With running Boxes on the Dashboard: on the Kitchen's Machine watch `journalctl -u kitchen-web -f` (or `ps` for `sc ls`) while loading `$K/` a few times. Then stop the server's tick for a minute (restart the Kitchen with `KITCHEN_T3_ATTENTION=false`), load `$K/` again, and after a stop from the card load it once more. | `$K/` answers at once and starts no `sc ls` of its own while the `t3-attention` tick lists the Machines every 15 seconds. Without the tick, the first load older than 15 seconds answers at once with `"states_refreshing":true` and starts one `sc ls` behind the page, whose stream sends the new states when the listing is kept, and starts no second `sc ls`, also when the first took 25 seconds; `$K/` always has `"states_as_of":"<time>"`, and once the kept listing is 45 seconds old the page says `Box states as of <age> ago`, also in a tab left open without a reload, whose age keeps growing. A tab left open still gets its counts from its stream, and hides those of others' and deleted Boxes once they are five minutes old. A stop that is done shows the Box `stopped` on the next load. With `sc` unable to reach Sandcastle (for example `SANDCASTLE_REMOTE` pointing nowhere), the page keeps the last states with their age and says `Sandcastle did not answer lately, so the states of the Boxes are the last it gave.` **GitHub**: as `e2e-reader`, whose Dashboard counts `e2e-kitchen`'s Boxes, the first `$K/` after a sign-in may have `"others":null`; a load a few seconds later has the count. Loading `$K/` waits for no GitHub answer: it answers as fast with others' Boxes as without them. Take `e2e-reader`'s read access away on GitHub: within a minute `$K/?view=others` lists none of the repository's Boxes and their `/boxes/<box>/status` is `404`, while the count may say the old number for up to five minutes, until `$K/?view=others` (or `?view=deleted` for archives) lists them: from then on `counts.others` (`counts.deleted`) is the number that view found, also in the 15-second poll, and a Box another person launches in the repository after that is never counted; with GitHub failing for longer, the count is `null`, never the old number. As `e2e-kitchen`, lose read access to the repository of `e2e-kitchen-kitchen-7`: once its status is older than 20 seconds, `/boxes/e2e-kitchen-kitchen-7/status` has `"pull":null` and `"checked_at":null`, the card says `checking`, and after the ask behind it the status still has no pull request, and neither `title` nor `issue_state`: the card shows the target (`<owner>/<repo>#7`) alone, also after a webhook changes the issue's title, and while `e2e-reader`, who reads the repository, keeps the Box's status fresh with the card open, also more than five minutes after the refusal. Such a status has `"github_hidden":true`, and a card left open since before the refusal drops its title too. Its Dashboard row has `"title":null`. Give the read access back: within a minute of the next status, the pull request, title and issue state come back with `"github_hidden":false`. `as e2e-reader $K/boxes/e2e-kitchen-kitchen-7/status` answers at once; asked 21 seconds after its last answer it has `"refreshing":true` with the last answer and its `checked_at`, and three seconds later the new one with `"refreshing":false`. As the launcher `e2e-kitchen`, the same status asked 21 seconds after its last answer answers at once with `"checked_at":null`, `"github_hidden":true` and `"refreshing":true`, and once the ask behind it answers, a few seconds later, with the pull request: a card loaded then says `checking` until then, asking every three seconds for 63 seconds at most; a card left open does the same on each 45-second poll that finds the status older than 20 seconds. With GitHub failing, the launcher's status older than 20 seconds is `"stale":true` with no pull request. The card shows `as of 25s ago` beside an answer 25 seconds old, by the page's clock and in seconds below a minute. With GitHub failing, the status is `"stale":true` and the card of `e2e-reader` says `stale · as of <age> ago`; for 30 seconds after a failed ask it is `"refreshing":false` and GitHub is not asked. In a launcher-mode Kitchen, an hour after the sign-in (the session's token gone), the status still answers at once. **Compressed**: `curl -sS -b jar-e2e-kitchen -H 'Accept-Encoding: gzip' -o /dev/null -D - $K/` and the same for `$K/boxes/e2e-kitchen-kitchen-7/status` print `content-encoding: gzip` (`br` with `Accept-Encoding: br`); without the header neither has one; an archive's download (`$K/archives/<id>/download`) has none either way, and the web terminal still opens. **Folded details**: in the browser's inspector a card's **Why and details** and **Threads table** hold no content until opened, and opening one shows it at once. |
| **20u** The Dashboard's stream (#567, `kitchen/docs/adr/0006-live-dashboard.md`) 🚧 written, not yet run on an install; covered by `tests/dashboard_stream.rs` | With running Boxes on the Dashboard in a browser, open the inspector's Network tab and load `$K/`. Stop a Box from its card. Then: (a) `curl -sS -N -b jar-e2e-kitchen $K/dashboard/stream` for 20 seconds; (b) restart the Kitchen (a deploy) with the page open; (c) turn the network off for a minute and on again; (d) as `e2e-reader`, open `$K/?view=others` and `$K/?view=deleted`, and `curl -sS -o /dev/null -w '%{http_code}\n' -b jar-e2e-reader "$K/dashboard/stream?view=others"`; (e) as `e2e-kitchen` with `$K/` open, watch the card of `e2e-kitchen-kitchen-7` and the Network tab for two minutes; (f) sign out in another tab; (g) leave a tab open and visible for 16 minutes, then hide it for two minutes; (h) with `$K/` open as `e2e-kitchen`, have another person launch a Box `e2e-kitchen` may see; (i) run `curl -sS -b jar-e2e-kitchen -H 'X-Inertia: true' -H 'X-Inertia-Version: <version>' $K/ | jq '.props.boxes[0].status | keys'`; (j) on a Kitchen with `KITCHEN_T3_ATTENTION=false`, open `$K/` and `$K/?view=others`. GitHub fields on the cards follow step 1's `/status` rules (e2e 20t). Live Others and Deleted views are a follow-up. The page's withholding at an end, others' numbers kept from the load and the badge without others' expired share (with the browser's clock a minute behind), a refusal from `/status` clearing a card's pull requests, the Reload prompt without session storage, a quiet stream that ends in the fallback and keeps retrying, the fallback's first request starting before the deadline of the loaded frame (the test measures when the request starts, not when its response lands) and one every 30 seconds after, a frame that stops the fallback, a failed renewal that hides the T3 parts once, the Others view's bounded follow-up of `states_refreshing`, a reload or follow-up that never applies after a change of view (a navigation cancels it or holds it back, the change of view cancels what still runs) and a card that follows only its own Box's job are covered by `npm run test:js`. (k) block `dashboard/stream` in the inspector (request blocking) and load `$K/` as `e2e-kitchen` with a membership check older than 5 minutes; (l) with `$K/` and `$K/?view=mine` open in two tabs, stop a Box from each at once; (m) open `$K/?view=others` with Box states older than 30 seconds; (n) with `dashboard/stream` blocked as in (k), switch the selector from `My active Boxes` to `All my Boxes` while a fallback reload is pending, and on `?view=others` with (m) switch to `Deleted` while a follow-up is pending; (o) with running Boxes, run `SECONDS=0; curl -sS -N --compressed -D /dev/stderr -b jar-e2e-kitchen $K/dashboard/stream | while IFS= read -r line; do [ "$line" = 'event: frame' ] && { echo "frame after ${SECONDS}s"; break; }; done`, then count a minute of each form: `curl -sS -N -m 60 -H 'Accept-Encoding: gzip' -b jar-e2e-kitchen $K/dashboard/stream | wc -c` and the same without the header, and look at `dashboard/stream` in the inspector's Network tab. | `$K/` shows every card complete at once but for its pull request: its numbers and T3 line, or `T3: checking…` until the stream's first frame; the pull request shows once the card's first `/boxes/<box>/status` answers. After the load the page asks no `/boxes/<box>/t3`, no `/warnings/count` and no partial reload; each card asks `/boxes/<box>/status` at once and every 45 seconds, and one `dashboard/stream` request stays open. (a) prints `event: frame` first, with every card, then at least one event every 15 seconds: an `event: ping` with `version` and `authorized_at` once 15 seconds passed without another event (an update restarts that wait), and an `event: update` for what changed, carrying a changed card alone. Each tick's reads of the running Boxes come in one or more updates (the tick's `sc ls` and its reads finish at different times), each card that changed nothing else in `reads` as `{"<machine>":{"t3":"<time>","threads":"<time>"}}`, with `"cards":[]` when nothing else changed, and no card sent again for it, while the cards' T3 age on the page stays under 20 seconds and no healthy card says `T3 unavailable` or stale; a running card comes whole about once a minute, with its new usage and activity samples; no card in it has `pull`, `pulls` or `checked_at`; the response has no `content-encoding` (this `curl` sends no `Accept-Encoding`). The stop disables the card's buttons at once, and the card shows `stopped` within two seconds of the job's end without a reload; a refused stop or a failed job leaves its reason on the card. (b) the stream ends, the page reconnects within 30 seconds and, with a new version, reloads once; no card stays blank. (c) on resume the page hides the T3 lines until a frame, reconnects, and shows the cards as they are now. (d) the `curl` prints `404`; neither view opens a `dashboard/stream` request, each shows the rows and counts it loaded with until a reload (or the follow-up of (m)), and no card of the Others view says `T3: checking…`. (e) the card's pull request and title come only from its `/boxes/<box>/status` answers, and the stream's events never change them. (f) within 30 seconds the open Dashboard hides the T3 lines, then reloads to the sign-in page. (g) at 15 minutes the stream ends with `event: end` `{"reason":"reauth"}` and the page opens a new `dashboard/stream` request at once without a reload, whose response sets the session cookie again; a visible tab whose stream goes quiet for 40 seconds opens a new one; the hidden tab closes its stream after a minute and makes no request until it is visible again, and so does a tab opened in the background. (h) the count of `Others’ Boxes` stays as the page loaded it and no stream event names the new Box; a reload counts it. A stream that ends with the same reason twice within a minute reloads the page once; the second end is retried as a failed connection. (i) prints `activity`, `threads` and `usage` alone: no `pull`, `pulls`, `checked_at` or `changes`. (j) each card asks `/boxes/<box>/t3` itself, on both views, and shows its T3 line as v0.92.0 did. With a job running, the navigation's `1 running` badge clears within two seconds of the job's end without a reload. (k) at the first failed connection the page reloads its frame with `X-Dashboard-Fallback: 1`, then every 30 seconds, while it keeps opening `dashboard/stream` on its backoff; no card stays at `T3: checking…` past the first such reload. The failure is found at the first failed connection or by the 40-second timer, and a reload runs every 30 seconds after, so the first response can land past the T3 deadline: the T3 lines may disappear until that authorized response lands, and then they come back and stay between reloads. (l) each card follows its own stop; neither card shows the other's job or a "did not start" line. (m) the page reloads its frame every 3 seconds, 12 times at most, until the states are fresh. (n) the selector, the URL and the cards stay on the chosen view: no stopped card of `All my Boxes` disappears and the URL never goes back to `/`; the Network tab shows the pending reload cancelled, and later fallback reloads ask for the chosen view. (o) the headers carry `content-encoding: gzip`, `vary: accept-encoding` and `cache-control: no-cache, no-transform`; `curl -sS -N -m 5 -o /dev/null -D - -H 'Accept-Encoding: *' -H 'Accept-Encoding: gzip;q=0' -b jar-e2e-kitchen $K/dashboard/stream` has no `content-encoding`; and `frame after` says at most 2 seconds, as without gzip; the gzipped minute counts under a fifth of the plain one's bytes (13 running Boxes: about 95 KB against 900 KB); in the browser the response headers carry `content-encoding: gzip` and the EventStream tab shows each event as it comes, not in bursts. |
| **20v** Pull request status in the background (#554, `kitchen/docs/adr/0007-pull-status-in-the-background.md`) 🚧 written, not yet run on an install; covered by feature tests (`tests/pull_refresh.rs`) | After 20r, with the running Box `e2e-kitchen-kitchen-7` whose open pull request passes its checks, its launcher `e2e-kitchen` signed in since the Kitchen's last restart (app mode) or holding a grant (launcher mode), and **no Kitchen page open anywhere**. Push a commit that makes a check of that pull request fail. **Within about 3 minutes** (for a healthy Box with no queue; an estimated 6 minutes when eight running Boxes of other launchers are due before it and GitHub takes the 60-second deadline for each, and longer while the launcher is in backoff or waits for a rate limit's reset: see ADR-0007, Known limits), with no page open, `as e2e-kitchen $K/warnings/count` answers one more and `$K/warnings` lists the pull request; `as e2e-kitchen $K/boxes/e2e-kitchen-kitchen-7/status` has `"checks":"failing"` and a `checked_at` under 3 minutes old. `journalctl -u kitchen-web` shows `tick=pull-refresh` and no `sc ls` of its own. **The journal**: `journalctl -u kitchen-web | grep "background refresh pass"` shows, for the pass that asked about the Box, a line `a launcher's background refresh pass` with `e2e-kitchen`'s `user` id, `boxes_asked=1` or more, `requests`, `remaining`, `limit` and `ended="done"`, followed by `the background refresh pass` with `launchers` and `boxes_asked`; between passes with nothing due no such line is added, and no line holds `ghu_`, `gho_` or the repository's name. Re-run the check until it passes: within about 3 minutes (the same worst case), with no page open, the count is one less; a rerun that fails again on the same commit shows once the cached pass is 10 minutes old, on the card and in the Warnings alike (the tick and the cards share `pull-checks:`). **Dismissals hold**: dismiss the warning, take `e2e-kitchen`'s read access away and give it back while the pull request still fails on the same commit: after the next pass and Warnings tick the count stays as it was and `$K/warnings` says one dismissed. **A failed tick holds back no card**: while GitHub answers the tick `5xx`, open the Dashboard: the card asks at once (`refreshing: true`) and is not `stale` for the tick's failure. **Same as a card**: open the Dashboard while the tick runs: the card shows what it showed before #554 (`stale`, `refreshing`, `github_hidden`, `github_refused` behave as in 20t and 20u), and the status is one card ask's answer. **Checks permission**: the manifest asks for `checks: read` and `statuses: read`; an App registered before that gets them on GitHub (`docs/admin-developer-quickstart.html`, 3c). While the App does not ask for them on GitHub, `$K/admin/github-app` lists `GitHub reports that the App does not ask for the permission checks: read yet` (and `statuses: read`) with the link to the App's permissions, and no installation line for them. Once the App asks and while an installation has not granted them, it lists `The installation on <account> has not granted the permission checks: read.` (and `statuses: read`) with the accept link, a private repository's pull request has `"checks":"none"` after a tick, exactly as on the card, and opens no failing-check warning. After an owner accepts both, the next view of `$K/admin/github-app` lists neither, and the private repository's pull request has `"checks":"failing"` (or `passing`) after the next tick and on the card; a pull request whose checks were read as `none` just before the approval can keep that answer for up to 10 minutes (the `pull-checks:` cache, keyed by head and update time), so wait that long or push a commit. On a Kitchen deployed with `--github-client-id` of a *separate* sign-in App (not simulated), `$K/admin/github-app` shows the note `People sign in with the GitHub App given at deploy (client ID <id>)` that the sign-in App needs both permissions, whatever it grants; passing the stored App's own client ID, or simulated sign-in, shows no such note. Manual check: while the sign-in App's installation on the repository's owner lacks them (GitHub, the installation's page), the card stays at `checks: none` even after the Kitchen's own App's installation accepted them; after an owner accepts them there, the card shows `failing` or `passing` (after the 10-minute cache). Covered by `tests/github_app/status.rs`; note the install's result here. **Only the launcher's token**: sign out `e2e-kitchen` everywhere and `systemctl restart kitchen-web` (app mode): the status keeps its `checked_at` and ages, and no GitHub request is made for it until they sign in again. A launcher GitHub refuses the repository gets no status and no warning from the tick's own ask. **Lost access** (decided by thieso2 on 2026-12-25, ADR-0007): take `e2e-kitchen`'s read access away while a teammate who can read it keeps the Box's shared status fresh; once the launcher's next ask stores the refusal, `$K/warnings/count` drops the failing check and `$K/warnings` does not name it; with no ask of theirs, it drops at the latest 10 minutes after their last allow. A launcher who can still read it loses the warning 10 minutes after their own last full check while the teammate's card keeps the status fresh (fail closed, thieso2's choice A): nothing asks with their token beside it, and the teammate's status, its `checks` and the Box's failure gate stay as the teammate's card left them; once the teammate's card closes and the status is 2 minutes old, the tick's ask with their token brings the same row back, dismissed or not. Dismiss it, lose access, click "Show them again", get access back: it is still dismissed. Open `$K/warnings` while allowed, lose access, then click that warning's "Dismiss" in the open tab: `404`, and once access is back the warning is counted, not dismissed. Their card shows the teammate's fresh status only on their own allow under 80 s old, otherwise `github_hidden` with `"refreshing":false`, asking nothing beside it; once the status is 20 s old their card asks as before. Give access back: the warning returns as it was, still dismissed if it was. The teammate's card is unchanged. **Admin Statistics**: an admin who cannot read a shared Box's repository sees its task counted as `pull_opened` with checks unknown, never `checks_green`. **Stopped Boxes**: stop the Box: its `checked_at` stops moving. **Budget**: with a launcher's token at a fifth of its hourly limit or less (`gh api rate_limit`), the tick starts at most one ask for them (48 requests at most, since it does not see what the person spent between two passes), runs it to its end and keeps its status (its journal line says `ended="reserve"` and `rate_until=` the reset), and then starts nothing until `x-ratelimit-reset`, also after the launcher signs in again. With the Dashboard open on that Box while that ask runs, the card shows the tick's answer within its follow-up polls (under 63 s), never `checking` beyond them. **Fresh install**: `kitchen migrate --force` on an empty database succeeds (nothing of the tick runs at boot). **The switch**: set `KITCHEN_PULL_REFRESH=false` and restart: the tick asks nothing, and statuses are as fresh as the last card's ask. PASS when each of these holds. |

## Phase 21 — Kitchen: pull request and repository targets, pasted links (#259) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ gutemine by hand, in part (a repository target only, 2026-12-06)

Run after Phase 19, on the same Kitchen, with the same `K`, `ORG`, `P` and
helpers. Feature coverage without an install: `mise run kitchen:test`
(`tests/launch_targets.rs`), and `scripts/kitchen-smoke.sh bin/kitchen`, which
launches a pull request's Box through a stand-in `sc`.

```bash
curl -sS -c jar -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-kitchen -d read="$ORG/kitchen" \
  -d issues="$ORG/kitchen#7" -d pulls="$ORG/kitchen#8" -d forks="$ORG/kitchen#9" "$K/auth/simulate"
answer() { curl -sS -b jar -o /dev/null -w '%{http_code} %{redirect_url}\n' "$@"; }
launch_at() { curl -sS -b jar -c jar -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST -H 'Sec-Fetch-Site: same-origin' "$K$1"; }
```

| Step | PASS criteria |
|---|---|
| **21a** pull request page | `page $K/$ORG/kitchen/pull/8` has `"component":"Launch/Show"`, `"label":"<ORG>/kitchen PR #8"` and `"branch":"simulated/8"` (with kitchen-mock, the seed's head branch) |
| **21b** fork refused | `answer $K/$ORG/kitchen/pull/9` prints `422`; `page` of it has a `"refusal"` that says it is from a fork. `launch_at /$ORG/kitchen/pull/9` redirects back to it. `sc ls --json $P` lists no `e2e-kitchen-kitchen-pr9` |
| **21c** redirects | `answer $K/$ORG/kitchen/issues/8` prints `302 $K/$ORG/kitchen/pull/8`. `answer $K/$ORG/kitchen/7` prints `308 $K/$ORG/kitchen/issues/7`. `answer $K/$ORG/kitchen/pull/99` prints `404` |
| **21d** pasted links | `answer "$K/go?url=https%3A%2F%2Fgithub.com%2F$ORG%2Fkitchen%2Fpull%2F8%2Ffiles"` prints `303 $K/$ORG/kitchen/pull/8` (use the Kitchen's `GITHUB_URL` host in place of github.com). `answer "$K/go?url=$ORG%2Fkitchen%237"` prints `303 $K/$ORG/kitchen/issues/7`. `answer "$K/go?url=%5Bx%5D(https%3A%2F%2Fgithub.com%2F$ORG%2Fkitchen)"` prints `303 $K/$ORG/kitchen`. `answer "$K/go?url=hello"` prints `400`, and `page` of it has `"component":"Go/Show"` and an `"error"` |
| **21e** organization rule | `answer $K/not-the-org/kitchen`, `…/not-the-org/kitchen/pull/8`, `…/not-the-org/kitchen/7` and `"$K/go?url=not-the-org%2Fkitchen"` each print `404` |
| **21f** pull request launch | `launch_at /$ORG/kitchen/pull/8` prints `303 $K/jobs/<id>`. `sc ls --json $P` soon lists `e2e-kitchen-kitchen-pr8`. With simulated GitHub the job fails in phase 4 at `github`, as in 19d. With kitchen-mock the job ends `done`, and `sc connect -q $P/<login>-<repo>-pr<n> -- 'git -C ~/<repo> rev-parse --abbrev-ref HEAD'` prints the pull request's head branch |
| **21g** repository launch | `launch_at /$ORG/kitchen` prints `303 $K/jobs/<id>`; `sc ls --json $P` soon lists `e2e-kitchen-kitchen`. With kitchen-mock the job ends `done`, the clone is on the default branch, and `t3 thread list` on the Box lists no thread. On a host whose disk is busy, phase 4 of a kitchen-mock launch may hold `kitchen-t3.service does not answer yet: waiting up to 3 minutes while it starts` once and still end `done`: `box.sh` waits up to 180 tries for T3 and for the router after a restart. A job that fails in phase 4 at the step `t3` holds a line starting `!! kitchen-t3.service` (`keeps failing`, `is failed`, `is inactive` or `runs and did not answer in <n> tries, <n> s`), the unit's status and the tail of `t3.log`. The stops are covered by `images/boxtest/tools.sh`, not by the runner; the runner waits 360 seconds for such a job (`scripts/kitchen-e2e/steps/60-mock-github.sh`), so a T3 that needs most of the three minutes can still fail the step there |
| **21h** cleanup | `sc delete $P/e2e-kitchen-kitchen-pr8 --yes` and `sc delete $P/e2e-kitchen-kitchen --yes` |

## Phase 22 — Kitchen: repository secrets (#264) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ not run on an install

Run after Phase 19, on the same simulated-GitHub Kitchen, with the same `K`,
`ORG` and `P`. Simulated GitHub gives every repository a person can read the
`kitchen-setup.toml` passed as `kitchen_setup` at sign-in, and an id that
follows from its name unless `ids` (`owner/name=number`) names another. A simulated
repository was created on 2008-01-01 unless `created` (`owner/name=time`) says
otherwise. Feature coverage
without an install: `mise run kitchen:test` (`tests/repository_secrets.rs`, and
`tests/kitchen_setup.rs`, which runs the Kitchen's reader and
`images/box/kitchen.py` over the same files).

```bash
ASKS=$'[secrets.API_KEY]\ndescription = "the key of the test API"\nrequired = true\n[secrets.MIRROR_TOKEN]\ndescription = "a token for the mirror"\nrequired = false\n'
V=sk-e2e-$(openssl rand -hex 12)
as() { curl -sS -c "jar-$1" -o /dev/null -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login="e2e-$1" \
  ${2:+-d "$2=$ORG/kitchen"} -d issues="$ORG/kitchen#7" --data-urlencode kitchen_setup="${3:-$ASKS}" "$K/auth/simulate"; }
page() { curl -sS -b "jar-$1" "$2" | sed 's/&quot;/"/g; s|\\/|/|g'; }
code() { curl -sS -b "jar-$1" -o /dev/null -w '%{http_code}\n' "$2"; }
post() { curl -sS -b "jar-$1" -c "jar-$1" -o /dev/null -w '%{http_code} %{redirect_url}\n' -X POST \
  -H 'Sec-Fetch-Site: same-origin' "$2" "${@:3}"; }
as admin admin; as reader read; as stranger ""
```

| Step | PASS criteria |
|---|---|
| **22a** the page | `page admin $K/$ORG/kitchen/secrets` has `"component":"RepositorySecrets/Index"`, `"name":"API_KEY"` with `"required":true` and `"value":null`, and `"name":"MIRROR_TOKEN"` with `"required":false` |
| **22b** admins only | `code reader $K/$ORG/kitchen/secrets` prints `403`; `code stranger $K/$ORG/kitchen/secrets` and `code admin $K/not-the-org/kitchen/secrets` print `404`; `post reader $K/$ORG/kitchen/secrets -d name=API_KEY -d value=x` prints `403` |
| **22c** a required secret without a value stops before Sandcastle | `post reader $K/$ORG/kitchen/issues/7` redirects to `$K/jobs/<id>`. That job ends `"state":"failed"` with a `"failure"` that names `API_KEY` and `$K/$ORG/kitchen/secrets`. `sc ls --json $P` lists no `e2e-reader-kitchen-7` |
| **22d** set a value | `post admin $K/$ORG/kitchen/secrets -d name=API_KEY --data-urlencode value="$V"` prints `302 $K/$ORG/kitchen/secrets` (or `303`). `page admin $K/$ORG/kitchen/secrets` shows `"set_by":"e2e-admin"` for `API_KEY` and does not contain `$V` |
| **22d2** a launcher with read access gets a Box without the values (#296) | `as reader read`, then `post reader $K/$ORG/kitchen/issues/7`. The job's phase 3 `secrets` has `"outcome":"done"`; its log has `secret API_KEY: not handed to the Box. That takes write access to $ORG/kitchen, which the launcher does not have.` and no `secret API_KEY: set`; `page reader $K/jobs/<id>` does not contain `$V`. `sc connect -q $P/e2e-reader-kitchen-7 -- 'grep -c "^API_KEY=" ~/.kitchen-setup/env; test -s ~/.kitchen-setup/env && echo env'` prints `0` then `env`: the Box has its other settings and no repository secret. The Box's token and the secrets follow one GitHub answer of the Launch (#341): no e2e step renames a repository during a Launch, and the Kitchen suite holds that case (`tests/repository_secrets.rs`, `a_box_gets_the_secrets_of_the_repository_its_token_is_for_and_of_no_other`). The job's log also stores no value the Kitchen knows for the repository or the Box, should a tool on the Box print one that an earlier Launch left there; no e2e step makes a Box print one, and the Kitchen suite holds that case (`tests/repository_secrets.rs`, `a_relaunch_by_a_reader_logs_no_value_the_box_was_given_before`). After an `APP_KEY` change without `APP_PREVIOUS_KEYS` the launch log and the session pages both fail closed (#337): the pages answer `500`, and a Launch stops before a Machine is touched with a failure that names `APP_PREVIOUS_KEYS`, also when only one of the values the Box was given cannot be read. That job page is what simulated GitHub shows. A Kitchen with its own GitHub App cannot read the App's secrets either and makes no job: the launch page answers `422` with the same sentence as its `refusal`, and `POST /api/cli/launches` answers `422` with it as `error`. No e2e step changes `APP_KEY`; the Kitchen suite holds these cases too (`tests/repository_secrets.rs`: `a_relaunch_stops_when_a_value_the_box_was_given_cannot_be_read`, `a_launch_stops_when_a_stored_value_cannot_be_read`; `tests/launch_without_app.rs`: `an_app_whose_secrets_cannot_be_read_launches_nothing_and_says_why`; `tests/launch.rs`: `a_launch_stops_when_the_apps_secrets_cannot_be_read`). (Under simulated GitHub the job then fails in phase 4 at `github`, as in Phase 19.) |
| **22e** the value reaches a writer's Box and no log | `as reader write`, then `post reader $K/$ORG/kitchen/issues/7`, which launches the Box of 22d2 again. The job's phase 3 `secrets` has `"outcome":"done"`; its log has `secret API_KEY: set` and `secret MIRROR_TOKEN: optional, and it has no value, so the Box goes without it`; `page reader $K/jobs/<id>` does not contain `$V`. `sc connect -q $P/e2e-reader-kitchen-7 -- 'grep -c "^API_KEY=" ~/.kitchen-setup/env; grep -c "^MIRROR_TOKEN=" ~/.kitchen-setup/env'` prints `1` then `0`. (Under simulated GitHub the job then fails in phase 4 at `github`, as in Phase 19.) |
| **22f** reserved names | `as admin admin $'[secrets.GH_TOKEN]\ndescription = "x"\nrequired = false\n'`: `page admin $K/$ORG/kitchen/secrets` has `"state":"invalid"` and `GH_TOKEN is the Kitchen's own`; `post admin $K/$ORG/kitchen/issues/7` makes a job that fails with the same words, and `sc ls --json $P` lists no `e2e-admin-kitchen-7`. The same for `$'[setup]\nrun = "x"\n'`, whose failure says `[setup] run is gone`, and for a file in TOML 1.1 (#326), `$'[secrets]\nAPI_KEY = {\n  description = "x",\n  required = false,\n}\n'`, whose failure says `TOML 1.0 is required: line 2 has a line break inside an inline table`. A table or key the Kitchen does not know is no refusal: `as admin admin $'[network]\nmode = "bridged"\n'`, then `page admin $K/$ORG/kitchen/secrets` has `"state":"read"` and `"left_out":["[network]"]` and does not contain `bridged`. A Launch of such a file ends `done` and its log has `kitchen-setup.toml: [network] is unknown to this version and left out` after `kitchen-setup.toml: from …`; no e2e step launches one, and the Kitchen suite holds that case (`tests/repository_secrets.rs`, `a_kitchen_setup_toml_with_tables_and_keys_this_kitchen_does_not_know_launches_with_warnings`) |
| **22f2** `[image]` is read from the default branch alone (#472, plan PR 02; not scripted, not yet run on an install) | `as admin admin $'[image]\ndockerfile = "Dockerfile"\nfiles = ["../secrets"]\n'`, then `page admin $K/$ORG/kitchen/secrets` has `"state":"read"`, no `left_out` entry for `[image]` and no refusal: a branch's setup skips `[image]` whatever it holds. A Launch of `issues/7` with it ends `done`, its log has no line naming `[image]`, and the Box's `python3 ~/.kitchen-setup/box/kitchen.py box ~/.kitchen-setup/kitchen-setup.toml` prints the six assignments it prints without `[image]` and nothing on stderr. On the same Box `kitchen.py plan` and `kitchen.py image` refuse the file with `[image] files "../secrets" has a . or .. component`; with `files = ["packages.txt"]` `kitchen.py image` prints `{"dockerfile": "Dockerfile", "context": "", "files": [{"path": "packages.txt", "repository_path": "packages.txt"}]}`. No image is selected by any of this until the Launch reads the default branch's pinned `[image]` (plan PR 14). Feature coverage: `tests/kitchen_setup.rs` over the `image-*` fixtures and `images/boxtest/tools.sh` |
| **22f3** the image is snapshotted from one pinned default commit (#472, plan PR 05; not on an install, no Launch calls it until plan PR 14) | `PATH=$HOME/.cargo/bin:$PATH scripts/kitchen-472-snapshot.sh` (also `scripts/kitchen-e2e.sh run 472-snapshot`): kitchen-mock on loopback with `kitchen/tests/fixtures/image-snapshot-seed.json`, and `launch::image_at` against it. PASS: `test result: ok. 1 passed`; the log has `472-snapshot: pinned <A>, main moved to <B>` with A ≠ B (a commit held back with `POST /_mock/commit` `"on": "blob"` lands before the first blob request); one `ls-tree matches <mode> blob <id>\t<path> (<n> bytes)` line per context entry, each equal to `git ls-tree -r A:.kitchen` and `git cat-file -s`, with `bin/run` at `100755` and the binary `data/blob.bin`; one `cat-file matches A:.kitchen/<path>` line per read body; the request log names only `git/ref`, `git/commits`, `git/trees` and `git/blobs` by ID, no `/contents/`, no clone and no blob of `.kitchen/sentinel.txt`; `acme/plain` (an `[image]` only on a pull request's branch) and `acme/bare` (no `kitchen-setup.toml`) are Legacy. Logs under `logs/kitchen-e2e/472-snapshot-<UTC time>/`. Refusals (links, submodules, a directory as a file, missing objects, a replaced or truncated object, a rate limit, sizes past the limits or past u64, another repository id, simulated GitHub) and the request count with 10 and 10,000 unrelated files are `kitchen/tests/image_snapshot.rs` |
| **22f4** a Dockerfile build is planned to pinned inputs (#472, plan PR 06; local, no install, no service until plan PR 08) | `scripts/kitchen-472-plan.sh` (also `scripts/kitchen-e2e.sh run 472-plan`): a throwaway `registry:2` on loopback as the `docker.io` mirror, a stand-in `sandcastle/kitchen-base:1` approved by a list signed with a throwaway key, and `sc image build plan --repo` on a Git checkout with `COPY . /src/`. PASS: the lines `PASS context tar equals the plan's manifest`, `PASS planning read 2 tags, their manifests and 2 config blobs once each; no layer blob`, `PASS the solve used the planned alpine <digest> after the tag moved`, both `PASS control:` lines and `PASS plan 2 sees the moved digest`, then `exit 0`. Phase 8i has the criteria. Logs under `logs/kitchen-e2e/472-plan-<UTC time>/` |
| **22g2** a secret belongs to the repository's id, not its name (#325) | `numbered() { curl -sS -c jar-admin -o /dev/null -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-admin -d "admin=$ORG/$1" -d "ids=$ORG/$1=$2" -d issues="$ORG/$1#7" --data-urlencode kitchen_setup="$ASKS" "$K/auth/simulate"; }`. Runs while `API_KEY` has the value of 22d. **A new repository under the name:** `numbered kitchen 4101`, then `page admin $K/$ORG/kitchen/secrets` shows `"value":null` for `API_KEY` and `"others":[]`; `post admin $K/$ORG/kitchen/issues/7` makes a job that ends `"state":"failed"` with a `"failure"` that names `API_KEY`, and `sc ls --json $P` lists no `e2e-admin-kitchen-7`. **A rename:** `post admin $K/$ORG/kitchen/secrets -d name=API_KEY --data-urlencode value="$V2"` with a second value `V2`, then `numbered galley 4101`: `page admin $K/$ORG/galley/secrets` has `"label":"$ORG/galley"`, shows `"set_by":"e2e-admin"` for `API_KEY` and does not contain `$V2`; in the Kitchen's database `select repo from repository_secrets where repository_id = 4101` prints `galley`. `post admin $K/$ORG/galley/secrets/API_KEY -d _method=DELETE` redirects to `$K/$ORG/galley/secrets`. **The first repository is untouched:** `as admin admin`, then `page admin $K/$ORG/kitchen/secrets` still shows `"set_by":"e2e-admin"` for `API_KEY` |
| **22g3** an operator's commands for leftovers (#325) | On `KM`, as the service user with the unit's environment: `kitchen secrets:leftovers` exits 0 and prints `No repository secret is left over from before the Kitchen stored GitHub's repository id.` (#338; deploy and `sc-adm update` run it after the migrations and print its listing); `kitchen secrets:place-leftovers $ORG/kitchen --id 1` exits non-zero with `refusing to place the leftover secrets under $ORG/kitchen without --yes`, and with `--yes` it exits 0 and prints `No secret is left over under $ORG/kitchen.`; `kitchen secrets:remove-leftovers $ORG/kitchen` exits non-zero with `refusing to remove the leftover secrets under $ORG/kitchen without --yes` (#338); and `kitchen secrets:remove-leftovers $ORG/kitchen --yes` prints `Removed 0 leftover secrets under $ORG/kitchen.`. Then `page admin $K/$ORG/kitchen/secrets` still shows `"set_by":"e2e-admin"` for `API_KEY`: a value that has an id is no leftover. Not covered here, because the e2e cannot write a row from before the id and simulated GitHub has no App to ask: the listing shows GitHub's answer for each stored name with a verdict (`candidate`, `newer repository`, `another owner`, `no repository`, `cannot ask`) and changes nothing, so an older repository that has the name now gets no row; `place-leftovers` gives the rows under a stored name to the repository with the named id, follows a rename, refuses when GitHub's answer for the name is another id, never places a value set before the repository was created, and changes nothing on a second run; no page view or Launch gives a row an id, and the page and the Launch's stop say that a value waits for an operator; and a Launch that GitHub does not answer about its repository creates nothing and is tried again (#341). `tests/repository_secrets.rs` and `tests/database.rs` cover these |
| **22g** remove | `as admin admin`, then `post admin $K/$ORG/kitchen/secrets/API_KEY -d _method=DELETE` redirects to the page, which shows `"value":null` for `API_KEY` |
| **22h** cleanup | `sc delete $P/e2e-reader-kitchen-7 --yes`; `rm -f jar-admin jar-reader jar-stranger` |

## Phase 23 — Kitchen: a terminal in the browser (#262) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ not run on an install

Run after Phase 19 has launched `e2e-kitchen-kitchen-7` (steps 19a to 19c) and
before its cleanup. Simulated GitHub is enough: the Box runs although its launch
job ends failed in phase 4, and the terminal needs only a running Box that the
Kitchen can `sc connect` to. `K`, `ORG` and `P` are as in Phase 19, `BOX` is
`e2e-kitchen-kitchen-7`. No step needs a browser. Feature coverage without an
install: `mise run kitchen:test` (`tests/terminal.rs`, a real WebSocket against
a stand-in `sc`), and `scripts/kitchen-smoke.sh bin/kitchen`, which opens the
socket of the built binary with curl.

The launch moved the GitHub token to the Box, so sign in again first. The probe
is `go run ./internal/e2e/kitchenterminal`; it sends the session cookies of the
jar and `Origin: $K`, then a text frame `{"cols":100,"rows":40}`, then binary
frames with the line to run, and reads binary frames until the output is there.
Pass `-insecure` when the Kitchen's certificate is from Let's Encrypt staging.

```bash
curl -sS -c jar -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-kitchen \
  -d read="$ORG/kitchen" "$K/auth/simulate"
curl -sS -c other -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-other \
  -d read="$ORG/elsewhere" "$K/auth/simulate"
probe() { go run ./internal/e2e/kitchenterminal -url "$K" -box "$BOX" "$@"; }
upgrade=(-H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==')
socket() { curl -sS -o /dev/null -w '%{http_code}\n' --http1.1 "${upgrade[@]}" "$@" "$K/boxes/$BOX/terminal/socket"; }
```

| Step | PASS criteria |
|---|---|
| **23a** the page | `curl -sS -b jar $K/boxes/$BOX/terminal` has `"component":"Boxes/Terminal"`, `"state":"running"` and `"socket":"/boxes/<BOX>/terminal/socket"` (after `sed 's/&quot;/"/g; s|\\/|/|g'`). `curl -sS -o /dev/null -w '%{http_code}' -b other $K/boxes/$BOX/terminal` prints `404`, and the same without a cookie jar prints `302` (to `/`, the sign-in page) |
| **23b** a shell, with resize | `probe -cookies jar` exits 0 and prints `resized to 40 rows, 100 columns; "echo kitchen-$((6*7))" printed "kitchen-42"` and `closed with 1000 "exit 0"`. `probe -cookies jar -run hostname -expect "$BOX"` exits 0: the shell is on the Box |
| **23c** refusals start nothing | `socket -b jar -H 'Origin: https://elsewhere.example'` prints `403`; `socket -b jar` (no `Origin`) prints `403`; `socket -H "Origin: $K"` (no cookie) prints `403`; `socket -b other -H "Origin: $K"` prints `404`. During these, `journalctl -u kitchen-web` on the Kitchen's Machine gains no `terminal <BOX>: opened` line |
| **23d** a stopped Box | `sc stop $P/$BOX`, then `socket -b jar -H "Origin: $K"` prints `409` and the page of 23a has `"state":"stopped"`. `sc start $P/$BOX` and 23b passes again |
| **23e** the browser leaves | Start `probe -cookies jar -run 'sleep 300' -expect never -timeout 5s`; it exits 1 after 5 seconds, which drops the connection. Within 5 more seconds `sc connect -q $P/$BOX -- 'pgrep -u "$USER" -x sleep'` prints nothing, and on the Kitchen's Machine `pgrep -u kitchen -f "sc connect $P/$BOX"` prints nothing. `journalctl -u kitchen-web` has `terminal <BOX>: opened by e2e-kitchen` and `terminal <BOX>: closed for e2e-kitchen after 5s` (or 6s), and no line of what the shell printed |
| **23f** a restart ends terminals cleanly | With `probe -cookies jar -run 'sleep 300' -expect never -timeout 60s` running, `systemctl restart kitchen-web` on the Kitchen's Machine returns within 10 seconds. The probe exits 1 and its message has `close 1001 (going away): The Kitchen is restarting`. No `sc connect $P/$BOX` of the user `kitchen` is left. After the restart, 23b passes again with the same cookie jar |
| **23g** a quiet socket stays open | `probe -cookies jar -run 'sleep 70; echo still-here' -expect still-here -timeout 100s` exits 0: the socket was quiet for 70 seconds, past the Kitchen's 30-second request timeout, and still carried the shell's output |
| **23h** read access sees a Box, write access reaches it (#296) | (What a launcher with read access gets on their own Box is step 22d2: no repository secret.) Sign in `e2e-reader` with `read="$ORG/kitchen"` into the jar `reader` and `e2e-writer` with `write="$ORG/kitchen"` into `writer`. With `reader`: `$K/boxes/$BOX/terminal`, `$K/boxes/$BOX/pairing` and `POST $K/boxes/$BOX/pairing` answer `404`, `socket -b reader -H "Origin: $K"` prints `404` and `journalctl -u kitchen-web` gains no `terminal <BOX>: opened` line; `$K/boxes/$BOX/sessions` still has `"component":"Boxes/Sessions"`, and the Box's row in `$K/?view=others` has `"reach":false`. With `writer`: the terminal page has `"component":"Boxes/Terminal"`, the row has `"reach":true`, and `probe -cookies writer -run hostname -expect "$BOX"` exits 0. Against the mock GitHub, `mock-pair` asks the same of `bob`: `404` on the pairing link and the terminal with read access, a link once `mockctl access` gives him write, `404` on the pairing page when it is taken away again |
| **23i** an open terminal ends when its person reaches the Box no more (#324) | Sign in `e2e-writer` with `write="$ORG/kitchen"` into the jar `writer`. Start `probe -cookies writer -run 'sleep 300' -expect never -timeout 200s` and, beside it, `probe -cookies jar -run 'sleep 150; echo still-here' -expect still-here -timeout 200s` as the launcher. After 70 seconds both still run: a recheck that says yes interrupts nothing. Then sign in `e2e-writer` again with `read="$ORG/kitchen"` into the jar `writer-now`: simulated GitHub answers from the token, so this is how the person loses write access, and the open terminal asks with the token of the newest sign-in. Within 65 seconds the writer's probe exits 1 and its message has `close 4403: You can no longer write to this Box's repository on GitHub.`. `journalctl -u kitchen-web` has `terminal <BOX>: closed for e2e-writer after` and, on the same line, `You can no longer write to this Box's repository on GitHub.`, and on the Kitchen's Machine no `sc connect $P/$BOX` of the writer's terminal is left. The launcher's probe exits 0 with `still-here`: it ran through two rechecks. `socket -b writer-now -H "Origin: $K"` prints `404`. Not covered here, and covered by `tests/terminal.rs`: a GitHub error about the repository keeps the terminal open and closes it with `4503` after five minutes, a GitHub outage about the membership keeps it open until 24 hours after the last yes, a `401` or a rate limit on the person's own token does not get those 24 hours (a trip through GitHub at the door, `4503` after five minutes for an open terminal; also `tests/cli_parity/github_failing.rs`), a no to the person's own token refuses the Box and revokes nothing, a launcher who left the organization loses the terminal within six minutes, and a person who left gets no new terminal and no pairing page by reloading, because they are signed out |

## Phase 24 — Kitchen: read a Box's agent sessions live (#263) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ not run on an install

Run after Phase 19 has launched `e2e-kitchen-kitchen-7` (steps 19a to 19c) and
before its cleanup. Simulated GitHub is enough: the Box runs although its launch
job ends failed in phase 4, and the sessions pages need only a running Box that
the Kitchen can `sc connect` to. `K`, `ORG` and `P` are as in Phase 19, `BOX` is
`e2e-kitchen-kitchen-7`. No step needs a browser. Feature coverage without an
install: `mise run kitchen:test` (`tests/sessions.rs` against a stand-in `sc`
that runs the Kitchen's commands in a real home directory, and
`tests/redaction.rs`, one case for each shape).

The runner plants a Claude Code transcript on the Box itself. `plant` appends
the bytes of a local file to the session's file on the Box, base64-encoded in
the command line, so it needs no stdin through `sc connect`. A browser's poll is
an Inertia partial reload; `poll` sends the same headers, with the page's asset
version.

```bash
curl -sS -c jar -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-kitchen \
  -d read="$ORG/kitchen" "$K/auth/simulate"
curl -sS -c other -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-other \
  -d read="$ORG/elsewhere" "$K/auth/simulate"
S=5f0c1d2e-e2e0-4000-8000-000000000024
D='~/.claude/projects/-home-e2e-kitchen'
plant() { sc connect -q "$P/$BOX" -- "mkdir -p $D/$(dirname "$2") && echo $(base64 -w0 "$1") | base64 -d >> $D/$2"; }
page() { curl -sS -b jar "$1" | sed 's/&quot;/"/g; s|\\/|/|g'; }
code() { curl -sS -o /dev/null -w '%{http_code}\n' "$@"; }
V=$(page "$K/boxes/$BOX/sessions" | grep -o '"version":"[^"]*"' | cut -d'"' -f4)
poll() { curl -sS -b jar -H 'X-Inertia: true' -H "X-Inertia-Version: $V" \
  -H 'X-Inertia-Partial-Component: Boxes/Session' -H 'X-Inertia-Partial-Data: state,chunk,error' \
  "$K/boxes/$BOX/sessions/$S?from=$1"; }
printf '%s\n' '{"type":"user","timestamp":"2026-12-04T10:00:00Z","message":{"content":"fix issue 7"}}' > first.jsonl
printf '%s\n' '{"type":"assistant","timestamp":"2026-12-04T10:00:05Z","message":{"content":"pushing with ghp_e2e0123456789abcdefghijABCDEFGHIJ from 10.1.2.3"}}' > reply.jsonl
head -c 100 reply.jsonl > reply-start; tail -c +101 reply.jsonl > reply-rest   # cut inside the token
```

| Step | PASS criteria |
|---|---|
| **24a** the list | `plant first.jsonl $S.jsonl` and `plant first.jsonl $S/subagents/agent-e2e.jsonl`. `page $K/boxes/$BOX/sessions` has `"component":"Boxes/Sessions"`, `"state":"running"`, `"id":"<S>"` before `"id":"agent-e2e"`, and `"subagent":true` for the latter. `code -b other $K/boxes/$BOX/sessions` prints `404`; `code $K/boxes/$BOX/sessions` (no cookie) prints `302`. `page $K/` lists the Box with `"state":"running"`, the row that carries the Sessions link |
| **24b** the transcript | `page $K/boxes/$BOX/sessions/$S` has `"component":"Boxes/Session"`, `"from":0`, `"to":<N>` where N is `wc -c < first.jsonl`, and `"text":"fix issue 7"` with `"kind":"prompt"` |
| **24c** half a record shows nothing | `plant reply-start $S.jsonl`, then `poll <N>` answers `200` JSON with `"to":<N>` and `"entries":[]`, and holds no `ghp_` |
| **24d** the rest shows, redacted | `plant reply-rest $S.jsonl`, then `poll <N>` has `"to":<N + wc -c < reply.jsonl>` and `"text":"pushing with [secret] from [private address]"`. The answer holds no `ghp_e2e` and no `10.1.2.3`. `poll` from the new `to` has `"entries":[]` |
| **24e** refusals reach no Box | `code -b other $K/boxes/$BOX/sessions/$S` and `code -b other "$K/boxes/$BOX/sessions/$S?from=0"` print `404`; `code -b jar $K/boxes/$BOX/sessions/no-such-session` prints `404`; `code -b jar "$K/boxes/$BOX/sessions/a*"` prints `404` |
| **24f** a stopped Box is not started by a reader | `sc stop $P/$BOX`, then `page $K/boxes/$BOX/sessions/$S` has `"state":"stopped"` and `"chunk":null`, and `poll 0` has `"state":"stopped"` and `"chunk":null`. Ten seconds later `sc ls --json $P` still shows the Box stopped. `sc start $P/$BOX` and 24b passes again (shared with 23d when both run) |
| **24f2** a value the Kitchen holds shows as `[secret]` though no shape rule matches it (#296) | As an admin of `$ORG/kitchen`, set the repository secret `E2E_KNOWN` to `e2e-known-value-<random hex>`, a value no shape rule matches. Write a transcript whose reply is `I used <the value> here` (`plant` into an empty `$D`). `page $K/boxes/$BOX/sessions/$S` has `"text":"I used [secret] here"` and does not contain the value. Remove the secret again (`post admin $K/$ORG/kitchen/secrets/E2E_KNOWN -d _method=DELETE`). This Box was launched before the value was set, so it was never given it, and the page shows the value again: a value the Kitchen neither holds nor gave to the Box is hidden by its shape only |
| **24g** cleanup | `sc connect -q $P/$BOX -- "rm -rf $D"` |

## Phase 25 — Kitchen: delete a Box and keep its archive (#265) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ gutemine by hand, in part (2026-12-06, 2026-12-07)

Run after Phase 19 (19a to 19f) on the same Kitchen, before 19i, with the
Kitchen's queue worker and scheduler running. The Box `B=e2e-kitchen-kitchen-7`
exists. `K`, `ORG`, `P`, `jar`, `page` are Phase 19's. Two more people sign in:
`reader` can read `$ORG/kitchen`, `stranger` cannot. Feature coverage without an
install: `mise run kitchen:test` (`tests/delete.rs`: only the launcher deletes,
a tar that does not match leaves the Box, an interruption at each step
converges, readers read and download, expiry removes file and record, the stop
notes clean and not pushed) and `go test ./internal/incusx ./internal/cli -run
'KitchenEnvironmentCarriesTheArchiveKeepTime|KitchenDeployTakesTheArchiveKeepTime'`.

```bash
B=e2e-kitchen-kitchen-7
for who in reader stranger; do
  extra=$([ $who = reader ] && echo "-d read=$ORG/kitchen")
  curl -sS -c $who.jar -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-$who $extra "$K/auth/simulate" >/dev/null
done
as() { local j=$1; shift; curl -sS -b $j -c $j -o /dev/null -w '%{http_code} %{redirect_url}\n' -H 'Sec-Fetch-Site: same-origin' "$@"; }
```

| Step | PASS criteria |
|---|---|
| **25a** a session on the Box | `sc connect -q $P/$B -- 'mkdir -p ~/.claude/projects/-e2e && printf "%s\n" "{\"type\":\"user\",\"timestamp\":\"2026-12-05T10:00:00Z\",\"message\":{\"content\":\"e2e archive prompt\"}}" > ~/.claude/projects/-e2e/e2e-session.jsonl'` exits 0 |
| **25b** stop notes the work | `as jar -X POST $K/boxes/$B/stop` prints `303 $K/jobs/<id>` (or `302`). Poll `page $K/jobs/<id>` until `"state":"done"`; its one phase `stop` ends in `Work: clean. Stopped.` or `Work: not pushed, or the Box did not say. Stopped.`. `sc ls --json $P` shows `$B` with `"state": "stopped"`. `page "$K/?view=mine"` shows the Box's row with `"work":"clean"` or `"work":"not_pushed"` (`$K/` lists running Boxes only), and `$K/boxes` answers `302 $K/?view=mine` |
| **25c** only the launcher deletes | `as reader.jar -X DELETE $K/boxes/$B` prints `403`, `as stranger.jar -X DELETE $K/boxes/$B` and `as stranger.jar -X POST $K/boxes/$B/stop` print `404`. `sc ls --json $P` still lists `$B` |
| **25d** delete | `as jar -X DELETE $K/boxes/$B` prints `303 $K/jobs/<id>`. Poll the job page until it ends: `"kind":"delete"`, `"state":"done"`, six phases `machine` (it started the stopped Box), `pack`, `fetch`, `verify`, `keep`, `delete`, all `done` or `already`. `sc ls --json $P` no longer lists `$B` |
| **25e** the archive is listed and read | `page "$K/?view=deleted"` has `"component":"Dashboard"`, `"view":"deleted"` and `"archives":[{"id":<a>,…,"machine":"e2e-kitchen-kitchen-7"`. `page $K/archives/<a>` has `"component":"Archives/Show"` and a session `"id":"e2e-session"`. `page $K/archives/<a>/sessions/e2e-session` has `"component":"Archives/Session"` and `e2e archive prompt` |
| **25f** download | `curl -sS -b jar -D h -o a.tar.zst $K/archives/<a>/download`: `h` has `content-type: application/zstd` and `content-disposition: attachment; filename="e2e-kitchen-kitchen-7-<UTC time>.tar.zst"`; `zstd -t a.tar.zst` passes and `tar --zstd -tf a.tar.zst` lists `.claude/projects/-e2e/e2e-session.jsonl` and `.t3/` |
| **25g** readers, writers and others | with `reader.jar` (read access), 25e answers the same, `/archives/<a>/download` answers `404` and the archive's page has `"download":false`: the download is not redacted, so it follows the terminal's rule (#296). With `writer.jar` (`-d write=$ORG/kitchen`), 25e and 25f answer the same as for the launcher. With `stranger.jar`, `page $K/` has `"deleted":[]` and `/archives/<a>`, `/archives/<a>/download` and `/archives/<a>/sessions/e2e-session` answer `404` |
| **25h** a restart of the queue worker lets a delete finish | launch a second Box (`launch 7` again recreates `$B` for issue 7, as in 19c), give it sessions that take seconds to pack (`head -c 400000000 /dev/urandom > ~/.claude/projects/-e2e/big.jsonl`), then `as jar -X DELETE $K/boxes/$B`, and while its job page shows phase `pack` or `fetch` running, `incus exec --project <services> kitchen -- systemctl restart kitchen-queue`. The unit's stop signals the worker alone (`KillMode=mixed`) and waits 30 seconds for its job, so right after the restart the job page says `done` and its log does not say it was interrupted. (A delete that needs longer than the stop timeout is still `running` then: it was cut and runs again, as in 25j.) Either way the job ends `done` with all six phases `done` or `already`, `sc ls --json $P` lists no `$B`, and `page $K/` lists one more archive for the Box. If the job had already ended before the restart, say so and repeat |
| **25j** a delete whose worker is killed runs again | as 25h up to the delete in `pack` or `fetch`, then `incus exec --project <services> kitchen -- systemctl kill --signal=KILL kitchen-queue`, which kills the worker and the `sc` it runs. Right after, the job page says `running` and `sc ls --json $P` still lists `$B` running. systemd starts the worker again, and about a minute later the queue hands it the job. The job ends `done` with all six phases, its log has `The Kitchen was interrupted during this delete. It runs again from the start; the Box stays until its archive is kept.`, `sc ls --json $P` lists no `$B`, and `page $K/` lists one more archive for the Box |
| **25i** the keep time | the deploy's `/etc/kitchen/env` has `KITCHEN_ARCHIVE_DAYS="0"`, which keeps every archive for good (#436), or what `--archive-days` gave, and `systemctl list-timers kitchen-scheduler.timer` shows the timer. Expiry with a keep time (counted from the delete, never for a running Box's capture), and no removal without one, are proven by the feature tests (`tests/delete.rs`): the runner cannot move the Kitchen's clock |

Phase 19's 19i is not needed after 25d: the Box is gone.

## Phase 26 — Kitchen: Cleanup of idle Boxes, and Kitchen admins (#266) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ gutemine by hand, in part (report mode only, 2026-12-06)

Run after Phase 25 on the same Kitchen, with its queue worker and scheduler
running. `K`, `ORG`, `P`, `page`, `launch`, `as` are Phase 19's and 25's.
`ADMIN` is a login named in the deploy's `--admins`. Feature coverage without an
install: `mise run kitchen:test` (`tests/cleanup.rs`: the rules as a table under
the framework's clock, report against act, the unpushed-work guard at the
delete, a delete that waited in the queue, unreadable activity, admins, the
scheduler; `tests/work_check.rs`: the work check against real git) and `go test ./internal/incusx ./internal/cli -run
'KitchenEnvironmentCarriesCleanup|KitchenDeployTakesCleanupsModeAndWaits'`.

**How a Box looks idle without waiting days.** Cleanup's waits are deploy
settings and may be fractions. The phase deploys again with waits of seconds
and a schedule far away, and deploys again with the defaults at its end. The
scheduler starts one run of its own within a minute of the first switch away
from `off`, because none has run yet; after that only the runner's runs happen. Cleanup stays `off` in the deploy: the
runner switches it on the page as a Kitchen admin.

```bash
# The same deploy command as Phase 18, plus:
#   --cleanup off --cleanup-idle-days 0.00002 --cleanup-closed-days 0.00002 \
#   --cleanup-stopped-days 1 --cleanup-every-hours 100000
# idle and closed are 2 seconds, stopped is a day.
B=e2e-kitchen-kitchen-7
admin() { curl -sS -c admin.jar -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=$ADMIN \
  -d read=$ORG/kitchen -d issues=$ORG/kitchen#7 "$@" "$K/auth/simulate" >/dev/null; }
cleanup() { curl -sS -b admin.jar "$K/cleanup" | sed 's/&quot;/"/g; s|\\/|/|g'; }
mode() { as admin.jar -X PUT -d mode=$1 "$K/cleanup/mode"; }
run() { as admin.jar -X POST "$K/cleanup/runs"; until cleanup | grep -q '"running":false'; do sleep 2; done; }
admin
launch 7   # Phase 19's launch: the Box exists and runs. Wait for its job to end.
```

| Step | PASS criteria |
|---|---|
| **26a** the deploy's settings, and a fresh Kitchen is off | `/etc/kitchen/env` on the Kitchen's Machine has `KITCHEN_CLEANUP="off"`, `KITCHEN_CLEANUP_IDLE_DAYS="0.00002"`, `KITCHEN_CLEANUP_STOPPED_DAYS="1"`, `KITCHEN_CLEANUP_CLOSED_DAYS="0.00002"`, `KITCHEN_CLEANUP_EVERY_HOURS="100000"`. `cleanup` has `"component":"Cleanup/Show"`, `"mode":"off"`, `"can_administer":true`, `"runs":[]` |
| **26b** only a Kitchen admin changes it | with Phase 19's `jar` (not an admin): `page $K/cleanup` has `"can_administer":false`; `as jar -X PUT -d mode=act $K/cleanup/mode` and `as jar -X POST $K/cleanup/runs` print `403`; `cleanup` still has `"mode":"off"` |
| **26c** report changes nothing | `mode report` prints `303`; `cleanup` has `"mode":"report"` and `"mode_set_by":"<ADMIN>"`. `sleep 3; run`. `cleanup` has a newest run with `"mode":"report"`, `"state":"checked"`, a note `"machine":"<B>","what":"would stop"`, and under `"boxes"` the row of `$B` with `"action":"stop","is_due":true`. `sc ls --json $P` still shows `$B` `running`, and `page $K/` shows no new job for it |
| **26d** work that was not pushed is kept | `sc connect -q $P/$B -- 'git init -q ~/e2e-work && git -C ~/e2e-work -c user.name=e2e -c user.email=e2e@example.dev commit -q --allow-empty -m unpushed'`. `mode act; run`. The newest run has `"what":"stopped"` for `$B` with a `why` ending `it holds work that was not pushed, so it is kept`; `sc ls --json $P` shows `$B` `stopped`. Sign in again with the issue closed (`admin -d closed=$ORG/kitchen#7`), `sleep 3; run`: the run's summary is `1 Box: nothing to do.` (more Boxes: no note for `$B`), `sc ls` still lists `$B`, and its row has `"action":"keep","why":"it holds work that was not pushed"` |
| **26e** a clean Box is stopped, then deleted once its issue is known closed | `launch 7` (wait for the job), then `sc connect -q $P/$B -- 'rm -rf ~/e2e-work'`. `admin; sleep 3; run`: `"what":"stopped"` with a `why` ending `its work is pushed`. `sleep 3; run` as the admin who sees the issue open: nothing for `$B`, its row has `"action":"delete"` and `"is_due":false` (the wait is a day). `admin -d closed=$ORG/kitchen#7; run`: `"what":"delete started"` with `its issue closed` in the `why`. Poll the job page it names until `"state":"done"`: six phases. `sc ls --json $P` no longer lists `$B`, and `page $K/` lists its archive |
| **26f** the delete asks the Box again | `launch 7`, wait, `admin; sleep 3; run` (stopped, work pushed). Then outside the Kitchen: `sc start $P/$B`, the `git init … commit` of 26d, `sc stop $P/$B`. `admin -d closed=$ORG/kitchen#7; sleep 3; run`: `"what":"delete started"`. Its job ends `"state":"failed"` with `The Box holds work that was not pushed, so Cleanup did not delete it. It stays.`; `sc ls --json $P` lists `$B` `stopped`; `page $K/` lists no new archive for it |
| **26f2** a queued delete obeys the mode, and a used Box waits again | `launch 7`, wait, `admin; sleep 3; run` (stopped, work pushed). Outside the Kitchen: `sc start $P/$B`, `sc connect -q $P/$B -- 'mkdir -p ~/.claude/projects/-e2e && echo "{}" > ~/.claude/projects/-e2e/later.jsonl'`, `sc stop $P/$B`. `admin -d closed=$ORG/kitchen#7; sleep 3; run`: `"what":"delete started"`; its job ends `"state":"failed"` with `Someone used the Box after it was stopped, so Cleanup did not delete it. It stays.`; `sc ls --json $P` lists `$B` `stopped` |
| **26g** a Box that cannot be read is kept | `launch 7`, wait, then make its T3 port answer something that is not T3: `sc connect -q $P/$B -- 'systemctl --user stop t3 2>/dev/null; nohup python3 -m http.server 3773 >/dev/null 2>&1 &'`. `admin; sleep 3; run`: no note for `$B`, `sc ls` shows it `running`, and its row has `"action":"keep"` with a `why` starting `its activity could not be read` |
| **26h** the scheduler runs it | deploy again with `--cleanup-every-hours 0.01` and the rest as above, `mode report`, and wait up to three minutes: `cleanup` shows a run with `"by":null`. `systemctl list-timers kitchen-scheduler.timer` on the Kitchen's Machine shows the timer |
| **26i** back to normal | `mode off`; deploy again without the `--cleanup*` flags: `/etc/kitchen/env` has the defaults (`off`, `3`, `30`, `7`, `24`) and `cleanup` still has `"mode":"off"`, set by `$ADMIN`. `sc delete $P/$B --yes` |

Not covered by the runner: activity read from a real T3 (a simulated launch
stops before T3 starts, so the runner's Boxes are measured by launch, pairing
and transcripts, the `T3: down` path) and a real closed issue asked with a real
token. Both are covered by the feature tests with fakes only.

## Phase 27 — Kitchen: a Box has its own HTTPS hostname (#260) ✅ runner 27a PASS 2026-12-05 on `6f72170`, 27b to 27g skipped; ⚠️ gutemine by hand, in part (27b, 27d to 27f, 2026-12-06)

A Kitchen deployed with `--launch-domain` claims a Project Domain for its
Launch Project and sets the Launch Project to `sidecar` routing (Phase 35), so
every Box carries the Machine Public Hostname `<box>.<launch domain>`, served by
the tenant sidecar with the Launch Project's certificate. The Kitchen creates
every Box with `sc create --port 3773`, so that name reaches T3. The Box's step
`ports` opens T3's port and 8000 to 8999 with `sc-port open`, and the port name
`<port>-<box>.<launch domain>` reaches an open port (`images/box/README.md`,
"The Box's HTTPS names"). There is no router on the Box any more. Feature
coverage without an install: `go test ./internal/cli -run 'KitchenDeploy.*LaunchDomain|PublicHostnames'`,
`mise run kitchen:test` (`tests/box_hostnames.rs`) and `images/boxtest/tools.sh`
(the step `ports`).

27a runs on every Kitchen. 27b needs a Public DNS Zone and an operator login. 27c to 27g need the `pdz` credentials of Phase 12
(`SANDCASTLE_E2E_CLOUDFLARE_TOKEN`, `SANDCASTLE_E2E_PUBLIC_DNS_ZONE`, an install
deployed with the staging `--acme-directory`) and are scripted:
`SANDCASTLE_E2E=1 KITCHEN_E2E_LAUNCH_DOMAIN=<domain> scripts/e2e-kitchen-hostnames.sh`.
Without the credentials the script prints `SKIP:` and exits 0, never a failure.
27f and 27g also need a Box whose Launch ended done (kitchen-mock, not simulated
GitHub): pass `KITCHEN_E2E_T3=1`, else the script skips them. Staging
certificates are not browser-trusted; the checks read the issuer, not trust.

| Step | What the runner does | PASS criteria |
|---|---|---|
| **27a** no Project Domain | Phase 19 on a Kitchen deployed without `--launch-domain`, Launch Project without a domain | The launch is not refused. With kitchen-mock the job ends `done`, `page $K/jobs/<id>` has `"links":{…"hostname":null…}` and a `pairing_url` on `http://<private IP>:3773`, and the phase 5 lines hold `The Box has no public hostname: the Launch Project has no Project Domain.` A Box with a hostname whose default port is not 3773 (created before the Kitchen passed `--port 3773`) gets the same private links and the line `The Box has the hostname …, but it was created before T3's port was its default port` |
| **27b** deploy claims the domain | `sc-adm kitchen deploy … --launch-domain kb-$RUN.$ZONE` as a logged-in member | exits 0, `Changed:` names `project domain kb-$RUN.$ZONE`; the new claim starts on `sidecar-only` (#376), so the deploy does not flip it and `Changed:` names no `project routing` (on an install deployed with `--default-project-routing=machine` it names `project routing sidecar` and stderr holds `routing <launch project> through the tenant sidecar (ADR-0037)`), and the output ends with the line `Box hostnames: https://<box>.kb-$RUN.$ZONE for T3 and https://<port>-<box>.kb-$RUN.$ZONE for a port the Box opens, served by the tenant sidecar`. `sc ls -l` at the tenant shows the Launch Project with that domain. The same deploy again prints `Nothing changed.` before that line. Without `sc login` the deploy with `--launch-domain` exits non-zero naming `sc login` and creates nothing |
| **27c** the Box's name | launch issue 7 (Phase 19), then the script | `sc ls --json $P/e2e-kitchen-kitchen-7` has `publicHostnames` holding `e2e-kitchen-kitchen-7.kb-$RUN.$ZONE` |
| **27d** DNS | the script | `sc project routing <launch project> --json` reads `sidecar` or `sidecar-only`, and the name resolves at a public resolver to the tenant sidecar's bridge address, not to the Box's `privateIP` |
| **27e** certificate | the script | the tenant sidecar serves a staging certificate with `DNS:*.kb-$RUN.$ZONE` for the name |
| **27f** T3 | the script, `KITCHEN_E2E_T3=1`; then the runner reads the job page | The script: `https://<box>.kb-$RUN.$ZONE/` answers `200` from T3. The runner, not the script: the launcher's `page $K/jobs/<id>` has `links.pairing_url` starting `https://<box>.kb-$RUN.$ZONE/pair#` and `links.hostname` the name, and phase 5 holds `The Box's T3 is at https://<box>.kb-$RUN.$ZONE, and a port it opens at https://<port>-<box>.kb-$RUN.$ZONE` |
| **27g** a port | the script, `KITCHEN_E2E_T3=1` | the script starts a server on the Box bound to `127.0.0.1:8766`, the loopback address the forwarder proxies to (ADR-0037). `https://8766-<box>.kb-$RUN.$ZONE/`, a port in the range the Box opened, answers `200` from it, and `https://9766-<box>.kb-$RUN.$ZONE/`, a port the Box did not open, does not answer `200`. The script stops the server again |

## Phase 28 — Kitchen: `sc connect <target>` from a terminal (#268) ✅ runner PASS 2026-12-05 on `6f72170`, 28g and 28l in part; ⚠️ not run on an install

Run after Phase 19, on the same Kitchen, with the same `K`, `ORG`, `P`.
`R` is the Sandcastle remote `sc` uses (`sc remote list`). The runner needs no
browser: `sc` prints the approval link and its code on stderr, and the
simulated sign-in approves it by the code. Feature coverage without an
install: `go test ./internal/cli -run 'ConnectTarget|LaunchTarget|KitchenSignOut|ConnectWithAMachine'`,
`go test ./internal/authapp -run TenantsAPI`, and `mise run kitchen:test`
(`tests/cli.rs`, `tests/database.rs`).

With simulated GitHub the Box gets a simulated token and its launch fails in
phase 4, as in 19d; steps 28c to 28f then check the failure message instead
of a shell on the Box. With kitchen-mock the launch ends `done`.

```bash
approve() {  # $1: the file sc writes its stderr to; approves the code it shows
  until code=$(grep -oE '[A-Z0-9]{4}-[A-Z0-9]{4}' "$1" | tail -1); [ -n "$code" ]; do sleep 1; done
  curl -sS -o /dev/null -w '%{http_code}\n' -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login=e2e-kitchen \
    -d read="$ORG/kitchen" -d issues="$ORG/kitchen#7" -d cli_code="$code" "$K/auth/simulate"
}
token_file=~/.config/sandcastle/$R/kitchen-token.json
```

| Step | PASS criteria |
|---|---|
| **28a** the Auth App names the Kitchen | `curl -sS -H "Authorization: Bearer <auth_token from ~/.config/sandcastle/config.yml>" https://<auth hostname>/api/tenants` has `"kitchen":{"url":"$K","member":true}`. On an install without a Kitchen (before Phase 18) the answer has no `"kitchen"`, and `sc c $ORG/kitchen#7` exits 1 with `this install has no Kitchen` |
| **28b** machine names unchanged | `sc c -q <a machine of the tenant> -- echo ok` prints `ok`, as before Phase 18. `sc c web/x` and `sc c 7` are Launch Targets; `sc c web` is not |
| **28c** first run signs in | `sc c -q $ORG/kitchen#7 -- 'git -C ~/kitchen rev-parse --abbrev-ref HEAD' 2>err &`, then `approve err` prints `302` or `303`. `err` soon holds `Signed in to the Kitchen as e2e-kitchen.` and `Launching Box e2e-kitchen-kitchen-7.`, then the phases as `== N. name` lines. `stat -c %a $token_file` prints `600` |
| **28c1** the link carries the code | `err` has `open $K/cli?code=<code>` and `and approve if it shows the code <code>.`. In a browser signed in to the Kitchen that link shows the form with `<code>` filled in, and the sign-in stays pending until Approve is pressed; `$K/cli?code=junk` shows an empty field. Feature coverage: `tests/cli.rs` `the_link_fills_in_the_code_and_approves_nothing_by_itself`, `a_guest_who_follows_the_link_comes_back_to_the_filled_in_code`, and `go test ./internal/cli -run TheSignInOpensTheLink` |
| **28d** launch and connect | With kitchen-mock: the job ends `done` and the command prints `issues/7`. With simulated GitHub: it exits 1 with `the launch of Box e2e-kitchen-kitchen-7 failed` and `$K/jobs/<id>` |
| **28e** a second run connects at once | With kitchen-mock: the same command again prints `issues/7`, and its stderr has no `Sign in` and no `Launching` |
| **28f** a new Box within the hour asks nothing, after it asks for GitHub access again | Within an hour of the approval in 28c: `sc c -q $ORG/kitchen -- true 2>err2` launches the Box with no code on stderr. More than an hour after the last approval: `sc c -q $ORG/kitchen#9 -- true 2>err3 &` prints `needs your GitHub access once more` and a new code; `approve err3`. The launch starts with the same token: `$token_file` is unchanged. Feature coverage: `tests/cli_grant.rs` `a_launch_leaves_the_grant_for_the_next_launch_and_the_reads`, `the_grant_ends_with_its_hour_and_a_launch_and_a_read_then_answer_428` |
| **28g** a non-member is told why | As a Sandcastle user without Tenant Access to the Kitchen's Shared Tenant: `sc c $ORG/kitchen#7` exits 1, its message names Tenant Access and `$K/go?url=`, and it prints no approval link |
| **28h** sign-out revokes | `old=$(jq -r .token $token_file); sc kitchen sign-out` prints `Signed out of the Kitchen at $K`; the file is gone; `curl -sS -o /dev/null -w '%{http_code}' -H "Accept: application/json" -H "Authorization: Bearer $old" -X POST -d '{"target":"x/y"}' $K/api/cli/launches` prints `401` |
| **28i** a bare number in a clone | In a clone whose `origin` is `<GITHUB_URL>/$ORG/kitchen`, `sc c -q 7 -- true` asks the Kitchen for `$ORG/kitchen#7` (with kitchen-mock: connects at once after 28e) |
| **28j** typed code, not a link | `curl -sS -X POST -H 'Accept: application/json' -d '{"name":"x"}' -H 'Content-Type: application/json' $K/api/cli/sign-ins` answers `"url":"$K/cli"` with no code in it. Signed in in a browser, `$K/cli` asks for the code; a wrong one is answered with the form again |
| **28l** a poll needs no write, and a failed poll does not end the command ✅ runner `ct-l` PASS 2026-12-05 on `6f72170`, under disk load; the `last_used_at` part not checked | On `KM`: `sqlite3 /var/lib/kitchen/data/kitchen.sqlite 'pragma journal_mode'` prints `wal`, and `kitchen.sqlite-wal` is beside the file. During a launch that `sc c` follows (28c or 28f), `systemctl restart kitchen-web` on `KM`: sc's stderr gets one line `The Kitchen failed a request (…). Asking again for up to 2m0s.`, then the rest of the log with no line missing or repeated, and the command ends as in 28d. `journalctl -u kitchen-web -u kitchen-queue` over the whole phase has no `the SQLite database is locked` and no `update cli_tokens set last_used_at` slower than a second; `select last_used_at from cli_tokens` changes at most once a minute while sc polls. Run it once more with the host under I/O load (the load of the run that found it: other suites building images beside it) |
| **28k** cleanup | `sc delete $P/e2e-kitchen-kitchen-7 --yes`, `sc delete $P/e2e-kitchen-kitchen --yes` |

## Phase 29 — Kitchen: a summary of each deleted Box in the brain (#267) ✅ runner PASS 2026-12-05 on `6f72170`, 29e in part; ⚠️ gutemine by hand, in part (29f, 2026-12-06)

Runs with Phase 25 against `kitchen-mock` (`internal/e2e/kitchenmock`, branch
`kitchen/mocks`) standing in for the model and the brain. `M` is the mock's
plain-HTTP URL as the Kitchen's Machine reaches it. The mock's seed sets
`"brain": {"token": "e2e-brain-token"}` and `"model": {"reply": "## Result\n\nThe agent did the e2e work.", "api_key": "e2e-model-key"}`.
Never point these flags at a real brain or model provider. Feature coverage
without an install: `mise run kitchen:test` (`tests/brain.rs`: the page and the
repository's page are written and linked, token shapes, private addresses and
the Kitchen's own secrets never leave the Kitchen, a failed attempt is
recorded and tried again, the last one gives up and the archive says so, a cut
model answer and a refused page are failures, a Box without a session needs no
model, two Boxes of one name deleted on one day get a page each and a page tried
again keeps its slug, and without the settings no job is queued and no page shows a trace) and
`go test ./internal/incusx ./internal/cli -run 'KitchenEnvironmentCarriesTheBrainSummaries|KitchenDeployTakesTheBrainSummaries|KitchenDeployWithoutBrainSettings'`.

```bash
printf e2e-brain-token > brain-token; printf e2e-model-key > model-key
sc-adm kitchen deploy <Phase 18's flags> --brain-url "$M" --brain-token-file brain-token \
  --summary-model-url "$M" --summary-model-key-file model-key --brain-page-url "$M/_mock/pages?slug="
```

| Step | PASS criteria |
|---|---|
| **29a** off without settings | Before the deploy above, on Phase 25's Kitchen without brain flags: 25d leaves `curl -sS $M/_mock/pages` and `curl -sS $M/_mock/model` empty, and `page $K/archives/<a>` has no `"brain"` key. The deploy's `/etc/kitchen/env` has `KITCHEN_BRAIN_URL=""` |
| **29b** status keeps the secrets | after the deploy above, `sc-adm kitchen status` and `sc-adm kitchen status --output json` contain neither `e2e-brain-token` nor `e2e-model-key`. `/etc/kitchen/env` has `KITCHEN_BRAIN_URL="$M"` and `KITCHEN_SUMMARY_MODEL="claude-sonnet-5-5"`; `journalctl -u kitchen-web -u kitchen-queue` contains neither secret |
| **29c** a deleted Box gets a page | launch a Box for issue 7 again (19c), write a session into it as in 25a with a prompt that holds `ghp_e2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2E` and `10.11.12.13`, and delete it (25d). Within a minute `curl -sS $M/_mock/model` lists one call with model `claude-sonnet-5-5` whose last user message holds `e2e archive prompt`, and `[secret]` and `[private address]` in place of the token and the address. `curl -sS $M/_mock/pages` lists `boxes/<org>/kitchen/e2e-kitchen-kitchen-7-<UTC day>` with `source_id` `sessions`, its content holds `## Result`, `record: "box-run"` and a link to `$K/archives/<a>`, and then `repos/<org>/kitchen`, whose table links `[[boxes/<org>/kitchen/e2e-kitchen-kitchen-7-<UTC day>]]`. Neither the model call nor a page holds the token or the address |
| **29d** the archive links to the page | `page $K/archives/<a>` has `"brain":{"state":"written",…,"slug":"boxes/<org>/kitchen/e2e-kitchen-kitchen-7-<UTC day>"` and `"url":"$M/_mock/pages?slug=boxes/…"` |
| **29f** a second Box of the name on the same day gets its own page | on the same UTC day as 29c, with the right token deployed, launch a Box for issue 7 again and delete it. `curl -sS $M/_mock/pages` lists `boxes/<org>/kitchen/e2e-kitchen-kitchen-7-<UTC day>-2` beside 29c's page, whose content still links to 29c's archive. `repos/<org>/kitchen` links each of the two once, and `page $K/archives/<new a>` has `"slug":"boxes/<org>/kitchen/e2e-kitchen-kitchen-7-<UTC day>-2"` |
| **29e** a failure is retried and given up (slow, about 12 minutes) | redeploy with a brain token file that holds `wrong-token`, launch and delete the Box again. `page $K/archives/<new a>` soon shows `"brain":{"state":"pending"`, `"tries":1` and an `"error"` with `HTTP 401`, and no `"url"`. About a minute later `"tries":2`, about ten minutes after that `"state":"failed"` with `"tries":3`. `curl -sS "$M/_mock/requests?kind=brain"` shows three `initialize` calls answered `401`, and the error, the page and the journal never contain `wrong-token`. Redeploy with the right token afterwards |

## Phase 30 — Kitchen: its own GitHub App (#277) ✅ runner PASS 2026-12-05 on `6f72170`; ⚠️ gutemine by hand, in part (30a, 30f, 30g, 2026-12-06 and 2026-12-07)

Needs kitchen-mock (`cmd/kitchen-mock`, `internal/e2e/kitchenmock/README.md`)
in place of GitHub: nothing in this phase may reach the real GitHub, and no
step needs a browser. The Kitchen is deployed **without** `--github-client-id`
and **without** `--simulate-github-token`, with `GITHUB_URL` pointing at the
mock (deploy has no flag for it; the runner adds the line to
`/etc/kitchen/env` and restarts the units) and the mock's CA trusted on the
Kitchen's Machine. `K` is the Kitchen's address, `M` the mock's, `ORG` the
mock's organization, `KM` the Kitchen's Machine.

The same steps run without an install against a built binary:
`scripts/kitchen-github-app-check.sh bin/kitchen <kitchen-mock binary>`.
Feature coverage: `mise run kitchen:test` (`tests/github_app/`), and
`go test ./internal/incusx ./internal/cli -run Kitchen`.

```bash
code() { curl -sS -o /dev/null -w '%{http_code}' "$@"; }
to() { curl -sS -o /dev/null -w '%{redirect_url}' "$@"; }
page() { curl -sS "$@" | sed 's/&quot;/"/g; s/&amp;/\&/g; s|\\/|/|g'; }
```

| Step | PASS criteria |
|---|---|
| **30a** deploy prints the link | `sc-adm kitchen deploy … --output json` (no client, no simulate token) has `githubAppSetupUrl` = `$K/setup/github-app?token=…`; the text output says `GitHub App: not set up yet`. Call it `LINK`. A second deploy prints a different link, and `code "$FIRST_LINK"` is then `403`. A deploy prints the link only while the Kitchen has no App, and nothing in the Kitchen removes one, so the runner's `app-a` first deletes the App that `mock-app` stored (its rows and its cached tokens, with the units stopped) and resets the mock (#503) |
| **30b** a stranger cannot set up | `code $K/setup/github-app`, `code "$K/setup/github-app?token=guess"` and `code "$K/setup/github-app/callback?code=x&state=y"` each print `403`. `to $K/auth/github/redirect` prints `$K/` (no App yet), and `curl -sS $M/_mock/apps` is `[]` |
| **30c** the link opens once | `to -c jar "$LINK"` prints `$K/setup/github-app` (no token in the address). `code "$LINK"` then prints `403` |
| **30d** manifest to GitHub and back | `page -b jar -c jar $K/setup/github-app` has `"step":"offer"`, an `"action"` starting `$M/organizations/$ORG/settings/apps/new?state=` and a `"manifest"`. POST the manifest to the action (`curl --data-urlencode manifest@manifest.json "$ACTION"`): the redirect is `$K/setup/github-app/callback?code=…&state=…`. `code` of that address without the jar prints `403`; with `-b jar -c jar` it redirects to `$K/setup/github-app`, whose page now has `"step":"created"` |
| **30e** what GitHub and the Kitchen hold | `curl -sS $M/_mock/apps` lists one App whose `webhook_url` is `$K/api/github/webhook`. On `KM`, `grep -ac` of the App's `client_secret`, `webhook_secret` and `BEGIN RSA PRIVATE KEY` in `/var/lib/kitchen/data/kitchen.sqlite*` and in `journalctl -u kitchen-web` each print `0`. `sc-adm kitchen deploy …` again prints **no** link and `Nothing changed.`; `code $K/setup/github-app` prints `403` |
| **30f** sign-in with the stored App | `curl -sS -L -b jar2 -c jar2 -o /dev/null -w '%{url_effective}' $K/auth/github/redirect` ends at `$K/`, and `page -b jar2 $K/` names the mock's seed person. `$M/_mock/requests` shows `POST /login/oauth/access_token` with the stored App's `client_id` and a `code_verifier` |
| **30g** status page | `page -b jar2 $K/admin/github-app` (the seed person is in `--admins`) has `"sign_in":"stored"`, one installation on `$ORG`, `"missing":[]`, and none of the App's secrets. Without a jar the address redirects to sign-in; with a signed-in non-admin it is `403` |
| **30h** webhooks | `curl -sS -H 'content-type: application/json' -d '{"event":"issues","action":"closed","repository":"'$ORG'/widgets","number":1}' $M/_mock/webhooks` reports the Kitchen's status `200`; the same with `"badly_signed":true` reports `401`. With a Box for that issue (Phase 19 on this Kitchen), `page -b jar2 $K/` shows the Box with `"target_state":"closed"` after the first delivery and unchanged after the second |
| **30i** the App's own token | On `KM`, `kitchen github-app:target-state $ORG/widgets 1` (run as the service user with the unit's environment, as deploy runs `migrate`) prints `closed <title>` after `POST $M/_mock/issue` closed it. `$M/_mock/requests` shows `POST /app/installations/<id>/access_tokens` by `app:<id>` answered `201`, with `repositories: ["widgets"]` and read-only `permissions`, and the issue read by `installation:<id>`, not by a person |
| **30j** an upgrade keeps a client | On a second Kitchen (or after `sc-adm kitchen destroy`), deploy with `--simulate-github-token`, then deploy again with no sign-in flag: `Nothing changed.`, no link, `sc-adm kitchen status` still shows `GitHub: SIMULATED`. Deploy with `--own-github-app`: the status no longer says SIMULATED and a setup link is printed |

Not covered here, and why: the real GitHub's manifest page and its "Create
GitHub App" confirmation (the mock creates at once), an App name that is
taken, and the `installation` webhooks (the mock sends none). Those need one
manual run against a real organization.

## Phase 31 — Kitchen: the Box list carries the terminal, stop, delete and archives (#261 with #262 and #265) ✅ runner `delete-e` (31a) PASS 2026-12-05 on `6f72170`, 31b not run; ⚠️ not run on an install

Run after Phase 25 (delete) on the same Kitchen. Feature coverage without an
install: `mise run kitchen:test` (`tests/delete.rs`).

| Step | Command | PASS |
|---|---|---|
| **31a** the Deleted view | `page "$K/?view=deleted"` as the launcher and as the reader | `"component":"Dashboard"`, `"view":"deleted"`, and `"archives":[{"id":<a>,…,"machine":"e2e-kitchen-kitchen-7"`, the archive of 25e. As the stranger: `"archives":[]` |
| **31b** the work note | after a stop through the Kitchen, `page "$K/?view=mine"` as the launcher | the row has `"work":"clean"` or `"work":"not_pushed"` |

## Phase 32 — Kitchen: what the slices share after the third integration (#263 with #265, #267, #262, #266 with #277) ⚠️ no runner step (the Kitchen's feature tests only); not run on an install

Continues Phases 20 to 30 on the same Kitchen. **PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **32a** an archived session is redacted | write a session as in 25a whose prompt holds `ghp_e2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2Ee2eE2E` and `10.11.12.13`, delete the Box (25d). `page $K/archives/<a>/sessions/e2e-session` has `[secret]` and `[private address]` and neither value. The download of 25f still holds both: `zstd -dc a.tar.zst \| grep -c ghp_e2e` is not `0` |
| **32a2** an archived session loses a value the Kitchen holds (#296) | as an admin of `$ORG/kitchen`, set the repository secret `E2E_KNOWN` to `archive prompt`, words of the session of 25a. `page $K/archives/<a>/sessions/e2e-session` has `"text":"e2e [secret]"` and does not contain `archive prompt`; `sc box archive session <a> e2e-session` prints the same. The download of 25f still holds the words. Remove the secret, and the page shows `e2e archive prompt` again: the Box was never given that value, and a value the Kitchen no longer holds is hidden by its shape only |
| **32b** the launcher keeps their Box without read access | sign in as the launcher with `read=` naming another repository only (`curl -c jar … /auth/simulate -d login=$LAUNCHER -d read=$ORG/other`). `page $K/boxes/$B/terminal` has `"component":"Boxes/Terminal"` and `page $K/boxes/$B/sessions` has `"component":"Boxes/Sessions"`. A second person signed in the same way gets `404` on both |
| **32c** a scheduled Cleanup run learns a closed issue | on a Kitchen with its own GitHub App installed on `$ORG` (Phase 30) and Cleanup in `act` with `--cleanup-every-hours 0.01`: stop a clean Box as in 26e, close its issue on the mock GitHub, and wait for a run with `"by":null`. With `--cleanup-closed-days` over, that run has `"what":"delete started"` for `$B` with a `why` naming the closed issue. On a Kitchen without an App the same scheduled run leaves the Box (Cleanup's 26e) |
| **32d** a GitHub that fails hides other people's rows | against the mock GitHub, signed in as `bob`, with a Box of `alice` in a repository `bob` reads: make the mock answer `502` for `/repos/…`. `page $K/?view=others` and `page $K/jobs` are `200`, hold no row of `alice`, and have `"github_error":"GitHub did not answer, so what other people launched in some repositories is not shown."`. `page "$K/?view=mine"` still lists `bob`'s own Boxes with `"github_error":null` |
| **32e** my Boxes need no GitHub token | with simulated GitHub, launch a Box (the launch takes the token out of the session), then `page "$K/?view=mine"` is `200` with the Box and is no redirect. `page $K/?view=deleted` is `200` while every archive is the person's own |
| **32f** a later pairing link is on the Box's hostname | on a Box whose hostname answers (Phase 27), `curl -b jar -X POST $K/boxes/$B/pairing`, then `page $K/boxes/$B/pairing` has `"pairing_url":"https://$B.<Project Domain>/pair#token=…"`, and its `"app_link"` is `t3code://pair?pairingUrl=https%3A%2F%2F$B.<Project Domain>%2Fpair%23token%3D…`, the same link (#410). The hostname is used because the Box's default port is T3's 3773 (`sc ls --json` lists `defaultPort` `3773`). On a Box whose default port is another, as on a Box created before the Kitchen passed `--port` (or after `incus config set <box> user.sandcastle.v2.default-port 3000` as admin), the next link is `http://<private IP>:3773/pair#token=…` |
| **32g** Cleanup's delete keeps a Box it cannot read | stop a clean Box as in Phase 26 and let its wait pass. Before the run that deletes it, make its T3 port answer something that is not T3 at boot (`sc connect -q $P/$B -- 'systemctl --user disable --now t3 2>/dev/null; printf "[Unit]\n[Service]\nExecStart=python3 -m http.server 3773\n[Install]\nWantedBy=default.target\n" > ~/.config/systemd/user/not-t3.service; systemctl --user enable not-t3'`, then `sc stop`). The run has `"what":"delete started"`; the delete job ends `failed` with `The Box's activity could not be read, so Cleanup did not delete it`, its log has `its activity could not be read:`, `sc ls` shows `$B` `stopped`, and no archive was made |
| **32h** a QR code for a phone (#410) | by hand, in a browser, on a Box whose hostname answers (Phase 27): press **New pairing link** on `$K/boxes/$B/pairing`, and launch a Box and stay on its job page as the launcher. Both pages show a QR code beside the links, captioned "Scan with your iPhone (it must be on the tailnet)". The browser's network panel shows no request carrying the link while the code is drawn; the QR library (`uqr`) is a chunk of its own, fetched from the Kitchen on those two pages only. Scan it with the camera of an iPhone whose Tailscale app is connected to the tenant's tailnet: Safari opens `https://$B.<Project Domain>/pair#token=…` and T3 pairs with that Box. Leave the page open: after the minutes it named, the links and the code are gone without a reload. As a person who sees the Box and does not reach it (23h), the page shows neither. **PASS without an install:** `cargo test --test box_list --test box_hostnames` (the `links.pairing_url` the code is drawn from), `npm run types:check` and `npm run check` in `kitchen/` |

## Phase 33 — Kitchen: `sc` commands for the web pages (#302) ⚠️ not run on the runner; ⚠️ gutemine by hand, in part (2026-12-06, 2026-12-07); the rest needs a person

**Status.** The VM runner has not run these steps. On gutemine they ran by
hand, as `thieso2`, a Kitchen admin and the only person. On 2026-12-06 from
19:17 to 19:19 UTC, on Kitchen `6d70129`, `sc kitchen status` signed in
through the browser, and `sc box launch`, `sc box pair`, `sc box stop` and
`sc box delete --yes` ran for the repository target `moyn-dev/sandcastle-incus`.
On 2026-12-07 from 13:29 to 13:45 UTC, on Kitchen `e0a0440` with `sc` built
at `e0a0440`, only commands that change nothing ran. No Box existed then. A
new Box needs an approval in a browser once the last one is an hour old, and
so does every command that needs the person's GitHub grant then: `sc kitchen status` answered `"github":"needed"`.
A step with bob, a reader or a second person needs a second account.

| Step | gutemine | Needs a person |
|---|---|---|
| `cli-list-a` | 2026-12-07: `sc box list --json` exit 0 with `"boxes":[]`. `sc box list` printed `You have no Boxes.` The page not compared | a Box, and the page |
| `cli-list-b` | 2026-12-07: `sc box show thieso2-sandcastle-incus --json` exit 1 with the Kitchen's `404`: the Box is deleted | a Box |
| `cli-list-c` | 2026-12-07: `sc box list --others --json` exit 0, empty | bob |
| `cli-list-d` | 2026-12-07: `sc box list --deleted --json` exit 0, archives 3, 2 and 1, newest first. The page not compared | the page |
| `cli-life-a` | 2026-12-06: `sc box launch moyn-dev/sandcastle-incus` started job 6, which ended `done` in 58 s. A repository target, not an issue. stdout and `sc ls` not recorded | an issue target |
| `cli-life-b` | 2026-12-06: `sc box stop` ran job 7, one phase `stop`, `done`. The Box's `work` not recorded | |
| `cli-life-c` | not run | bob |
| `cli-life-d` | 2026-12-06: `sc box delete --yes` ran job 8, six phases all `done`, and left archive 3. 2026-12-07: `sc box delete no-such-box </dev/null` exit 1 with `refusing to delete Box no-such-box without --yes` | |
| `cli-pair-a` | 2026-12-06: `sc box pair` ran. Its result is not recorded | a Box |
| `cli-pair-b` | 2026-12-07: `sc box pair no-such-box` exit 1 with the Kitchen's `404`. Not bob's refusal | bob |
| `cli-pair-qr` | not run | a Box, and a phone on the tailnet to scan the code |
| `cli-sess-a` to `cli-sess-c` | 2026-12-07: `sc box session list no-such-box` exit 1 with the Kitchen's `404` | a running Box with a session |
| `cli-sess-d` | not run | bob |
| `cli-arch-a` | 2026-12-07, as the launcher: `sc box archive show 3 --json` exit 0, `"download":true`, no sessions. `sc box archive show 2` has two sessions. `sc box archive session 2 <session> --json` exit 0 with three entries (`prompt`, `reply`, `cost`) and no GitHub token shape. `sc box archive show 999999` exit 1 with `there is no such archive or session, or it is not yours to read or download`. The download did not run: it writes the unredacted archive to disk | the download, and an archive with a planted token |
| `cli-arch-b`, `cli-arch-c` | not run | a reader, bob |
| `cli-job-a` | 2026-12-07: `sc kitchen job list --json` exit 0, jobs 8 to 1 under `past`. The page not compared | the page |
| `cli-job-b` | 2026-12-07: `sc kitchen job show 6 --json` exit 0, `kind` `launch`, `state` `done`, five phases all `done`, 1114 lines. `--follow` not run | the page |
| `cli-job-c` | 2026-12-07: `sc kitchen job show 999999 --json` exit 1 with `There is no such thing, or you may not see it.`, as alice, not bob | bob |
| `cli-secret-a` to `cli-secret-c` | 2026-12-07: `sc kitchen secret unset E2E_NO_SUCH --repo moyn-dev/sandcastle-incus </dev/null` exit 1 with `refusing to remove a secret's value without --yes`. `sc kitchen secret list --repo moyn-dev/sandcastle-incus` asked for a GitHub grant renewal in the browser, and was stopped | the grant; set, list and unset |
| `cli-secret-d` | not run | bob |
| `cli-cleanup-a` | 2026-12-07: `sc kitchen cleanup show --json` exit 0, `"mode":"report"`, `"can_administer":true`, no Boxes, one run. The page not compared | the page |
| `cli-cleanup-b` | 2026-12-07: `sc kitchen cleanup set-mode act </dev/null` exit 1 with `refusing to turn Cleanup on without --yes`. `set-mode report` not run: it changes state | |
| `cli-cleanup-c` | not run: it starts a run | |
| `cli-cleanup-d` | not run | bob |
| `cli-status-a` | 2026-12-07: `sc kitchen status --json` exit 0, `"login":"thieso2"`, `"kitchen_admin":true`, `"github":"needed"`, and `version` `0.26.2-220-ge0a0440`, the one `/healthz` answers. `"github":"ready"` was seen on 2026-12-06 right after the sign-in, on `6d70129` | a fresh grant |
| `cli-status-b` | 2026-12-07: `sc kitchen sign-in </dev/null` with a token and no grant did not end within 25 s and was stopped. It printed nothing before that | a person at a browser |
| `cli-status-c` | 2026-12-07: `sc kitchen github-app --json` exit 0, `"sign_in":"stored"`, `"org":"moyn-dev"`, App `moyn-gutemine`, one installation, `"missing":[]`. The page not compared | the page, bob |
| `cli-token-a` | 2026-12-07: `sc kitchen token list --json` exit 0, one token, `"current":true`, `"login":"thieso2"`. `sc kitchen token list` marks it `this sc` and prints no value. `sc kitchen token revoke 1 </dev/null` printed `refusing to revoke without --yes`. Not run: the count against `cli_tokens`, and the revoke of the current token with `--yes` | |
| `cli-token-b`, `cli-token-c` | not run | bob, and a membership change |

Run after Phase 28, on the same Kitchen against `kitchen-mock`, with the same
`K`. alice is an admin of `acme/widgets`; bob reads it and does not write to
it. Each sub-phase runs its commands on the client as alice and checks the
result in the Kitchen's page or database. It also runs one refusal as bob and
checks that the page refuses bob the same way.

The commands need no Tenant Access. They find the Kitchen as `sc connect
<target>` does, sign in on first use, and renew the GitHub grant when the
Kitchen answers `428`.

Feature coverage without an install:
`go test ./internal/cli -run 'Kitchen|Box'` and `mise run kitchen:test`
(`tests/cli_parity.rs`, `tests/cli_grant.rs`, `tests/cli_*.rs`).

**33-0, the foundation, PASS without an install:**

- `cargo test --test cli_parity`: every route of the API contract answers
  `401` without a CLI token, is built (none answers `501`) and has rows in
  the parity table; the page and the endpoint allow and refuse the same eight
  people, each with a Box and a stored archive in the one repository, and
  every row lets at least one of them in on both sides; each list (`GET
  /cli/boxes` in its three views, `GET /cli/jobs`, `GET /cli/cleanup`) names
  the same records to each person as its page; every route that is no `GET`
  answers `413` to a body above its limit; no `cli_*` handler decides who may
  see a record.
- `cargo test --test cli_grant`: a read and a launch leave the grant for the
  next launch; the grant ends with its hour, and a launch and a read then
  answer `428`. A sign-out while a renewal is collected leaves no grant in the
  cache.
  A refusal of each kind (a plain `404` and `403`, a `403` with its own
  sentence, a policy's `authorize`) has the body `{"error": "<sentence>"}`,
  and a refusal with `Error::context` answers a fixed sentence without the
  context's words.
- `go test ./internal/cli -run 'ConnectTarget|KitchenSignOut'` passes with
  `connect_target_test.go` unchanged: `sc connect <target>` and
  `sc kitchen sign-out` behave as in Phase 28.
- `go test ./internal/cli -run 'KitchenCommandTree|KitchenHelp'`: the built
  tree of `sc box` and `sc kitchen` is the tree of issue #302 with every flag,
  no command is hidden, and no help lists a command twice.

The runner's helpers are in `scripts/kitchen-e2e/steps/63-cli-setup.sh`
(`cli_setup`, `cli_start`, `cli_approve`, `cli_wait`, `cli_sc`, `cli_as`),
which registers no step. Phase 28's steps use them.

Approving `sc`'s sign-in takes the person's GitHub token out of their browser
session: the Kitchen keeps it as the CLI token's grant. So a step that reads
a person's page after `sc` ran as that person signs them in to the browser
again first (`github_signin <person> <person>`). By hand: open
`$K/auth/github/redirect` in that person's browser before the page.

Each sub-phase below belongs to one slice. The slice replaces the line "Not built yet." with its steps and
PASS criteria, and edits nothing else in this file.

### 33a — Box list, show and log (`sc box list, show, log`)

Runner steps `cli-list-*` in `scripts/kitchen-e2e/steps/64-cli-box-list.sh` (slice 1).

Feature coverage without an install: `cargo test --test cli_boxes`, the
`GET /cli/boxes` and `GET /cli/boxes/{box}` rows of `cargo test --test
cli_parity`, `cargo test --test box_list` (the page, unchanged), and
`go test ./internal/cli -run 'BoxList|BoxShow|BoxLog'`.

| Step | Run | PASS |
|---|---|---|
| `cli-list-a` | As alice: `sc box list --json`, then `sc box list`. | Both exit 0. `$MOCK_BOX` is in `.boxes` once, with `mine` and `reach` true. alice's Dashboard, `/?view=mine`, lists it too. The text list names it. |
| `cli-list-b` | As alice: `sc box show $MOCK_BOX --json`, then `sc box log $MOCK_BOX`. | `.launch_job` is the job that `/boxes/$MOCK_BOX/log` redirects to. The log exits 0, shows `== 5. pairing`, ends with `The launch of Box $MOCK_BOX is done.`, and holds no `token=`. |
| `cli-list-c` | As bob, who reads `acme/widgets`: `sc box list --others --json`, then `sc box show $MOCK_BOX --json`. | `$MOCK_BOX` is in bob's list with `mine` and `reach` false, and on bob's Dashboard, `/?view=others`. `sc box show` gives `{"reach":false,"pairing":null}`, and the pairing page answers bob `404`: no way into the Box either way. |
| `cli-list-d` | As alice: `sc box list --deleted --json`. | The archive ids are the ones alice's Dashboard lists in `/?view=deleted`, in the same order. |

### 33b — Stop, delete and launch (`sc box launch, stop, delete`)

Runner steps `cli-life-*` in `scripts/kitchen-e2e/steps/68-cli-box-lifecycle.sh` (slice 2).

They use issue 4 of the mock's seed. Its Box, `alice-widgets-4`, is Phase 28l's, and no step after Phase 28
uses it. The first step removes it through Incus first, as 28l does, so the Kitchen launches it again.

| Step | Does | PASS |
|---|---|---|
| `cli-life-a` | As alice: `sc box launch acme/widgets#4 --json`. | Exit 0. stderr has `Launching Box alice-widgets-4.`. stdout is `{"state":"ready","machine":"alice-widgets-4",...}`. The Box's newest job is `launch done`, and `sc ls` lists it running. |
| `cli-life-b` | As alice: `sc box stop alice-widgets-4 --json`. | Exit 0. stderr has `Box alice-widgets-4 is stopped.`. stdout is the job with `kind` `stop` and `state` `done`. The Box's record has `work` `clean` or `not_pushed`, and `sc ls` lists it stopped. |
| `cli-life-c` | As bob: `sc box stop alice-widgets-4`. Then bob's browser posts `/boxes/alice-widgets-4/stop`. | sc exits 1 with `the Kitchen answered 403`. The page answers `403`. No job was started. |
| `cli-life-d` | As alice: `sc box delete alice-widgets-4` with no terminal, then `sc box delete alice-widgets-4 --yes --json`. | The first exits 1 with `refusing to delete Box alice-widgets-4 without --yes`, and the Box is still there. The second exits 0, stderr has `Box alice-widgets-4 is deleted.`, and stdout is the job with `kind` `delete` and `state` `done`. `sc ls` no longer lists the Box. Its archive is in `archives` with `deleted_at` set and in the Deleted view of alice's Dashboard (`/?view=deleted`). |

**PASS without an install:**

- `cargo test --test cli_box_lifecycle`: the launcher starts a stop and a delete job without a GitHub grant
  (`202 {"job","kind","machine"}`, one queued job each). A Box with an unfinished job answers `409` with that job's
  id and kind. A writer and a reader get `403`, a stranger and an unknown Box `404`. Someone who is not the
  launcher and has no grant gets `428`. No CLI token is `401`. A refusal queues nothing.
- `cargo test --test cli_parity`: the rows `POST /cli/boxes/{box}/stop` and `DELETE /cli/boxes/{box}` allow and
  refuse the seven people as `POST /boxes/{box}/stop` and `DELETE /boxes/{box}` do.
- `go test ./internal/cli -run 'BoxStop|BoxDelete|BoxLaunch'`: each command follows its job and prints it as it
  ended with `--json`, `--detach` follows nothing, a busy Box is followed instead, a first use signs in, a `428`
  renews the grant, `sc box delete` asks with the last work check, refuses without a terminal and without
  `--yes` before any request, and deletes nothing on "no".

### 33c — Pairing (`sc box pair`)

Runner steps `cli-pair-*` in `scripts/kitchen-e2e/steps/64-cli-box-pair.sh` (slice 3).

A pairing link holds a token. No step prints sc's stdout or the page's links:
the steps compare the link's shape and a hash of it, and remove sc's output
files from the client.

**cli-pair-a, as alice, the launcher of `alice-widgets-1`:**

```bash
sc box pair alice-widgets-1 --json
```

**PASS:** exit 0. `pairing_url` matches
`^(http://[0-9.]+:3773|https://[a-z0-9.-]+)/pair#token=`, `app_link` starts
with `t3code://`, `minutes_left` is 15. `/boxes/alice-widgets-1/pairing`
shows alice the same `pairing_url` (equal SHA-256).

**cli-pair-b, as bob, who reads `acme/widgets` and does not write to it:**

```bash
sc box pair alice-widgets-1
```

**PASS:** exit 1 with the Kitchen's `404` and nothing on stdout. The page's
`POST /boxes/alice-widgets-1/pairing` answers bob `404` too.

**cli-pair-qr, as alice:**

```bash
sc box pair alice-widgets-1 --qr
sc box pair alice-widgets-1 --qr --json
```

**PASS:** exit 0. The text output has the links, a QR code drawn with `▀`, and
"Scan with your iPhone (it must be on the tailnet)". With `--json` the output
has the same shape as without `--qr`. By hand: an iPhone on the tailnet scans
the code from the terminal and pairs T3 with the Box.

**PASS without an install:** `cargo test --test cli_box_pairings` (`201` with
the links for the launcher and for a writer, kept for that person alone and
not in `job_lines`; `404` for a reader, a stranger and an unknown Box; `428`
for a writer without a grant and none for the launcher; `409` for a stopped
Box and for one with an unfinished job, which names the job; `502` with none
of the Box's output; `503` when `sc ls` fails), `cargo test --test
cli_parity` (the row `POST /cli/boxes/{box}/pairing`), `cargo test --test
box_list` (the page unchanged), and `go test ./internal/cli -run BoxPair`
(`--qr` included).

### 33d — Live sessions (`sc box session list, show`)

Runner steps `cli-sess-*` in `scripts/kitchen-e2e/steps/65-cli-box-sessions.sh` (slice 4).

They read the Box `alice-widgets-3` that Phase 28's `sc connect <target>` made, with a
session planted on it.

- **cli-sess-a.** As alice, `sc box session list alice-widgets-3 --json`.
  **PASS:** exit 0; the planted session is in `.sessions[].id`, and the Box's
  sessions page lists it too.
- **cli-sess-b.** A record holding a `ghp_` token is appended, then
  `sc box session show alice-widgets-3 <session> --from 0 --json`.
  **PASS:** exit 0; `chunk.to` and the entries' texts equal the page's read
  `?from=0`; the first prompt is there; no `ghp_e2e` in what sc printed.
- **cli-sess-c.** `sc box session show alice-widgets-3 <session> --follow` in
  the background; a record is appended to the transcript; sc is ended.
  **PASS:** stdout holds the first prompt and the record appended while sc
  followed.
- **cli-sess-d.** bob, who reads `acme/widgets`, lists the sessions. The mock
  then takes his read access; after a minute (GitHub's yes holds that long)
  `sc box session show` runs as bob.
  **PASS:** the list exits 0; the show exits 1 with the Kitchen's `404`; the
  session page answers bob `404` too.

PASS without an install: `cargo test --test cli_box_sessions` (the answers'
shapes, `404` for a stranger, an unknown Box or session, `428` for a reader
without a grant and none for the launcher, the minute GitHub's yes holds per
CLI token, a stopped Box not asked, `from` passed to the Box);
`cargo test --test cli_parity` (rows `GET /cli/boxes/{box}/sessions` and
`GET /cli/boxes/{box}/sessions/{session}`); `cargo test --test sessions`
unchanged; `go test ./internal/cli -run BoxSession` (text, `--json`, sign-in on
first use, renewal on `428`, `--follow` from each read's `to`, a Box that does
not answer once, the end when the Box stops).

- **cli-sess-e (#468, written, not yet scripted).** On the same Box, run
  `codex exec "Reply with OK"` and `agy -p "Run the shell command 'cat
  /etc/hostname', then reply in one sentence."`, then `sc box session list
  alice-widgets-3`.
  **PASS:** the list has an `AGENT` column and rows for `claude`, `codex` and
  `agy`; `sc box session show alice-widgets-3 <agy id> --agent agy --from 0`
  prints the prompt, a `run_command: cat /etc/hostname` line with its result,
  and the reply; the Box's sessions page names each agent and its agy link
  opens `/boxes/alice-widgets-3/sessions/<agy id>?agent=agy`, which follows
  the conversation by step; `--agent gemini` exits 1 before asking the
  Kitchen. After the Box is deleted (Phase 25), `sc box archive show` lists
  the three agents' sessions, `sc box archive session <n> <agy id> --agent
  agy` prints the same steps, and the Statistics page lists the agy session
  with its prompt, tool calls and errors once the index ran.

PASS without an install (#468): `cargo test --test native_agents` (Claude
Code only, Codex only, agy only and all three: the live listing, an agy read
by row and its follow, a Codex read, `?agent=` refused for an unknown agent
before any Box is asked, redaction and a stranger's `404` for agy, `PACK`'s
files and agy's whole database, `FINGERPRINT` after agy writes, the archive
page and the index), the unit tests in `agent_sessions/agy.rs` and
`native.rs`, and `go test ./internal/cli -run 'Agent|BoxSession|BoxArchive'`.

### 33e — Archives (`sc box archive show, session, download`)

Runner steps `cli-arch-*` in `scripts/kitchen-e2e/steps/65-cli-archives.sh` (slice 5).

They read the archive that step `delete-e` (Phase 25) left: the Box `$BOX` of
`acme/kitchen`, launched with simulated GitHub by `e2e-kitchen`. kitchen-mock
knows no such repository, so the launcher and the reader run with simulated
GitHub (the step switches the Kitchen to it), and bob's refusal runs against
kitchen-mock.

| Step | What | PASS |
|---|---|---|
| `cli-arch-a` | As `e2e-kitchen`, the launcher: `sc box archive show <id> --json`, `sc box archive session <id> e2e-session --json`, `sc box archive download <id> -o arch-dl/a.tar.zst`, the same download again, and a download without `-o` in that directory. | `show` exits 0 with `archive.id`, `archive.machine` = `$BOX`, `archive.download` = `true`, and the same session ids as `/archives/<id>`. The session has the prompt, `[secret]` and `[private address]`, and no `ghp_e2e` or `10.11.12.13`. The download passes `zstd -t`, holds `.claude/projects/-e2e/e2e-session.jsonl`, and holds the token: it is the Box's own files. The second download exits 1 with `exists already` and leaves the file unchanged. Without `-o` the file is named `$BOX-<time>.tar.zst`. |
| `cli-arch-b` | As `e2e-reader`, who reads `acme/kitchen`: `sc box archive show <id> --json`, `sc box archive download <id> -o arch-rd/a.tar.zst`. | `show` exits 0 with `archive.download` = `false`. The download exits 1 with the Kitchen's `404` and leaves no file. The page's `/archives/<id>/download` answers the reader `404` too. |
| `cli-arch-c` | Against kitchen-mock, as bob, who cannot read `acme/kitchen`: `sc box archive show <id>`. | Exits 1 with `there is no such archive or session, or it is not yours to read or download`. `/archives/<id>` and `/archives/<id>/download` answer bob `404`. |

**PASS without an install:** `cargo test --test cli_archives` (the three
endpoints for the launcher, a writer, a reader, a stranger, and a person whose
grant is gone: `428` for another person's archive, `200` for one's own),
`cargo test --test cli_parity` (the three rows), and
`go test ./internal/cli -run BoxArchive` (text and `--json`, sign-in on first
use, renewal on `428`, a `404` explained, no file replaced without `--force`,
the Kitchen's file name used without `-o` and never over an existing file).

### 33f — Jobs (`sc kitchen job list, show`)

Runner steps `cli-job-*` in `scripts/kitchen-e2e/steps/66-cli-jobs.sh` (slice 6). They read the launch job of
the mock's Box (`alice-widgets-1`), and change nothing.

- `cli-job-a`: alice runs `sc kitchen job list --json`, signing in on first use. **PASS:** exit 0, the list is
  not empty, and the ids in `.running` and `.past` are the ids alice's `/jobs` page lists, in the same order.
  The list holds the newest jobs of everyone alice may see, those of earlier phases too, so the step compares
  with the page and expects no count.
- `cli-job-b`: alice runs `sc kitchen job show <job> --json`. **PASS:** exit 0, `kind` is `launch`, `machine` is
  `alice-widgets-1`, `lines` is not empty, and `state` is the `props.job.state` of the page `/jobs/<job>`. Then
  `sc kitchen job show <job> --follow` exits 0 and says `Box alice-widgets-1 is ready.` on stderr.
- `cli-job-c`: bob, who reads `acme/widgets`, runs `sc kitchen job show <job> --json` on alice's job. **PASS:**
  exit 0, and `/jobs/<job>` answers bob `200`. `sc kitchen job show 999999` exits 1 with `There is no such
  thing, or you may not see it.`, and `/jobs/999999` answers bob `404`.

### 33g — Repository secrets (`sc kitchen secret list, set, unset`)

Runner steps `cli-secret-*` in `scripts/kitchen-e2e/steps/66-cli-secrets.sh` (slice 7).

Feature coverage without an install: `cargo test --test cli_repository_secrets`,
the three secrets rows of `cargo test --test cli_parity`, and
`go test ./internal/cli -run KitchenSecret`.

1. `cli-secret-a`: as alice, who administers the mock repository,
   `printf %s <value> | sc kitchen secret set E2E_CLI_SECRET --repo <mock repo> --json`.
2. `cli-secret-b`: as alice, `sc kitchen secret list --repo <mock repo> --json`.
3. `cli-secret-c`: as alice, `sc kitchen secret unset E2E_CLI_SECRET --repo <mock repo>`
   without `--yes` and without a terminal, then again with `--yes --json`.
4. `cli-secret-e` (#325): as alice, set `E2E_CLI_SECRET` again, then rename the
   mock repository: `POST /_mock/rename` with
   `{"repository": "acme/widgets", "name": "gadgets"}`. Run
   `sc kitchen secret list --repo acme/gadgets --json` and
   `sc kitchen secret list --repo acme/widgets --json`. Rename it back with
   `{"repository": "acme/gadgets", "name": "widgets"}`, list once more under
   `acme/widgets`, and `sc kitchen secret unset E2E_CLI_SECRET --repo acme/widgets --yes --json`.
5. `cli-secret-d`: as bob, who reads the mock repository and administers
   nothing, `sc kitchen secret list --repo <mock repo>`, and bob's browser on
   the secrets page.

**PASS:**

- `cli-secret-a` exits 0 and prints `{"name":"E2E_CLI_SECRET","set":true}`.
  The secrets page, as alice, lists `E2E_CLI_SECRET` with `set_by` alice.
  Neither sc's stdout and stderr nor the page holds the value.
- `cli-secret-b` lists `E2E_CLI_SECRET` under `others` with `set_by` alice and
  no field that holds the value; the value is in none of sc's output.
- `cli-secret-c`: the first run exits 1 with `without --yes` and the page still
  lists the secret; the second exits 0 with `"had_value":true`, and the page no
  longer lists it.
- `cli-secret-e`: each rename answers the repository's new full name. Under
  `acme/gadgets` sc exits 0, `repository` is `acme/gadgets` and
  `E2E_CLI_SECRET` is under `others` with `set_by` alice: the secret followed
  the rename. Under `acme/widgets`, while the repository has the other name, sc
  exits 1 with the Kitchen's `404` (kitchen-mock does not redirect an old name
  as GitHub does). After the rename back the list under `acme/widgets` has the
  secret again, and the unset prints `"had_value":true`.
- `cli-secret-d`: sc exits 1 with the Kitchen's `403`, `Only an admin of … may
  set its secrets.`, and the page answers bob `403` too.

### 33h — Cleanup (`sc kitchen cleanup show, set-mode, run`)

Runner steps `cli-cleanup-*` in `scripts/kitchen-e2e/steps/67-cli-cleanup.sh` (slice 8).

Against kitchen-mock, where alice is the Kitchen admin and bob reads `acme/widgets` and is no admin. sc runs on
the client without a terminal.

- **cli-cleanup-a.** As alice, `sc kitchen cleanup show --json`. PASS: rc 0, and its `mode`, `can_administer`
  (true) and the `machine` of each of its `boxes` equal the props of `/cleanup` for alice.
- **cli-cleanup-b.** As alice, `sc kitchen cleanup set-mode report`, then `sc kitchen cleanup set-mode act`
  without `--yes`. PASS: the first ends 0 and `/cleanup` shows mode `report`, set by `alice`. The second ends 1
  with `refusing to turn Cleanup on without --yes`, and the mode is still `report`.
- **cli-cleanup-c.** As alice, `sc kitchen cleanup run --json` in mode report. PASS: rc 0 without a question,
  `started` is `run` or `busy`, and once `/cleanup` shows no run going on, its newest run is in mode `report`
  by `alice`.
- **cli-cleanup-d.** As bob, `sc kitchen cleanup set-mode off` and `sc kitchen cleanup run`. PASS: both end 1,
  the first with `403: Only a Kitchen admin may change Cleanup's mode or run it.`; the page answers bob's
  `PUT /cleanup/mode` and `POST /cleanup/runs` with `403`; the mode is still `report`. Then alice sets the mode
  back to what cli-cleanup-a found, with `--yes`, and that ends 0.

Covered by tests, not by the runner:

- `cargo test --test cli_cleanup`: `show` names the Boxes the page names (a reader sees the launcher's Box and
  not another repository's; without a grant only their own); `set-mode` answers `403` to a person who is no
  Kitchen admin, `422` with `field: "mode"` to a word that is no mode, and `200 {"mode"}` to an admin without
  a grant; `runs` answers `202` with `started` `off`, `run` (one `RunCleanup` queued) and `busy`; `boxes/{box}/runs`
  answers `403` to a writer, `404` to an admin who cannot read the Box's repository or holds no grant, and
  `202` to an admin who reads it, and resets the Box's failed readings.
- `cargo test --test cli_parity`: the four endpoints allow and refuse the seven people as `/cleanup`,
  `PUT /cleanup/mode`, `POST /cleanup/runs` and `POST /cleanup/boxes/{machine}/runs` do.
- `go test ./internal/cli -run KitchenCleanup`: text and `--json` of `show`; sign-in on first use and renewal on
  `428`; `set-mode act` and `run` in mode `act` refuse without a terminal and without `--yes`, ask on a
  terminal, and send nothing when declined; `run` in mode `report` asks nothing.

### 33i — Status, sign-in and the GitHub App (`sc kitchen status, sign-in, github-app`)

Runner steps `cli-status-*` in `scripts/kitchen-e2e/steps/66-cli-status.sh` (slice 9).

- **cli-status-a.** As alice, with no Kitchen token: `sc kitchen status --json`.
  PASS: sc signs in with a typed code and exits 0; the answer has
  `"login":"alice"`, `"kitchen_admin":true` and `"github":"ready"`; the home
  page's `props.user.login` for alice is `alice`; `version` equals the one
  `/healthz` reports.
- **cli-status-b.** `sc kitchen sign-in` with alice's token from 33i-a, then
  again after `cli_as alice` removed it. PASS: the first exits 0, prints
  `Already signed in to the Kitchen as alice.` and shows no code; the second
  signs in with a typed code, prints `Signed in to the Kitchen as alice.`, and
  the token file names `alice`. NOT RUN: the renewal of a grant that is gone;
  `go test ./internal/cli -run KitchenSignIn` covers it. NOT RUN: a sign-in
  that runs into GitHub's rate limit (#340), because simulated GitHub has no
  rate limit. The browser's page and `sc` then say
  `GitHub's rate limit for your account is used up, so try again after <HH:MM> UTC, in <n> minutes.`,
  the page with `503`, the poll with `424`, and `sc` exits 1 with nothing on
  stdout. The page appears whichever GitHub request of the sign-in is limited
  (the token exchange, the profile, the membership), with either sign-in
  client; `cargo test --test sign_in --test cli --test github_app rate_limited`
  in `kitchen/` and
  `go test ./internal/cli -run KitchenSignInSaysWhenGitHubsRateLimitEnds` cover it.
- **cli-status-c.** As alice: `sc kitchen github-app --json`. As bob:
  `sc kitchen github-app`. PASS: alice's run exits 0; its `setup_url` is
  `$K/setup/github-app?replace=true`; its `sign_in`, `org`, `app`,
  `installations`, `missing` and `webhook_url` equal the props of alice's
  `/admin/github-app`. bob's run exits 1 with
  `the GitHub App status is for Kitchen admins`, and bob's `/admin/github-app`
  answers `403`.

PASS without an install: `cargo test --test cli_me` (the answers, `403` for
someone who is no Kitchen admin, `github: "needed"` instead of `428` without a
grant, the same props as the page), the two rows of `cli_parity`, and
`go test ./internal/cli -run 'KitchenStatus|KitchenSignIn|KitchenGitHubApp'`.

### 33j — CLI tokens and membership (`sc kitchen token list, revoke`, #314)

Runner steps `cli-token-*` in `scripts/kitchen-e2e/steps/67-cli-tokens.sh`.
`cli-token-c` runs among the Phase 30 steps, while the Kitchen has its own
GitHub App: only then can the Kitchen ask GitHub about a person who is not
there. ⚠️ Not run on the runner. On gutemine on 2026-12-07 only the read-only
parts of cli-token-a ran; see the Phase 33 status table.

- **cli-token-a.** As alice: `sc kitchen token list --json`, then
  `sc kitchen token list`. PASS: exit 0; exactly one token has
  `"current":true` and its `login` is `alice`; the list has as many tokens as
  the Kitchen's `cli_tokens` table has for alice; neither output contains the
  value in sc's token file; the text marks one line `this sc`.
  `sc kitchen token revoke <that id> --yes` exits 1 and names
  `sc kitchen sign-out`. `sc kitchen token revoke 1 </dev/null` prints
  `refusing to revoke without --yes`.
- **cli-token-b.** bob signs in with sc. As bob:
  `sc kitchen token revoke --login alice --yes` and
  `sc kitchen token list --all`. As alice:
  `sc kitchen token revoke --login bob --yes`. PASS: both of bob's commands
  print `Only a Kitchen admin may see or revoke another person's CLI tokens.`;
  alice's exits 0, names how many of bob's tokens it revoked and prints
  `This does not keep bob out`; bob's token then answers `401` on
  `GET /api/cli/me` and the table has no token of bob; bob signs in with sc
  again and exits 0.
- **cli-token-c.** With the Kitchen's own App: bob signs in with sc;
  `POST $M/_mock/membership {"login":"bob","member":false}`; ask
  `GET /api/cli/me` with bob's token at once, and `GET /api/cli/boxes` five
  minutes and ten seconds later. PASS: the first answers `200` (the last
  answer counts for five minutes); the second answers `401`; the table has no
  token of bob; `$M/_mock/requests` shows
  `GET /orgs/$ORG/memberships/bob` asked by `installation:<id>`; bob's sign-in
  through GitHub's web flow then answers `403`. The step makes bob a member
  again when it ends.
- NOT RUN on an install: GitHub out of reach for a day, and a Kitchen with a
  client registered by hand (its bound is the 24 hours, and `sc` then renews
  through the browser). The tests below cover both.

PASS without an install: `cargo test --test cli_membership` (GitHub is asked
once in five minutes and plain use does not extend the answer; a person who
left is refused on every launcher-only route and holds no token, grant or
uncollected sign-in after; a pending member and a login that is another
account's now are no members; a member who renamed their account is asked
about by the new login and stays; while GitHub cannot be asked the last answer
serves for 24 hours, then the answer is `403` and nothing is revoked; a
Kitchen with nothing to ask with answers `428`; a browser session of a person
who left approves no CLI sign-in, and the token they hold goes at its next
use past the bound), `cargo test --test cli_tokens` (the list,
revoking one's own other token, the admin's cut-off with the browser sessions
it ends, and who may), the contract and body-limit tests of `cli_parity`, and
`go test ./internal/cli -run 'KitchenToken|KitchenSignOut'`.

### 33k — Personal jot login (`sc update-jot-login`, #388)

Run `scripts/kitchen-e2e.sh run cli-jot-a` on a prepared test install.
The client uses a stand-in for jot. Alice saves a seven-day token through
`sc` and sees it configured on the Jot page. Bob sees no token. His update
fails when jot reports he is signed out. Alice still sees her own token
configured and can remove it. Only `login` and `configured` appear in the
JSON response. No live jot account is needed. Phase 39 covers live accounts.

### 33l — T3 links and devices (#414, manual)

Use a running test Box and a stopped Box. Open **Boxes** as the launcher.
Check that the stopped Box stays stopped, its terminal is disabled and the
last launch time links to the launch log. Check the T3 totals against the rows.

1. Open **T3 links**. Revoke any unused test invitation, create a link and
   scan the QR code on a phone on the tailnet. On the next poll the phone
   appears, the QR code disappears and the sheet says **No unused link**.
2. Disconnect the phone and confirm it needs to pair again. Create another
   link and revoke it before use. Confirm the invitation disappears from
   `t3 auth pairing list --json` on the Box.
3. Leave an approval pending, then a proposed plan. Each must show **Waiting**.
   Confirm that running work shows **Working** and completed work shows
   **Settled**. Compare the sheet with `GET /api/cli/boxes/{box}/t3`.
   Use `DELETE /api/cli/boxes/{box}/t3/sessions/{id}` on a test device and
   confirm it disappears. Keep links and credentials out of the test record.
4. A second writer sees only their own link. A reader sees no sheet and
   gets 404 from both endpoints. Check that the CLI status, Box list and
   launch log contain no pairing URL or session credentials.
5. **Open in T3 (#424).** On the running Box's row, click **Open in T3**. PASS:
   a new tab opens the Box's T3 at `https://<box>.<domain>/` (or its private
   address), already paired, with no QR code or token to copy; the Kitchen tab
   stays on its list. `curl -sS -b <jar> -o /dev/null -w '%{http_code}\n'
   -D - $K/boxes/<box>/t3/open` as the launcher or a writer prints `302`,
   `Cache-Control: private, no-store` and a `Location` ending in
   `/pair#token=…` (do not record it). On the Box,
   `t3 auth pairing list --json` shows the unused invitation labelled
   `Kitchen open <login> <UTC time> <uuid>`, gone after two minutes; once a
   browser follows it, the device shows on the T3 links sheet. A reader and a
   stranger get `404` and the Box gets no invitation. On the stopped Box the
   button is disabled; the URL itself answers `302` to `/boxes` with
   `<box> is not running. Launch it again to start it.` The pairing sheet, the
   Box list, the launch log and the Kitchen's journal contain no token from
   it. The MCP tool `pair_link` answers `open_url`,
   `$K/boxes/<box>/t3/open`.

### 33m — Kitchen MCP (#415)

Run `scripts/kitchen-e2e.sh run cli-jot-a cli-mcp-a` against a fresh mock deployment.
The jot CLI and kitchen-mock supply the test identities. After Alice removes her Box token,
her separate MCP token still returns her login. Bob has no linked identity and gets an error.

For a live check, use a computer on the Kitchen's tailnet. Keep the bearer out of logs.

1. Sign in to the Kitchen and jot. Link the accounts with `sc update-jot-login`.
2. Run the following command outside any Box. Substitute the Kitchen under test.

   ```bash
   claude mcp add --transport http kitchen https://gutemine-kitchen.moyn.dev/mcp \
     --header "Authorization: Bearer $(jot identity automation-token create --label kitchen-mcp --expires-in 2160h --json | jq -r .token)"
   ```

3. Run `claude mcp list`. Check that Kitchen connects. Ask Claude Code to call `whoami`
   and compare the login with the Kitchen page.
4. Call `list_boxes` and check that every Box has an `id` such as `B-42`, as the Box list shows it (#421).
   Call `box_status` with that ID and with the machine name and compare. Choose a running Box you can
   reach and call `list_threads` with its ID.
   Compare the IDs and titles with T3. On a stopped Box, expect a refusal and verify it stays stopped.
5. Call `delete_box` for a throwaway Box with its ID as `box` and its ID as `confirm`: expect
   `Confirm deletion with the exact Box name.` The exact machine name as `confirm` deletes it.
6. Call `attention` twice. Compare pending requests with T3. Confirm that a second call within
   30 seconds uses the cache. Answer any approval in T3.
7. Archived sessions (#519). Run `tools/list` and check that the descriptions of `list_sessions`,
   `read_session`, `search_sessions`, `session_prompts` and `session_export` name archived sessions
   of deleted Boxes. Choose a deleted Box from `list_boxes` with `view=deleted` that ran Claude Code,
   Codex and agy. Call `list_sessions` with its ID (`B-<n>`) and with `A-<archive id>`. Expect the same
   answer, `state: deleted`, `indexed: indexed`, and one row per session, each with a `read` handle.
   For each agent, call `read_session` with the `read` handle and `from: 0`. Repeat with `from` set to
   `chunk.to` until `chunk.done` is true. Compare the first part with the session's page
   (`/stats/sessions/<id>`). Call `read_session` without `from` and check that the answer is the tail:
   `chunk.to` equals `chunk.size`. Call `session_prompts` with the same handle and compare the result
   with the page's prompts. Call `search_sessions` with `agent`, `repo`, `q` and `errors`, and compare
   the session IDs with `/stats` and the same filters. Sign in as a person who cannot read the
   repository and check that the same calls answer `No such item` and that `search_sessions` omits
   these sessions. **PASS** when every agent's session reads from the first byte to the end, the
   redacted entries match the page, and the second person sees nothing. Feature tests:
   `kitchen/tests/mcp_archives.rs`; parity rows: `kitchen/tests/cli_parity/mcp.rs`.
8. Remove the test server with `claude mcp remove kitchen` and revoke the test token in jot.

### 33n — A launch with its own first thread (#438) 🚧 written, not yet run on an install

Covered by feature tests: `tests/mcp.rs` (`launch_box_with_a_message_hands_the_launch_that_thread`),
`tests/launch_targets.rs` (`a_launch_page_hands_the_launch_the_launchers_first_thread`), `tests/launch.rs`
(`the_box_files_travel_in_the_binary`), `images/boxtest/tools.sh` (the step `thread` with `thread/`) and
`go test ./internal/cli -run TestBoxLaunchSendsTheFirstThread`.

1. With the MCP server of 33m, call `launch_box` with `{"target":"<org>/<repo>#<n>","message":"Reply with the word
   ready and stop.","title":"e2e first thread","wait":true}` for an issue that has no Box. PASS: the launch log's
   step reads `-- thread: e2e first thread, for an agent to read the launcher's message`; `list_threads` on the Box
   lists exactly one thread, titled `e2e first thread`, and no `#<n>`; `show_thread` shows the message followed by
   the Kitchen's note; the job page's thread link opens that thread.
2. Call `launch_box` again for the same target with any `message`. PASS: the tool answers an error with `409`
   that names `start_thread`, no job starts, and the Box still has one thread.
3. Once the launch ended, launch the same target again from its launch page with no message (Launch again).
   PASS: that Launch sends no `thread/` and leaves the Box's, so the step `thread` closes `already` with
   `thread e2e first thread exists`, and `list_threads` still lists that one thread and no `#<n>`.
4. `sc box launch <org>/<repo> --message 'Reply with the word ready and stop.' --detach` for a repository with no
   Box. PASS: the repository's Box, which gets no thread without a message, has one thread titled with the
   repository's name.
5. On a Box whose last launch failed and that has the `#<n>` thread, `sc box launch <target> --message '- a list
   item'` with no `--title`. PASS: the log has `!! the launcher's message started no thread: a thread titled #<n>
   exists`, and `list_threads` shows no new thread. A message starting with `-` under a new title does start
   (`images/boxtest/tools.sh`).
6. Launch an issue without a message, from the page or with `sc box launch`. PASS: exactly as before #438, one
   thread `#<n>` with `please read issue <n>`.

### 33o — Another Box for a target (#547) 🚧 written, not yet run on an install

Covered by feature tests: `kitchen/tests/another_box.rs` (three Boxes each of a repository, an issue and a pull request at
once, their names and branches, a plain launch and a row's Launch again, issue 2's name, the launch page's request ID, the
answer's `existing`, `started` and `note`, a retried request ID, two requests at once, stop and delete of one Box), `kitchen/tests/mcp.rs`
(`launch_box_with_new_launches_another_box_and_a_retry_gets_the_same_one`), `kitchen/tests/launch.rs`
(`another_box_is_named_apart_from_every_issue_and_pull_request`) `kitchen/tests/box_status.rs` is unchanged, the branch rule's regressions are `each_box_of_an_issue_shows_the_pull_requests_of_its_own_branch` (`tests/another_box.rs`) and `an_issues_task_keeps_its_first_boxs_branch_and_counts_every_boxs_pull_requests` (`tests/task_outcomes.rs`), and `go test ./internal/cli -run 'TestBoxLaunchNew|TestBoxLaunchSays'`.

1. As alice, `sc box launch <org>/<repo>` for a repository with no Box, then the same again. PASS: the second answer's
   `note` says the Box is ready already and nothing was launched, with `existing: true` and `started: false` in `--json`.
2. `sc box launch <org>/<repo> --new` twice. PASS: Boxes `alice-<repo>-i2` and `alice-<repo>-i3` are launched, `sc ls`
   lists all three running, and each is on the default branch.
3. For an issue `<n>` and a pull request `<p>` of the repository, the launch page's Launch, then Launch another twice.
   PASS: `alice-<repo>-<n>-i2` and `-i3` on `box/alice-<repo>-<n>-i2` and `box/alice-<repo>-<n>-i3`,
   `alice-<repo>-pr<p>-i2` and `-i3` on `box/alice-<repo>-pr<p>-i2` and `box/alice-<repo>-pr<p>-i3` (each `on branch …`
   in the launch log), and the launch page lists the three Boxes of each. A commit pushed from `-pr<p>-i2` lands on
   `origin/box/alice-<repo>-pr<p>-i2`, not on the pull request's head.
3a. Open a pull request from `box/alice-<repo>-<n>-i2`. PASS: that Box's card on the Dashboard shows it; the first Box
   `alice-<repo>-<n>`'s card does not. As bob, `--new` for issue `<n>` makes `bob-<repo>-<n>-i2` on
   `box/bob-<repo>-<n>-i2`, never alice's branch. Statistics count alice's pull request toward issue `<n>`.
3b. With an `sc` of this release against a Kitchen from before #547, `sc box launch <org>/<repo> --new` fails with a
   sentence that the Kitchen is too old for `--new`, naming the first Box.
4. On the launch page press Launch another twice quickly. PASS: one new Box; the second press goes to the same job.
5. MCP `launch_box` with `{"target":"<org>/<repo>","new":true,"request_id":"e2e-547"}` twice. PASS: both answers name the
   same machine and job, the second with `note` starting `This request made Box`.
6. `sc box stop alice-<repo>-i2`, then `sc box delete alice-<repo>-i3 --yes`. PASS: only those two Boxes change state;
   `alice-<repo>` still runs, and `sc box list` lists each Box of the repository by its own name.
7. Boxes launched before #547 keep their names and launch again unchanged.

## Phase 34 — Kitchen: sibling repositories for a Box ⚠️ written, not yet run: no runner run and no install has these steps

A repository names sibling repositories in the `[github]` table of its
`kitchen-setup.toml`. The Box's one token is then for its repository and for
each sibling where the launcher has at least the token's access, and the Box is
its launcher's alone. `docs/usage.html`, "Sibling repositories", has the rules.

34a to 34d run with simulated GitHub, whose token reaches nothing: they prove
what the Kitchen decides and who it lets in. 34e and 34f need a GitHub that
mints, so a real organization or kitchen-mock with a seed that has the
siblings and the table. kitchen-mock's built-in seed has neither, and a seed
with the table makes `alice-widgets-1` her Box alone, which the `mock-pair`
steps do not expect: use a seed of its own for these two. **PASS:** every row.
Until a row has a record it counts as not run.

| Step | Do, and what must be observed |
|---|---|
| **34a** the launch log names the siblings (`siblings-a`, not yet run) | sign in as `e2e-sibling` with `write=$ORG/kitchen,$ORG/studio`, `read=$ORG/docs`, `issues=$ORG/kitchen#7` and `kitchen_setup` of `[github]` with `repositories = ["studio", "docs", "ghost"]`, and launch `$ORG/kitchen#7`. The job's log has `github: it also reaches studio` and a line that starts `github: it does not reach docs, ghost.` |
| **34b** the Box is its launcher's alone (`siblings-a`, not yet run) | as `e2e-admin`, signed in with `admin=$ORG/kitchen`: the job's page, `/boxes/e2e-sibling-kitchen-7/terminal`, `/sessions` and `/log` answer `404`, and `page $K/?view=others` has no row for the Box. The launcher gets `200` on the job's page and the Box in `page "$K/?view=mine"` |
| **34c** asking for none later leaves the Box alone (`siblings-a`, not yet run) | sign `e2e-sibling` in again with a `kitchen_setup` of `[features]` only and launch again. The job's log has neither `it also reaches` nor `it does not reach`. `e2e-admin` still gets `404` on the new job's page and on the terminal |
| **34g** a shared Box gets no token for siblings (not scripted, not yet run) | launch `$ORG/kitchen#8` as `e2e-sibling` with a `kitchen_setup` of `[features]` only and wait for the job to end as done. Sign `e2e-sibling` in again with the `[github]` table of 34a and launch `$ORG/kitchen#8` again. The job fails in phase 1, its failure holds `this Box was made without one` and `Delete the Box and launch again`, and its log has no line `github: it also reaches`. `e2e-admin` still gets `200` on `/boxes/e2e-sibling-kitchen-8/terminal` and on the failed job's page. After `sc box delete e2e-sibling-kitchen-8 --yes` the same launch ends as done and `e2e-admin` gets `404` on the new Box's terminal |
| **34h** a sibling only the launched branch names is left out (not scripted, not yet run; needs a GitHub with branches, simulated GitHub has none) | on kitchen-mock or a real organization: the default branch's `kitchen-setup.toml` names `studio`, and a pull request's head branch names `studio` and `docs`. Launch the pull request as a person who can write to all three. The job's log has `github: the token is not asked to reach docs. kitchen-setup.toml on the default branch does not name it` and `github: it also reaches studio`, and the mint the GitHub recorded last for the launch names the ids of the Box's repository and of `studio` only. A pull request whose branch names no sibling sends one read of `kitchen-setup.toml` |
| **34d** a file that breaks a rule stops the launch (not scripted, not yet run) | launch with `repositories = ["moyn-dev/studio"]`. The job fails before a Machine is created, and its failure holds `[github] repositories must be a list of repository names in the Kitchen's organization, without the owner`. `sc ls --json $P` lists no new Machine |
| **34e** the Box clones a sibling (not scripted, not yet run; needs a GitHub that mints) | with the App installed on the Box's repository and on a sibling the launcher can write to: after the launch, `sc connect -q $P/$B -- 'gh api repos/$ORG/<sibling> --jq .full_name && git clone -q https://<GitHub host>/$ORG/<sibling> /tmp/s && echo cloned'` prints the name and `cloned`. For a sibling the launcher only reads, on a Box whose token writes, `gh api repos/$ORG/<other>` exits 1 with `Not Found`. The launch sends two mints: the first names the Box's repository alone, as for every Box, and the second, whose token the Box gets, names `repository_ids` of the Box's repository and the first sibling only |
| **34f** a renewal follows the launcher's access to a sibling (not scripted, not yet run; needs a GitHub that mints) | take the launcher's write access to the sibling away and run `bash ~/.kitchen-setup/box/github-token.sh renew` on the Box: it exits 0, `gh api repos/$ORG/kitchen` still answers and `gh api repos/$ORG/<sibling>` exits 1. Give the access back and renew: the sibling answers again. No launch runs in between. The Kitchen's journal has one line `a Box renewed its GitHub token` for each, with `siblings_reached=` and `siblings_out=` |

Feature coverage (`mise run kitchen:test`): `tests/kitchen_setup.rs` (both
readers over every refusal), `tests/launch.rs` (the mint by ids, the log, a
GitHub that answers for another set of repositories, the requests and the log
of a Launch without `[github]` against what they were before siblings, a shared
Box that is refused siblings, the default branch's file, two names for one
repository), `tests/box_github_token.rs`
and `tests/renewal_log_siblings.rs` (renewals, a sibling GitHub fails on),
`tests/launcher_alone.rs` with one test each in `tests/terminal.rs`,
`tests/sessions.rs`, `tests/cli_box_sessions.rs`, `tests/cleanup.rs` and
`tests/brain.rs` (who is let in).

---

## Phase 36 — Kitchen Boxes across the PR #364 upgrade ✅ run 2026-12-12 against `origin/main` `2ee1e932`: 77 PASS, 0 FAIL with the profile re-render in the upgrade; 74 PASS, 0 FAIL on `b7e7ed7e` before it (an earlier run on `85e4ee03` failed `7e-2`, fixed by `b7e7ed7e`)

The question: does the path production takes work on real Boxes? Boxes launched by the Kitchen of `main` must
survive the upgrade of the install and of the Kitchen, as `CHANGES.md` ("Kitchen Boxes", "Boxes created before
this PR") and `images/box/README.md` ("Boxes created before sidecar routing") say.

**Script.** `scripts/e2e-kitchen-boxes.sh build` builds `sc` and the Kitchen of both checkouts (the Kitchen
static, in `rust:alpine`) and `kitchen-mock`; `scripts/e2e-kitchen-boxes.sh` then runs phases 1 to 8 on
`big:sc-e2e-srv` and `big:sc-e2e-cli`. No credentials: the install has `--ingress none` and simulated GitHub,
`kitchen-mock` is the Kitchen's GitHub, so a Launch runs to its end, a seeded Public DNS Zone row lets the
Launch Project claim `boxes.e2eside.sidecar-e2e.test`, and a self-signed `*.` certificate in the sidecar
replaces Let's Encrypt. Requests go to the sidecar with `curl --resolve`. Phase 1 removes the install and
installs `origin/main`; a run that stopped after phase 4 starts again at phase 1. Logs and the results are in
`logs/kitchen-boxes-e2e/<UTC time>/`.

| Row | What | PASS when |
|---|---|---|
| 36-1 | `main` installed from nothing, both VMs on the `main` binary, logins, the seeded zone row | `1a` to `1e` |
| 36-2 | `kitchen-mock`, `sc-adm kitchen deploy --launch-domain` of `main`, the Kitchen's GitHub App, the Box image of `main` | `2a` to `2e` |
| 36-3 | two old Boxes launched by `main` (issue 1, pull request 2) | the Launch ends done; no `default-port` key; the router on `127.0.0.1:3000` and T3 on 3773; T3 on `http://<ip>:3773`; the router sends `<box>.<domain>` to T3 and `8123.<box>.<domain>` to 8123. Recorded: the links of `main`'s Kitchen |
| 36-4 | state (a): binaries swapped into every appliance, `payload-sync`, `sc-adm tenant rerender` | the `default` profile of all three projects has both NIC filters (`4c3`); an old Box that kept running has them on its NIC (`4c4`); the Launch Project still on the routing the baseline gave it: `machine`, or `sidecar-only` once the baseline includes #376 (new claims start there); T3 and the router unchanged; `sc ls --json <project>` reports `defaultPort` 3000 |
| 36-5 | state (b): `kitchen deploy` of this branch | from `machine`, the deploy says it routes through the sidecar and the project is on `sidecar`; from `sidecar-only` (a baseline with #376) the deploy leaves it, `5b` is an INFO line, and the project stays on `sidecar-only`; the forwarder runs with 3000 open; `<box>.<domain>` reaches T3; `8123.<box>.<domain>` fails at the sidecar; `8123-<box>.<domain>` is 404 `port-closed`; the Kitchen links `http://<ip>:3773` |
| 36-6 | state (c): pull request 2 launched again, no key | the step `ports` says the router stays; the router runs; `<box>.<domain>`, `8123-<box>` and `3773-<box>` answer; the Kitchen links the private address |
| 36-7 | issue 1 updated: `sc port default`, then a Launch | key and file say 3773; the router is gone; T3 at `<box>.<domain>` (`7e-2` right after the Launch: the key change starts a pass, so the route has moved by then; `7e-2b` appears only when it has not, and is a FAIL to report); `8123-<box>` and `<box>:8123` reach a test server; 9123 is closed; `defaultPort` 3773 in both `sc ls` forms; the Kitchen links `https://<box>.<domain>` |
| 36-8 | a new Box (the repository target) launched by this branch | the key 3773 at creation and the checks of 36-7 |

### Run record

Run `20261212-154904`, 15:49 UTC, from a fresh `main` install: **77 PASS, 0 FAIL**. Phase 4 now re-renders the
tenant's profiles (`4c2` to `4c4`), the step that `sc-adm update --all` runs after the binaries. Without it the
tenant kept `main`'s Machine profile, and Phase 35 run on this install failed 7 checks (see its run record). The
old Boxes kept running through the re-render and every later check passed as before.

Run `20261212-152128`, 15:21 UTC, build `b7e7ed7e`, from a fresh `main` install: **74 PASS, 0 FAIL**. `7e-2` passed right
after the Launch (`200 <title>T3 Code (Beta)</title>`), with no `7e-2b` line: the default-port change started a pass.

Run `20261212-144444`, 14:44 to 15:03 UTC, from a fresh `main` install: **74 PASS, 1 FAIL**. Two earlier partial
runs found the harness faults fixed in the script (the client's stale tailnet route, `sc login` taking over root's
Incus remote on the server VM, the restricted certificate that did not name the new Launch Project, a missing
`need_sc` guard) and one flake of `main`: the Kitchen's Machine came up without Caddy because the download from
cloudsmith failed on first boot while cloud-init reported success (`caddy-setup` left an empty keyring). The
script records that as `2b3` and runs `sandcastle-caddy-setup` again.

- **36-3, the old Boxes.** `main`'s Kitchen linked `https://<box>.boxes.e2eside.sidecar-e2e.test/pair#token=…` for
  T3, the router listened on `127.0.0.1:3000`, T3 on `0.0.0.0:3773`, and the router sent `<box>.<domain>` to T3
  and `8123.<box>.<domain>` to a test server on 8123. `sc ls --json` of `main` has no `defaultPort`.
- **36-4, state (a).** After the swap and `payload-sync` the project read `routing: machine (project domain …)`,
  T3 and the router answered as before, and `sc ls --json <project>` reported `defaultPort` 3000. The
  `<project>:<machine>` form reported none: the field is `omitempty` there (`CHANGES.md` now says so).
- **36-5, state (b).** The deploy printed `routing boxes through the tenant sidecar (ADR-0037); set it back with
  …`. The pass installed the forwarder on both old Boxes with `ports.d` holding 3000 alone.
  `<box>.<domain>` answered 200 with T3's title through the sidecar and the router. `8123.<box>.<domain>` failed
  in the TLS handshake (curl exit 35; the sidecar logs `no certificate for server name`): it no longer reaches the
  Box, but it is a TLS error, not a name that does not resolve. `8123-<box>.<domain>` was `404 Port 8123 is closed
  on this Machine.` with `X-Sandcastle: port-closed`. The Kitchen linked `http://<ip>:3773/pair`.
- **36-6, state (c).** The Launch printed `the Box's names go to its default port unknown, not T3's 3773: the
  router stays`, the router kept running, and `<box>.<domain>`, `8123-<box>` and `3773-<box>` answered 200.
- **36-7, the update in place.** `sc port default boxes:alice-widgets-1 3773` printed `default port 3773` and
  `open ports 3000 3773`. The Launch right after it removed the router, and `<box>.<domain>` answered **502**
  (`7e-2`): the sidecar still sent the name to 3000. The Route Table took the new port 170 s later, on the Auth
  App's periodic pass (`7e-2b`). A default-port change is an `instance-updated` event, which does not start a pass
  (`internal/cli/admin_dns_events.go`); the ticker runs every 5 minutes. Measured separately on the new Box:
  a change from 3773 to 8123 reached the Route Table after about 4 minutes. Fixed after this run and not yet
  run live: the resource cache's refresh on `instance-updated` now starts a pass when a default port changed
  (`internal/authapp/resource_cache.go`, `setProjectInstances`), so the next run expects `7e-2` to PASS and a
  3773 to 8123 change to reach `table.json` within about 15 s. Everything else passed: port names,
  the URL port `:8123`, the closed 9123, `defaultPort` 3773 in both forms, and the Kitchen link
  `https://alice-widgets-1.boxes.e2eside.sidecar-e2e.test/pair`.
- **36-8, a new Box.** Created with the key 3773; every check of 36-7 passed at once.

**Left after the run.** Install `sc2` on `big:sc-e2e-srv` at this branch, tenant `e2eside`, the Kitchen in `services`
with `kitchen-mock` (`default/github`) and the `default/browser` Machine, the Launch Project `boxes` on `sidecar`
with its Box image and the Box `alice-widgets-1` (updated in place; `alice-widgets-pr2` and `alice-widgets`
were deleted after the run), the seeded zone row and the self-signed certificate under `/root/e2e-boxes` on the server VM. On the
client VM, the static route, `ip rule to 10.91.0.0/16 lookup main priority 5200` and git. The machine `fw1`
of Phase 35 is gone: phase 1 removed the install.

---

## Phase 37 — Kitchen: Repository secrets from 1Password (#379, `kitchen/docs/adr/0002-repository-secrets-from-1password.md`) ⚠️ written, not yet run

The Kitchen reads Repository secrets from one 1Password vault as well, when
`sc-adm kitchen deploy` turns it on. `docs/usage.html`, "Repository secrets
from 1Password", has the rules. The phase runs only with a test service
account: `SANDCASTLE_E2E_1PASSWORD_TOKEN` (the token) and
`SANDCASTLE_E2E_1PASSWORD_VAULT` (the one vault it may read, and nothing
else). Without both, every step is `SKIP`, never `FAIL`. It uses the simulated
GitHub Kitchen of Phases 18 and 22, so it never needs real GitHub OAuth or a
GitHub App. **PASS:** every row. Until a row has a record it counts as not run.

Unit coverage without credentials: `go test ./internal/incusx -run 'OnePassword|UpdateKitchen'`
(the token on stdin and in no command line, each refusal leaving the
environment file as it was, the kept pair, `--no-1password`, an update),
`go test ./internal/cli -run 'OnePassword|SecretList'` and
`go test ./internal/update -run 'OnePassword|PinnedZip'`. The Kitchen's own
reads run against a fake `op` (`KITCHEN_OP_BIN`) in `mise run kitchen:test`.

Setup. Run after Phase 22, on the same Kitchen, with the same `K`, `ORG`, `P`,
`as`, `page` and `post`. Pin the repository's id with `ids`, so the item can
carry it. A person with write access to the vault (not the test service
account, which only reads) creates the item once:

```bash
: "${SANDCASTLE_E2E_1PASSWORD_TOKEN:?skip Phase 37}" "${SANDCASTLE_E2E_1PASSWORD_VAULT:?skip Phase 37}"
VAULT=$SANDCASTLE_E2E_1PASSWORD_VAULT
umask 077; printf %s "$SANDCASTLE_E2E_1PASSWORD_TOKEN" > op-token
ID=4137; OPV=op-e2e-$(openssl rand -hex 12)
ASKS=$'[secrets.API_KEY]\ndescription = "x"\nrequired = true\n[secrets.MIRROR_TOKEN]\ndescription = "y"\nrequired = true\n[secrets.SENTRY_DSN]\ndescription = "z"\nrequired = false\n'
# as a person, once: op item create --vault "$VAULT" --category login --title "$ORG/kitchen" \
#   "github-repository-id[text]=$ID" "MIRROR_TOKEN[password]=$OPV" "API_KEY[password]=op-api-$(openssl rand -hex 8)"
signin() { curl -sS -c "jar-$1" -o /dev/null -d token="$KITCHEN_SIMULATE_GITHUB_TOKEN" -d login="e2e-$1" \
  -d "$2=$ORG/kitchen" -d "ids=$ORG/kitchen=$ID" -d issues="$ORG/kitchen#7" --data-urlencode kitchen_setup="$ASKS" "$K/auth/simulate"; }
signin admin admin; signin reader read; signin writer write
```

| Step | PASS criteria |
|---|---|
| **37a** turn it on | `sc-adm kitchen deploy <Phase 18's flags> --1password-vault "$VAULT" --1password-token-file op-token` exits 0. Its output has `Downloading op 2.43.0, the 1Password CLI, for linux/<arch>...`, `1Password: the Kitchen reads Repository secrets from vault "<VAULT>" (the token sees this vault and no other).`, `The deploy did not check what the token may do in the vault` and `Give its service account read access to this vault and nothing more.`, and `Changed:` names `/usr/local/bin/op` and `/etc/kitchen/env`. Neither stdout nor stderr holds the token. On the Machine `/usr/local/bin/op --version` prints `2.43.0`, `stat -c %a /usr/local/bin/op` prints `755`, and `grep -c '^KITCHEN_1PASSWORD_' /etc/kitchen/env` prints `2` |
| **37b** a refused token changes nothing | Save `sha256sum /etc/kitchen/env` and `systemctl show -p ActiveEnterTimestamp kitchen-web` on the Machine. The deploy with `--1password-vault no-such-vault-e2e --1password-token-file op-token` exits non-zero with `the 1Password token sees no vault named "no-such-vault-e2e"` and `Nothing about 1Password changed on the Kitchen`, and does not show the token. The deploy with `--1password-vault "$VAULT"` and no token, and the deploy with `--no-1password --1password-vault "$VAULT"`, exit non-zero before they touch the Machine. After all three, the saved sum and timestamp are unchanged. A token that sees a second vault is refused the same way; the test account sees one, so the unit tests hold that case |
| **37c** `--env-file` cannot turn it on | a file with `KITCHEN_1PASSWORD_TOKEN=x` is refused with `KITCHEN_1PASSWORD_TOKEN is written by the deploy itself`; one with `KITCHEN_OP_BIN=/tmp/op` is refused with `KITCHEN_OP_BIN cannot be set`. The saved sum is unchanged |
| **37d** an upgrade keeps it | the deploy with Phase 18's flags only ends with `Nothing changed.` and prints `1Password: … vault "<VAULT>" (kept from the earlier deploy; --no-1password drops it).` The saved sum is unchanged |
| **37e** where each value comes from | as `e2e-admin`, `sc kitchen secret list --repo $ORG/kitchen` lists `MIRROR_TOKEN` as `from 1Password` and `SENTRY_DSN` as `no value. The 1Password item $ORG/kitchen has no field SENTRY_DSN.` Set `API_KEY` in the Kitchen (`printf %s "$V" \| sc kitchen secret set API_KEY --repo $ORG/kitchen`): the list shows it as `set in the Kitchen by e2e-admin at …, hides 1Password's`. `--json` has `"one_password":{"state":"holds"}` for both and does not contain `$OPV`; `page admin $K/$ORG/kitchen/secrets` does not contain `$OPV` either |
| **37f** a writer's Box gets the item's value, and the Kitchen's value wins | `post writer $K/$ORG/kitchen/issues/7`. The job's phase 3 `secrets` has `"outcome":"done"` and `page writer $K/jobs/<id>` contains neither `$OPV` nor `$V`. `sc connect -q $P/e2e-writer-kitchen-7 -- 'grep "^MIRROR_TOKEN=" ~/.kitchen-setup/env \| cut -d= -f2-; grep "^API_KEY=" ~/.kitchen-setup/env \| cut -d= -f2-'` prints `$OPV`, then `$V`: the Kitchen's `API_KEY` hides the item's. (Under simulated GitHub the job then fails in phase 4 at `github`, as in Phase 19) |
| **37g** a reader's Launch goes on without it | `post reader $K/$ORG/kitchen/issues/7`. The job does not stop on `MIRROR_TOKEN` for want of a value: its log says that `MIRROR_TOKEN` is not handed to the Box for want of write access, and `grep -c "^MIRROR_TOKEN=" ~/.kitchen-setup/env` on that Box prints `0` |
| **37h** an item that is not the repository's | as the person of the setup, set the item's `github-repository-id` to `1`. A Launch by the writer stops before the Machine with `The 1Password item $ORG/kitchen is for another repository: its github-repository-id is not $ID, GitHub's id of $ORG/kitchen.`, and `sc kitchen secret list` shows `MIRROR_TOKEN` as `no value.` with that sentence. Set the field back to `$ID` |
| **37i** an update keeps it | with a release that carries the Kitchen's asset, `sc-adm update --yes` leaves the saved sum and `/usr/local/bin/op` unchanged |
| **37j** turn it off | the deploy with Phase 18's flags and `--no-1password` ends with `Changed: /etc/kitchen/env, restart of the units`, and `grep -c '^KITCHEN_1PASSWORD_' /etc/kitchen/env` prints `0`. `/usr/local/bin/op` is still there and nothing runs it. `sc kitchen secret list --repo $ORG/kitchen` prints what it printed before 1Password: who set each value, and `no value` for `MIRROR_TOKEN`, and its `--json` has no `one_password` |
| **37k** cleanup | `sc delete $P/e2e-writer-kitchen-7 $P/e2e-reader-kitchen-7 --yes`; `sc kitchen secret unset API_KEY --repo $ORG/kitchen --yes`; `rm -f op-token jar-*`. The person of the setup deletes the item |

## Phase 38 — Kitchen: the ghcr.io pull token (#381) ⚠️ 38b and 38c run once on gutemine (2026-12-15), the rest not yet run

On v0.33.0, 38c failed: Docker writes the server to the helper without a newline, `read -r` returned 1 and the
helper exited without an answer (`error getting credentials - err: exit status 1, out: ```). The fixed helper passed
38c on the same Box.

A Box's own GitHub token cannot pull an organization's private image from GHCR. The Kitchen hands every Box a
classic token with the scope `read:packages` instead. Needs a classic token `pull-token` of an account that can
read one private image `ghcr.io/$ORG/<image>`, and one with a second scope, `wide-token`.

| Step | PASS when |
|---|---|
| **38a** a token with more is refused | `sc-adm kitchen deploy <Phase 18's flags> --ghcr-pull-token-file wide-token` exits non-zero with `must have the scope read:packages and no other`, and `/etc/kitchen/env` is unchanged |
| **38b** turn it on | the deploy with `--ghcr-pull-token-file pull-token` exits 0 and prints `ghcr.io: every Box pulls with the token of <account> (the token's only scope is read:packages).`; `grep -c '^KITCHEN_GHCR_PULL_' /etc/kitchen/env` prints `2` |
| **38c** a Box pulls | after a Launch, `docker pull ghcr.io/$ORG/<image>` on the Box succeeds with no `docker login`; `jq -r '.credHelpers["ghcr.io"]' ~/.docker/config.json` prints `kitchen`; the job log shows no part of the token |
| **38d** a login wins | `docker login ghcr.io` with another account on the Box, then `printf ghcr.io \| docker-credential-kitchen get` (no newline, as Docker sends it) names that account; after `docker logout ghcr.io` it names the pull token's account again |
| **38e** an upgrade keeps it | the deploy with Phase 18's flags only prints `ghcr.io: … (kept from the earlier deploy; --no-ghcr-pull drops it).` |
| **38f** turn it off | the deploy with `--no-ghcr-pull` removes both lines from `/etc/kitchen/env`; the next Launch sends no `GHCR_PULL_` line |

## Phase 40 — Kitchen: agent plugins in every Box (#390, #450, #468, #560) ⚠️ written, not yet run: the unit tests (`images/boxtest`) play the agents; the runner's `steps/61-plugins.sh` has `40a`, `40c-config`, `40d`, `40g`, `40o` and `40p` and no run of them yet, 40l is not in the runner, and no install has these steps

Every Box has pstack, mattpocock-skills, ponytail and tstack's skills in Claude Code, Codex and Antigravity. The image carries the pins of
`images/box/plugins.toml`, and every Launch moves them to the latest release. Needs a Box image built from this
branch (`mise run image:box:build-in-project`, then promoted), a Kitchen with a model proxy (`KITCHEN_PROXY_URL`,
`KITCHEN_PROXY_API_KEY`), and a repository `$ORG/kitchen` with an issue 7. `B` is the Box of that issue.

| Step | PASS when |
|---|---|
| **40a** the image has them | `sc create try-box --image <the new build>` (not launched). On it, with no network: `jq -r '.plugins \| keys[]' ~/.claude/plugins/installed_plugins.json` prints `mattpocock-skills@mattpocock`, `ponytail@ponytail` and `pstack@pstack-claude`; `ls ~/.codex/plugins/cache/*/*` shows `mattpocock-skills`, `ponytail` and `pstack`, each with its version; `ls ~/.gemini/config/plugins` has all three; `jq -c . ~/.config/ponytail/config.json` prints `{"defaultMode":"off"}`; `cat ~/.claude/pstack-models.md` has no line naming `opus`, `fable`, `sonnet` or `haiku`. `agy --version` prints `1.5.31` |
| **40b** every agent lists both skill sets | on `B` after a Launch, `claude -p "List your skills that are named poteto-mode or tdd. Reply with their names only."` names both; the same asked of `codex exec` and of `agy -p` names both. In T3, a new Claude Code thread asked "which skills do you have?" names `poteto-mode` and `tdd` |
| **40c** agy answers through the proxy | on `B`, `agy -p "Reply with OK"` answers without a Google sign-in; `cat ~/.gemini/antigravity-cli/settings.json` has `"modelProvider": "gemini"`; `grep -c '^GEMINI_API_KEY=\|^GOOGLE_GEMINI_BASE_URL=' ~/.kitchen-setup/agent.env` prints `2`; the wrapper adds the model: `agy --model gemini-api://gemini-3-flash -p "Reply with OK"` answers too |
| **40d** a Launch with the plugins already there | **Launch again** at once: the job's step `plugins` closes `already` |
| **40e** a new upstream release | after pstack or mattpocock publishes a release, **Launch again**: the step `plugins` is `done` with a line `claude: pstack <old> → <new>` and the same for `codex:` and `agy:`; `claude plugin list` on `B` names `<new>`; the step is `already` at the Launch after |
| **40f** no GitHub | on `B`, `sudo iptables -I OUTPUT -d github.com -j REJECT` (or block it at the Box's network), and Launch again: the job ends `done`; the step `plugins` has a line starting `!! ` and ends `done`; the other steps ran; the plugins are the ones of 40e; remove the rule |
| **40g** a repository chooses | with `[agents]\nplugins = []` in `$ORG/kitchen`'s `kitchen-setup.toml` on the Launch's branch, a new Box's step `plugins` closes `skipped` with the line `no plugin is asked for`, and `~/.claude/plugins/installed_plugins.json` of a Box made from a bare Ubuntu image holds no plugin. With `plugins = ["pstack"]` a Launch moves pstack only |
| **40h** the pins move | `mise run image:box:update` changes `images/box/plugins.toml` to the latest GitHub release of each plugin (`git diff` shows two `version` lines at most) and prints `== 2. plugins: done` |
| **40i** Antigravity in T3 | on `B` after a Launch with a proxy, `jq -c '.providerInstances.antigravity \| del(.config.apiKey)' ~/.t3/userdata/settings.json` prints `{"driver":"antigravity","enabled":true,"config":{"authMethod":"gemini-api-key"}}`, and `.config.apiKey` is `••••••` (T3 moved the key into `~/.t3/userdata/secrets/`); `stat -c %a ~/.t3/userdata/settings.json` prints `600`; `~/.kitchen-setup/t3-antigravity-key` holds a SHA-256. T3's model picker lists the proxy's Gemini models, not `Enter a Gemini API key`, and a thread on Antigravity answers. **Launch again**: the step `proxy` closes `already`. **New proxy key** (redeploy the Kitchen with another key, then Launch): the step closes `done` and the thread still answers |
| **40j** no proxy, no Antigravity | Launch `B` with an install without a proxy: `jq .providerInstances.antigravity ~/.t3/userdata/settings.json` prints `null`, and T3's other settings are as before. With `"authMethod": "oauth-personal"` set by hand first, the instance stays |
| **40l** tstack's skills (#450) | on `try-box` of 40a, with no network: `cat ~/.claude/skills/full-send/.kitchen-skill` has `set=tstack` and `commit=` the `commit` of `[tstack]` in `images/box/plugins.toml`. On `B` after a Launch: `~/.claude/skills/full-send/SKILL.md`, `~/.codex/skills/full-send/SKILL.md` and `~/.gemini/config/skills/full-send/SKILL.md` exist and show `name: full-send`; `test -x ~/.claude/skills/babysit-pr/scripts/pr-wait` succeeds; `head -1 ~/.kitchen-setup/plugins/claude-tstack` and `head -1 ~/.kitchen-setup/plugins/codex-tstack` print the commit of `git ls-remote https://github.com/t3dotgg/tstack refs/heads/main`, and when main moved past the pin the step `plugins` has `claude: tstack <pin> → <head>` and the same for `codex:` and `agy:`. A Claude Code session asked "do you have a skill named full-send?" says yes, and so do `codex exec` and `agy -p`. `echo mine >> ~/.claude/skills/catch-up/SKILL.md` and `rm -r ~/.codex/skills/full-stop`, then **Launch again**: the step `plugins` has `codex: tstack <head>, its missing skills put back`, `~/.codex/skills/full-stop/SKILL.md` is back, and `catch-up` still ends with `mine`; the Launch after closes the step `already`. With `plugins = ["pstack"]` in `kitchen-setup.toml`, a Launch has `claude: tstack's full-send removed` and keeps the changed `catch-up`. `mise run image:box:update` prints `== 3. skills` and moves `commit` to the head of main |
| **40m** every pack in every agent (#468) | on `B` after a Launch, `bash images/boxtest/skills-live.sh` (from a clone of this repository) exits 0: each of pstack's, mattpocock-skills', ponytail's and tstack's skills is in Claude Code, Codex and agy with the same files as Claude Code's copy; each agent's own list names every skill of each pack that has no `disable-model-invocation: true`; and each agent, in print mode, reads `show-me-your-work`'s `references/decision-log-template.tsv`, `tdd`'s `mocking.md` and `ponytail-help`'s first heading, and runs `babysit-pr`'s `scripts/pr-wait --help`; its column "agy in T3" counts every skill reached through `~/.gemini/config/skills.json`. In T3, a new thread of each provider (Claude, Codex, Antigravity) asked to read the same three files and run `pr-wait --help` answers with their contents |
| **40k** the sandcastle skill | on `B` after a Launch, `head -3 ~/.claude/skills/sandcastle/SKILL.md` and the same under `~/.codex/skills/` show `name: sandcastle`; `cat ~/.claude/skills/sandcastle/.sc-skill-version` has `version=` and `cli=box.sh`. `echo x >> ~/.codex/skills/sandcastle/SKILL.md`, **Launch again**: the step `skill` closes `done` and `diff -r -x .sc-skill-version ~/.kitchen-setup/box/skills/sandcastle ~/.codex/skills/sandcastle` prints nothing; the Launch after closes it `already`. A Claude Code session asked "do you have a skill named sandcastle?" says yes |
| **40n** compaction in the thread | on `B` after a Launch, `jq -c '.hooks.PreCompact, .autoCompactWindow' ~/.claude/settings.json` shows `box/bin/compact-handoff` and `400000`, and no hooks file of Claude Code, Codex or agy names `context-meter`, also on a Box that an earlier Launch gave it. A Claude Code thread in T3 with some work done, sent `/compact`, goes on **in the same thread**: asked for the goal and the next step, it names both. After a merged PR and at a switch to another issue, no agent (Claude Code, Codex, agy) starts a new thread; asked "hand off to a new thread", each does. **Launch again**: the step `compaction` closes `already`. **Run 2026-12-22 on v0.78.0**, a fresh Box for PR #534, in part: the hook, `400000` and no `context-meter` in any hooks file **pass**; a Claude Code thread in T3 went from 43.4k to 10.4k tokens on `/compact`, named goal, code word and next step after it, and stayed the only thread after a pretended merge and an unrelated question, **pass**. Not run: Codex and agy threads, a real merge, "hand off to a new thread", the second Launch, a Box that had the meter |
| **40o** ponytail, not always on (#560) | on `B` after a Launch: `jq -c . ~/.config/ponytail/config.json` prints `{"defaultMode":"off"}`, and `jq '.pluginConfigs["ponytail@ponytail"].options.ledger' ~/.claude/settings.json` prints `false`; `~/.codex/config.toml`'s `[marketplaces.ponytail]` has `source_type = "local"` and a `source` under `~/.kitchen-setup/marketplaces/ponytail-v<tag>`, and `ls ~/.codex/plugins/cache/ponytail/ponytail` is the tag's version. A new Claude Code thread, a `codex exec` and an `agy -p` start without a hook error, and asked "are you in ponytail mode? answer yes or no" each says no; `/ponytail` in a Claude Code thread then turns it on, and `ls ~/.config/ponytail/band/` stays empty or missing. Given an ordinary coding task ("add a --verbose flag to <script>"), whether an agent picks a `ponytail` skill by itself is written down here. With `{"defaultMode": "full"}` in `config.json` before a Launch, it is still `full` after |
| **40p** sc-skills (#560) | on `B`: `sc-skills` lists `pstack`, `mattpocock-skills`, `ponytail` and `tstack`, each `on` with why `default`. `sc-skills off ponytail` prints `ponytail removed (claude)`, `(codex)` and `(agy)` and `New agent sessions are without ponytail.`, and exits 0; `jq -c . ~/.kitchen-setup/packs.json` prints `{"ponytail":"off"}`; `jq . ~/.kitchen-setup/agy-skills.json` names no `ponytail`; a new Claude Code, Codex and Antigravity thread in T3 has no `ponytail` skill. **Launch again** (also after a new ponytail release): the step `plugins` has no `ponytail none` line and ponytail stays out; the relaunch preview shows ponytail `off`, turned off on this Box. `sc-skills off nope` exits 2 and names the four. `sc-skills on ponytail` installs it in the three agents again; `sc-skills off tstack` removes tstack's copies except one the user changed. With `[agents] plugins = ["pstack"]` and no `packs.json`, a Launch has pstack alone, as in 40g |
| **40q** the latest release of every tool (#574) | on `B`, an older Box (launched before #574, `codex --version` older than the newest release), **Launch again** | the step `tools` has a line `<tool> <old> -> <new>` for each tool with a newer release, `herdr aqua:herdrdev/herdr none -> <v>` included; `codex --version`, `claude --version`, `agy --version`, `gh --version`, `node --version`, `herdr --version` on `B` print the versions `~/.kitchen-setup/latest.tsv` names; `grep -c '"' ~/.config/mise/config.toml` counts every tool at an exact version; the job ends `done`. The step's time is in the log's closing line |
| **40r** a relaunch changes nothing (#574) | **Launch again** at once | the steps `tools` and `herdr` close `already`; T3 was not restarted (`systemctl --user show kitchen-t3.service -p ExecMainStartTimestamp` as before); a thread at work in T3 keeps going |
| **40s** a failed download keeps the version (#574) | on `B`, `sudo iptables -I OUTPUT -d github.com -j REJECT` after a newer release of a tool, and Launch again | the step `tools` has `!! <tool>: <v> did not install: ...; keeps <old>` and ends `done`; the job ends `done`; `<tool> --version` prints `<old>`. Remove the rule afterwards |
| **40t** Update T3 with a way back (#574) | with a newer T3 in `~/.kitchen-setup/t3-next`, **Update T3** | the log has `T3 <new> answers`; `ls -d ~/.t3/userdata.before-<old>` exists; T3's threads are listed. A T3 that does not answer (tested in `images/boxtest/tools.sh`) ends with `!! T3 <new> did not answer (...): back on T3 <old>, with its threads as before the update` and the old threads |
| **40u** a T3 that keeps an older Codex (#574) | on a Box whose T3 was started through its shim (before #574) and runs the newest T3, after a relaunch moved Codex: the Dashboard card, `sc box changes <box>`, then **Update / relaunch box** with **Restart T3 now** checked | the card shows `· Codex <old> running, <new> installed`; `sc box changes` prints `T3 <v> runs with Codex <old>, <new> is installed: Update T3 restarts T3`; the sheet offers **Restart T3 now** `Codex <old> → <new>`; the job's log has `T3 <v> runs with Codex <old> (<new> installed): restarting T3`; afterwards the card has no Codex note and T3's model picker lists the models of Codex `<new>`. A T3 that `box.sh serve` started gets no offer (tested in `images/boxtest/tools.sh`, `kitchen/tests/box_state_script.rs`) |
| **40u** herdr (#574, #575) | on `B` after a Launch: `herdr --version` answers; `herdr integration status` shows claude and codex installed; `~/.claude/settings.json` has herdr's `SessionStart` hook and the Box's `PreCompact` `compact-handoff` hook; the Box's "Add to herdr" link opens it in herdr, and a Claude Code and a Codex session started there show their state. Change `~/.config/herdr/config.toml` and Launch again: it stays, and the step `herdr` closes `already` |

## Phase 41 — Kitchen: the git cache on /workspace (#394, ADR-0040) ✅ 41a–41g PASS 2026-12-15 in the Kitchen e2e runner (`scripts/kitchen-e2e.sh run 41`, steps/61-git-cache.sh), against kitchen-mock: pull request 2 and the repository stand in for issues 7 and 9, and the mirror is `/workspace/.kitchen/git/github.default.kt/acme/widgets.git`; 41h and 41i are not automated, and 41h is not yet run; not yet run on a real install

A Launch clones from bare mirrors on the Launch Project's `/workspace` volume. Needs a Kitchen deployed from this
branch, a Box image built from it (`mise run image:box:build-in-project`, then promoted), and a repository
`$ORG/kitchen` with issues 7 and 9. `P` is the Launch Project's Sandcastle Path, `B7` and `B9` the Boxes of the two
issues, `M` the mirror `/workspace/.kitchen/git/github.com/$ORG/kitchen.git`. The step `repo` runs a plain
`gh repo clone`; its `git clone` takes the mirror through `box/bin/git`, the Box's `git` wrapper (ADR-0040,
decision 5), so 41b–41e check the wrapper too.

| Step | PASS when |
|---|---|
| **41a** on by default | after `sc-adm kitchen deploy` without `--git-cache`, the Kitchen's environment file holds `KITCHEN_GIT_CACHE="true"` |
| **41b** the first Launch makes the mirror | Launch issue 7. The job ends `done`. On `B7`: `grep -x KITCHEN_GIT_CACHE=1 ~/.kitchen-setup/env` matches; `git --git-dir=$M rev-parse HEAD` prints origin's default branch's commit; `ls $M/kitchen-used` exists; `ls ~/kitchen/.git/objects/info/alternates` fails (the clone does not depend on the mirror) |
| **41c** no credential in the mirror | on `B7`: `git --git-dir=$M config --list` has `remote.origin.url=https://github.com/$ORG/kitchen.git`, `gc.auto=0` and no `credential`, no `@` in a URL; `grep -rlE 'ghs_\|ghu_\|x-access-token' $M` prints nothing; `git --git-dir=$M for-each-ref refs/pull \| wc -l` prints `0` |
| **41d** the second Box clones from the mirror | push a commit to the default branch, then Launch issue 9. The step `repo` of the job is shorter than 41b's; on `B9`, `git --git-dir=$M log -1 --format=%H` is the new commit (the mirror was updated first), `ls ~/kitchen/.git/objects/info/alternates` fails |
| **41e** a broken mirror costs nothing | on `B7`, `echo x > $M/HEAD`; delete `B9` and Launch issue 9 again: the job ends `done`, and `git --git-dir=$M rev-parse HEAD` works again (the mirror was made again) |
| **41f** the repository's setup can use it | in a shell on `B7`, `kitchen-git-cache https://github.com/$ORG/kitchen.git` prints `$M`; `KITCHEN_GIT_CACHE=0 kitchen-git-cache https://github.com/$ORG/kitchen.git` prints nothing and exits 0 |
| **41g** turned off | `sc-adm kitchen deploy --git-cache=false` (the other flags as before): the environment file holds `KITCHEN_GIT_CACHE="false"`. Delete `B9` and Launch issue 9: `grep -x KITCHEN_GIT_CACHE=0 ~/.kitchen-setup/env` matches on the new Box, and `stat -c %Y $M/kitchen-used` is the same as before the Launch. Deploy again without the flag to turn it back on |
| **41h** every clone on the Box | in a shell on `B7`: `git clone -q https://github.com/$ORG/kitchen.git /tmp/k41` exits 0 and touches `$M/kitchen-used` (`stat -c %Y` is newer than before); `ls /tmp/k41/.git/objects/info/alternates` fails. `git clone -q --bare https://github.com/$ORG/kitchen.git /tmp/k41.git` exits 0 and leaves `$M/kitchen-used` as it was (an option the wrapper does not know is git's alone) |
| **41i** cleanup | `sc delete $P/<B7> $P/<B9> --yes`. The mirror stays on `/workspace`; the helper removes it after 30 days without a Launch |

---

## Phase 42 — Kitchen: Repository images (#395) ⚠️ in part: the commands a bake needs measured on the local Kitchen E2E (2026-12-15, `dir` storage driver); the bake and the Launch from its image not yet run as steps; gutemine not yet measured

A Repository image is the saved disk of a Box on which the repository's setup already ran
(`images/box/README.md`, "Repository images"). A writer's new Box starts from it, so phase 4 repairs instead of
doing the whole setup. Needs a Kitchen with a GitHub App (the mock GitHub of Phase 19's `mock-*` steps, or a real
one): a bake uses the App alone. With simulated GitHub and no App, every bake fails in its first lines. Needs a
repository `$ORG/kitchen` with an issue 7, a person `e2e-writer` who can write to it, a person `e2e-reader` who
can only read it, and the Launch Project `P` (`boxes`). `A=kitchen-repo-<owner>-<repo>` in lower case. Read jobs
with `sc kitchen job show <n>` (Phase 33f) and aliases with `sc image alias list --project $P --json`.

Unit coverage without an install: `go test ./images/boxtest/` (`generalize` on a set-up Box), `go test
./internal/cli -run ImageAlias` (`sc image alias`), and in `kitchen/` `cargo test --test repository_images --test
repository_image_bake --test repository_image_triggers`.

**PASS:** every row. Until a row has a record it counts as not run.

| Step | PASS when |
|---|---|
| **42a** generalize leaves nothing of the Launch | on a Box after a Launch with a proxy, `bash ~/.kitchen-setup/box/box.sh generalize` exits 0. None of these is left: `~/.t3/userdata`; in `~/.kitchen-setup` `.env`, `github-renewal`, `github-refresh`, `jot-token`, `t3-antigravity-key`, `ports-opened`, `t3.log`, `t3.log.1`, `ghcr-login`, `kitchen-setup.toml`, `github-token.lock`, `*.new`; Claude Code's `projects`, `sessions`, `history.jsonl`, `todos`, `shell-snapshots`, `statsig`, `.credentials.json` and `~/.claude.json`; Codex's `sessions`, `history.jsonl`, `log`, `auth.json` and `state_*.sqlite`; the bash, zsh, Python, Node and less histories; `~/.config/gh/hosts.yml`. `wc -c ~/.kitchen-setup/env ~/.kitchen-setup/agent.env` prints `0` for both. `git config --global user.name` and `user.email` print nothing. `systemctl --user is-enabled kitchen-t3.service kitchen-t3-keep.target` prints no `enabled`, and neither is `active`. `jq .auths ~/.docker/config.json` prints `null`, and `credHelpers` is still there. The clone, `~/.kitchen-setup/box`, `~/.t3/runtime`, the plugins, the skills and the instructions are still there. A second `generalize` prints `already` for every step and no `removed` line. Launch the Box again afterwards: T3 and its pairing come back. With `sudo` that asks for a password (or a `journalctl` that fails), the step `journal` ends `failed` with a `!!` line and `generalize` exits 1 |
| **42b** a bake saves a build and moves the alias | after a writer's Launch that ends `done` and finds no image, its log has `Repository image $A: there is none, so the Kitchen bakes it again (job <n>)`. Job `<n>` has kind `bake` and the Machine `bake<owner><repo><8 hex>` (letters and digits only, no dash), ends `done`, and has the phases `machine`, `files`, `secrets`, `box`, `generalize`, `image`, `alias`, `remove`. Its log has `$A names $A-<YYYYMMDD-HHMMSS>, before nothing`. `sc image alias list` shows `$A` and the build with one fingerprint, and `$A`'s description is one line `kitchen-repo-image repository=<GitHub id> build=$A-<time> base=<the fingerprint of kitchen-box-latest> setup=<64 hex> secrets=<64 hex> siblings=-` (or the siblings, comma-separated). No Repository secret's value is in the description or the job's log. The log's last phase ends with `<bake Machine> deleted`, and `sc ls $P` has no bake Machine |
| **42c** current and previous build stay | a second and a third bake (redeploy with another `kitchen-box-latest`, or change `mise.toml` on the default branch, and Launch as the writer). After the second, the log says `$A names <build 2>, before <build 1>` and both builds are listed. After the third, `<build 1>` is gone, and `<build 2>` and `<build 3>` are listed |
| **42d** a failed bake leaves the alias | make the bake fail after phase 1 (for example a `mise.toml` whose task `setup` exits 1 on the default branch). The bake ends `failed` with `The bake failed in phase … The Repository image is as it was.` `$A` names the same fingerprint, with the same description, as before. The failed bake's log ends with `<bake Machine> deleted`, and `sc ls $P` has no bake Machine: it held the Repository secrets |
| **42e** a writer's Launch starts from the image | `post writer $K/$ORG/kitchen/issues/7` for a Box that does not exist. Its phase 1 says `creating from $A (Repository image $A-<time>), with nesting` and the job ends `done`. The `sc create` it ran names `--image <the full fingerprint $A named>`, not `$A` (`journalctl -u kitchen-queue` or a stand-in `sc`). Phase 4's time is compared with a Launch of the same Box from `kitchen-box-latest` in the gutemine table below. At the end the log has `Repository image $A: up to date`, and no bake is queued |
| **42f** a reader's Launch uses the Box image | `post reader $K/$ORG/kitchen/issues/7`. Its phase 1 says `creating from kitchen-box-latest` and names no Repository image. On that Box `grep -c` of any Repository secret's name in `~/.kitchen-setup/env` prints `0` |
| **42g** an image this Launch may not use | with an image baked while `kitchen-setup.toml` named a sibling the writer's token does not reach now, the writer's Launch says `Repository image $A: it holds <sibling>, which this launch's token does not reach, so the Box starts from the Box image` and creates from `kitchen-box-latest`. An alias `$A` whose description is changed by hand to `x` (`sc image alias set $A $A --description x --project $P`) gives `its description does not say what it holds` |
| **42h** fallback on a failed create | make every create from `$A` fail, with a stand-in `sc` whose `create` from `$A`'s fingerprint exits 1 (as `a_create_that_fails_from_the_repository_image_falls_back_to_the_box_image` in `kitchen/tests/repository_images.rs` does). The Launch's phase 1 says `!! no Box from the Repository image; the next try is from kitchen-box-latest`, then `creating from kitchen-box-latest`, and the job ends `done` in the same attempt |
| **42i** a stale image is baked again | with an image up to date, each of these, one at a time, makes the next writer's Launch say `Repository image $A: <why>, so the Kitchen bakes it again (job <n>)`: a promote of another `kitchen-box-latest` (`the Box image moved since its bake`), a new value of a Repository secret (`a Repository secret changed since its bake`), a change of `kitchen-setup.toml` or `mise.toml` on the default branch (`kitchen-setup.toml or mise.toml changed on the default branch since its bake`). A Launch while that bake runs says `a bake of it is under way` and queues no second one. The Launch itself starts from the stale image. A writer's Launch of an issue whose branch has a `kitchen-setup.toml` that asks for other secrets than the default branch's says `Repository image $A: up to date` and queues no bake |
| **42j** daily, and Cleanup | a repository with a writer's Launch that ended `done` in the past 14 days and no bake job in the past 24 hours gets a bake job within a minute, started for its newest writer's Launch's starter; a repository with only readers' or failed Launches gets none. With the Kitchen's clock or the job rows moved past 30 days without a Launch, a Cleanup run in act mode ends its summary with `<n> old Repository image(s) removed.`, and `sc image alias list` has no `$A` and no build of it. In report mode it says `would be removed.` and removes nothing. A repository with an unfinished bake keeps its images |
| **42k** the units | Phase 18c: `systemctl is-active kitchen-web kitchen-queue kitchen-bake kitchen-scheduler.timer` prints `active` four times. A bake job runs under `kitchen-bake` (`journalctl -u kitchen-bake` names it), and a Launch queued while it runs starts at once under `kitchen-queue` |
| **42l** off | the deploy with `--env-file` holding `KITCHEN_REPOSITORY_IMAGES=false`: a writer's Launch creates from `kitchen-box-latest` and its log has no `Repository image` line, no bake is queued after it or daily, and Cleanup does not look at images |

**Measured on the local Kitchen E2E (2026-12-15, the `dir` storage driver).** As the Kitchen's restricted
certificate on its Machine, which has no `incus` binary:

- `sc image save` of a 2.1 GB Box took 191 s.
- `sc image alias set` and `sc image alias list` work, and so does `sc image rm`.
- `sc create` from the Repository image took 32 s. The `dir` driver makes a full copy, so this says nothing about
  ZFS. Whether de01 clones an image into an instance with `zfs clone` is still open.
- `sc image rm <stable alias>` deletes the image and every alias of it. So Cleanup removes each image by one of its
  names, once.

| Measurement on gutemine | Result |
|---|---|
| A new `moyn-dev/7os-home` Box from its Repository image: phase 4, against job 33 (~235 s from `kitchen-box-latest`) | **TODO, not yet measured** |
| A new `moyn-dev/sandcastle-incus` Box from its Repository image: phase 4, against job 40 (~180 s from `kitchen-box-latest`) | **TODO, not yet measured** |
| `sc create` from a Repository image on ZFS (de01) | **TODO, not yet measured** |
| The size of the 7os-home Repository image | **TODO, not yet measured** |

---

## Phase 43 — Kitchen: Boxes act as their launcher on GitHub (#409, `kitchen/docs/adr/0003-launcher-token-boxes.md`) ⚠️ written, not yet run: no runner step and no install has these steps

A Kitchen deployed with `KITCHEN_BOX_TOKEN=launcher` (`sc-adm kitchen deploy
--box-token launcher`) hands a new Box its launcher's own GitHub App user token
and keeps the refresh token itself. The default, `app`, is every phase above,
unchanged. These steps run with simulated GitHub, whose tokens reach nothing:
they prove what the Kitchen hands, when it refreshes and who it lets in. 43g
needs a GitHub that mints user tokens. `$K` is the Kitchen's URL, `$P` the
Launch Project, `$ORG` the organization, and `e2e-launcher` a person signed in
with `write=$ORG/kitchen`, `issues=$ORG/kitchen#7,$ORG/kitchen#8`. Read the
Box's token on the Box with `sc connect -q $P/e2e-launcher-kitchen-7 -- 'bash
~/.kitchen-setup/box/github-token.sh get'`, and renew it by hand with `curl
-sS -w '\n%{http_code}' --data-urlencode secret=<GH_RENEWAL_SECRET of the
Box's ~/.kitchen-setup/github-renewal> $K/api/github-token`. **PASS:** every
row. Until a row has a record it counts as not run.

| Step | Do, and what must be observed |
|---|---|
| **43a** the mode shows (not scripted, not yet run) | on a Kitchen deployed with `--box-token launcher`: `sc kitchen status --json` has `"box_token": "launcher"`, and `sc kitchen github-app --json` for a Kitchen admin has the same key; the admin page `/admin/github-app` reads `Box token: launcher.`. On a Kitchen deployed without the flag both answers have no `box_token` key and the page reads `Box token: app.` |
| **43b** a launch hands the launcher's token (not scripted, not yet run) | launch `$ORG/kitchen#7` as `e2e-launcher`. The job ends as done, and its log has `github: e2e-launcher's own GitHub token.`. On the Box, `github-token.sh get` prints `ghu_` and 36 letters and digits, and `grep -c '^GH_REFRESH\|ghr_' ~/.kitchen-setup/env ~/.kitchen-setup/github-renewal` prints `0` for both files. The job's log has no `ghu_` and no `ghr_` |
| **43c** the Box is its launcher's alone (not scripted, not yet run) | as `e2e-admin`, signed in with `admin=$ORG/kitchen`: the job's page, `/boxes/e2e-launcher-kitchen-7/terminal` and `sc box pair e2e-launcher-kitchen-7` answer `404`. `e2e-launcher` gets `200` on the job's page and the terminal |
| **43d** a renewal answers the same token until it nears its end (not scripted, not yet run) | the renewal `curl` answers `200` with `access_token=` the token of 43b and `expires_at=` about eight hours after the sign-in. A second renewal answers the same |
| **43e** rotation (not scripted, not yet run) | sign `e2e-launcher` in again with `token_minutes=5` added to `/auth/simulate`, and launch `$ORG/kitchen#8`. Renew the Box of `#7`, then the Box of `#8`: both answer `200` with one and the same new `ghu_` token, different from the one of 43b, and `expires_at` about eight hours ahead. A third renewal answers that token again |
| **43f** sign-out ends the renewals (not scripted, not yet run) | sign `e2e-launcher` out in the browser (`POST /sign-out`). The renewal answers `403` and its body holds `launch the Box again after signing in to the Kitchen.`. Sign in again: the renewal answers `200` with the new sign-in's token. The same `403` follows `sc kitchen sign-out` as `e2e-launcher`, and `sc kitchen token revoke --login e2e-launcher --yes` as a Kitchen admin |
| **43g** a shared Box keeps the App's token (not scripted, not yet run) | on a Kitchen first deployed in app mode, launch `$ORG/kitchen#7` as `e2e-launcher`, redeploy with `--box-token launcher` and launch it again. The job ends as done, its log has `keeps the Kitchen's GitHub App token` and `Delete the Box and launch again to give it your own GitHub token.`, `github-token.sh get` prints `ghs_`, and `e2e-admin` still gets `200` on its terminal. After `sc box delete e2e-launcher-kitchen-7 --yes` the same launch hands a `ghu_` token and `e2e-admin` gets `404` |
| **43h** the token reaches another owner (not scripted, not yet run; needs a real GitHub App installed on two owners) | with the App installed on `$ORG` and on a second owner, launch a Box of `$ORG/kitchen`. On the Box `git clone https://github.com/<second owner>/<repository> /tmp/o && echo cloned` prints `cloned`, a `git push` of a branch there works, and `gh pr create` opens a pull request whose author is the launcher |

Feature coverage (`mise run kitchen:test`): `tests/launcher_token.rs` (the
mode, the Launch, who is let in, a shared Box, no grant, siblings, renewal,
rotation, sign-out, revocation, the 30-day expiry, back in app mode),
`tests/github_grant.rs` (keep, refresh, one refresh for two renewals at once, a
refresh a sign-in overtook, GitHub ending or failing a refresh, forget), and
`images/boxtest/tools.sh` (`a launcher's user token is taken whole`).

---

## Phase 44 — Kitchen: an infra Box deploys to a second install with the Incus client certificate from its secrets (#429) ⚠️ written, not yet run: no runner step and no install has these steps

A Box of an infra repository gets the Incus admin client certificate as two
Repository secrets and reaches a second Sandcastle install with `incus` and
`sc-adm` (`images/box/README.md`, "An infra Box"). Sign in with simulated
GitHub, never real GitHub OAuth. `$K` is the Kitchen's URL, `$P` the Launch
Project, `$ORG` the organization, `$T` the second install's Incus API URL,
and `e2e-infra` a person signed in with `write=$ORG/infra`,
`kitchen_setup=` the `kitchen-setup.toml` below. The fixture repository
`$ORG/infra` has that file, `incus-remotes` with the line `target $T`, and the
README's example setup script as its `mise run setup`. Make a test client
certificate and trust it on the second install only:
`openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes
-keyout infra.key -out infra.crt -subj /CN=e2e-infra -days 2` and
`incus config trust add-certificate <second>: infra.crt`.

```toml
[secrets.INCUS_CLIENT_CRT]
description = "PEM client certificate trusted as admin on the target Incus remotes"
required = true
[secrets.INCUS_CLIENT_KEY]
description = "its private key, PEM"
required = true
```

| Step | Do, and what must be observed |
|---|---|
| **44a** the clients are in the Box image (not scripted, not yet run) | on any Box from `kitchen-box-latest`: `box.sh tools` names `incus sc sc-adm op` in its `check` step; `sc version`, `sc-adm --help` (its first line is `Manage Sandcastle shared infrastructure and user accounts`), `incus version` and `op --version` answer |
| **44b** the secrets reach the Box as PEM (not scripted, not yet run) | set both values with `sc kitchen secret set INCUS_CLIENT_CRT --repo $ORG/infra --from-file infra.crt` and the same for `INCUS_CLIENT_KEY` with `infra.key` (or as fields of the vault item `$ORG/infra`, Phase 37), and launch `$ORG/infra` as `e2e-infra`. The job ends as done, the log has `secret INCUS_CLIENT_CRT: set` and no line of either PEM. On the Box, `~/.config/incus/client.crt` and `client.key` are mode `600` and byte-identical to `infra.crt` and `infra.key` |
| **44c** the Box reaches the second install (not scripted, not yet run) | on the Box: `incus info target:` exits 0 and names the second install's server, and `incus remote list` lists `target` at `$T`. `SANDCASTLE_REMOTE=target sc-adm tenant list` answers from the second install |
| **44d** the setup runs again cleanly (not scripted, not yet run) | launch `$ORG/infra` again: the setup sets the URL of `target` again instead of failing on an existing remote, and 44c still holds |
| **44e** a Repository image holds no key (not scripted, not yet run) | bake `$ORG/infra` (Phase 42). The bake's `generalize` phase prints `removed /home/<user>/.config/incus`. On a Machine created from the new build, `~/.config/incus` does not exist until a Launch runs the setup |
| **44f** the risk is as documented (not scripted, not yet run) | as a second member of the Shared Tenant, `sc incus exec` into the Box reads `client.key` (#278, accepted); deleting the Box leaves the certificate trusted on the second install, and `incus config trust remove <second>:<fingerprint>` ends it |

Unit coverage: `images/boxtest/tools.sh` (generalize removes
`~/.config/incus`, the check step names the new commands) and
`a_pem_value_survives_box_sh_secrets` in
`kitchen/src/actions/launch/secrets.rs` (the Launch's quoting and the real
`box.sh secrets` carry a PEM value byte for byte).

## Phase 45 — Kitchen: the sessions explorer, sessions kept for good (#436) ⚠️ written, not yet run: no runner step and no install has these steps

Every agent session that ran in a Box (Claude Code, Codex, T3) is captured
while the Box runs, kept for good, indexed, and filtered, searched, read,
rated, evaluated and exported on `$K/stats`. Run after Phase 19 (19a to 19f)
and Phase 20m on the same Kitchen, with the queue worker, the bake worker
(`kitchen-bake.service`, which now takes the queue `sessions`) and the
scheduler running, before Phase 25 deletes the Box. Sign in with simulated
GitHub, never real GitHub OAuth. `$K`, `$ORG`, `$P` are Phase 19's;
`e2e-reader` reads `$ORG/kitchen`, `e2e-outsider` cannot. Feature coverage
without an install: `mise run kitchen:test` (`tests/session_capture.rs`,
`tests/session_index.rs`, `tests/sessions_explorer.rs`, `tests/delete.rs`
`the_delete_keeps_its_archive_in_the_row_of_the_boxs_capture` and
`without_a_keep_time_no_archive_and_no_file_is_ever_removed`, and the parsers'
unit tests).

| Step | PASS criteria |
|---|---|
| **45a** the worker takes the queue | On the Kitchen's Machine `systemctl cat kitchen-bake.service` has `ExecStart=/usr/local/bin/kitchen queue:work --queue=bakes,sessions`, and `/etc/kitchen/env` has `KITCHEN_ARCHIVE_DAYS="0"` on a fresh deploy |
| **45b** a capture while the Box runs | In the running Box `e2e-kitchen-kitchen-7`, send one prompt in Claude Code, one in Codex and one in T3. Within 20 minutes `sqlite3 /var/lib/kitchen/data/kitchen.sqlite "select file, fingerprint is not null, deleted_at from archives where machine='e2e-kitchen-kitchen-7'"` shows one row with a file named `e2e-kitchen-kitchen-7-<id>-capture-<UTC time>.tar.zst`, a fingerprint and no `deleted_at`; `$K/archives/<id>` of that row is a `404`. The Box's home has no `~/.kitchen-capture.tar` left. With no new prompt, the next capture 15 minutes later fetches nothing: the row's `file` and `captured_at` stay the same |
| **45c** the index | Within 5 more minutes `$K/stats` lists three sessions of `B-<id>`, one per agent (`Claude Code`, `Codex`, `T3`), each with its started time, duration, prompts, tool calls, errors, tokens and, for Claude Code, a cost. `kitchen sessions:index` on the Kitchen's Machine prints `0 archives to index.` and the number of sessions indexed |
| **45d** filters and search | On `$K/stats`, `Agent: Codex` leaves the Codex session; `Box: B-<id>` leaves the Box's three; a search for a word of the Claude Code prompt leaves that session with the word marked in a snippet; each filter is in the URL, and the back button and a copied URL give the same list. `Sort` by tokens and paging keep the filters. The page shows what archives and captures take (`Archives and captures take …`) |
| **45e** a session's page | A row opens `$K/stats/sessions/<n>`: the session's numbers (tool error rate, retries, tokens per prompt, time to the first commit and to the PR when there were any), `Prompts (n)` with each prompt copyable and `Copy all prompts`, and `Transcript` with the replies, thinking and tool calls; `Show more` reads the next part until `The end of the session.` A Claude Code session of the running Box links `Follow it live` to `$K/boxes/e2e-kitchen-kitchen-7/sessions/<id>`; a subagent links its parent, and the parent lists it. The same page reads a Codex and a T3 session. Above the numbers it shows what happened: the tags, the facts row, `What stands out`, `Where the time went`, `What filled the context` and `Context, turn by turn`; an agy session reads `not available` for its times, cost and context, never 0. The page of the T3 thread and that of the Claude Code session it ran on show the same numbers and link each other. `Show it` on a finding, a mark on the chart (also with Tab and Enter) and `Evidence` open the transcript at that moment, marked; in a transcript longer than one part the request is `?at=<time>` and `Not shown: x% to y% of the transcript` stands where parts are missing |
| **45f** access | As `e2e-reader` the list shows the Box's sessions and a session's page opens; as `e2e-outsider` the list shows none of them, a search for the same word finds nothing, `$K/stats/sessions/<n>` is a `404`, and the export holds none of them |
| **45g** rating | As `e2e-reader`, rate a session 4 with a note: the page says who rated it and when; `Rating: 4` on the list leaves it. A rating of 6 is refused on the form |
| **45h** evaluation | With `KITCHEN_SUMMARY_MODEL_URL` and `_KEY`, or `KITCHEN_PROXY_URL` and `_API_KEY`, set (kitchen-mock answers the Messages API), `Evaluate with the model` shows `The model is evaluating the session.` and then five questions, each `Yes`, `Partly`, `No` or `Unknown` with a reason, where time was wasted and a summary; `Evidence` on every answer but `Unknown` opens its moment. The mock must answer in that shape with an `at` copied from the question; an answer with another time shows `Unknown`, and one of another shape `The evaluation failed: the model's answer is no evaluation.` `Evaluation: partly` (or what goal reached said) on the list leaves it; an unknown one is under no verdict. Rate the session 1 after a `Yes` for goal reached: the page says that the model and the rating disagree. An evaluation from before the update still shows its verdict. Without a model the button is absent and `POST $K/stats/sessions/<n>/evaluation` is a `404` |
| **45i** export | `Export JSONL` and `Export CSV` download `sessions.jsonl` and `sessions.csv` with the filtered sessions and their prompts; a repository secret's value appears in neither, nor on any page, also one set after the session was indexed. Right after such a secret is set, `sqlite3 /var/lib/kitchen/data/kitchen.sqlite "select redaction_stale from archives where box_id=<id>"` is above 0, and a search for any word of that prompt finds no session until it is 0 again (within 5 minutes, the next index run). A search for the value on `$K/stats` (and the export with it as `q`) finds no session before or after, also typed in lower case or with its punctuation as spaces; after the run, another word of the same prompt finds it again, and `select text from agent_session_prompts` holds `[secret]` where the value was. A value of another repository's secret typed into this Box's prompt is found by a search for it |
| **45j2** a capture only grows | In the running Box, delete one Claude Code transcript file under `~/.claude/projects` and one T3 thread (in T3's UI). After the next capture, `$K/stats` still lists both sessions with their ratings, the deleted thread's page shows its transcript, and the capture's tar (`zstd -dc <file> \| tar -t`) still has the transcript file and one `.kitchen-kept/<UTC time>/.t3/userdata/statev2.sqlite`. A further capture with no thread deleted adds no second kept copy |
| **45j3** a capture that cannot be read | On the Kitchen's Machine, overwrite the running Box's capture file under `/var/lib/kitchen/app/storage/app/private/archives/` with a few bytes (keep a copy), then send a prompt in the Box. After the next capture the old row has `unreadable` set and the same `file`, the file is still the few bytes, a new capture row holds the new snapshot, and `$K/boxes/e2e-kitchen-kitchen-7/stats` says `A capture of this Box could not be read`. The capture after that, with no new prompt, fetches nothing. While the Box runs, a session in both the old row and the new capture is listed once on `$K/stats`. A Phase 25 delete started while the broken row was still the capture (before the next capture run) sets it aside the same way, logs `the last capture cannot be read`, and goes on: the Box is deleted, and both rows have `deleted_at` set, the broken one with its file unchanged. A row set aside earlier gets `deleted_at` with the Box's delete too, and its sessions stay listed as a deleted Box's; a value a Launch gave the Box from 1Password, typed into a prompt before the row was set aside, shows as `[secret]` on that session's `$K/stats/sessions/<id>` page after the delete. Nothing under `/var/lib/kitchen/app/storage/app/private/scratch/` is older than an hour after the next capture run |
| **45j** the delete keeps one archive | Phase 25's delete of the Box leaves one row in `archives` for it, the capture's row with the delete's file and `deleted_at` set, and the job's log line `kept N file(s) of the last capture that the Box no longer has` for 45j2's file; the session pages keep their ids and the rating of 45g |
| **45k** a Box lost outside the Kitchen | Launch `e2e-kitchen-kitchen-9`, send a prompt, wait for its capture (45b), then `sc delete` its Machine from the Kitchen's Machine with the Kitchen's `sc`. After the first capture run without the Machine its row has `missing_since` and no `deleted_at`; within 30 minutes its capture row has `deleted_at` and `lost = 1`, the Dashboard's Deleted view lists the archive, and its sessions stay on `$K/stats`. While `sc ls` fails (stop the tenant's Incus answer for one capture run, if the install allows it), nothing is marked lost. Then the relaunch: launch `e2e-kitchen-kitchen-11`, wait for its capture, `sc delete` its Machine and launch it again at once. The relaunch's log shows `sc create`, the first capture row has `deleted_at` and `lost = 1` before the new Machine's first capture, and the new Machine's capture is a second row; the first row's sessions and ratings stay on `$K/stats` |
| **45l** links | A Box's statistics page and an archive's page link to `$K/stats?box=B-<id>`, the list filtered to that Box |

## Phase 46 — Kitchen: a Box asks for a grant on GitHub (#435) ⚠️ written, not yet run: no runner step and no install has these steps

A Box asks the Kitchen for a separate token for one repository with more
permissions than its own token: `github-token.sh ask <repository> <name:level>...`.
The Kitchen answers only when the Box's repository's **default branch**
`kitchen-setup.toml` approves it in `[[github.grants]]`, and checks everything again
at every ask: the launcher's membership and live access to the repository, the
Box's audience, and the installation's grant. The Box's own token never changes.
The Box re-asks shortly before the grant's token expires, so removing the entry on
the default branch ends the grant within an hour, with no Launch.
`images/box/README.md`, "The GitHub token", has the Box's commands.

```toml
[[github.grants]]
repository = "studio"
permissions = ["workflows:write"]
```

| Step | Do, and what must be observed |
|---|---|
| **46a** an approved grant on the Box's own repository (not scripted, not yet run) | the default branch of `$ORG/kitchen` has the entry above with `repository = "kitchen"`. On a Box of `$ORG/kitchen`: `bash ~/.kitchen-setup/box/github-token.sh ask $ORG/kitchen workflows:write` exits 0 and prints the repository and `contents:write pull_requests:write issues:write workflows:write` (a grant on the Box's own repository keeps what its own token may do there); `github-token.sh grants` lists it; `~/.kitchen-setup/github-grants/` holds one file of mode `600`. The mint GitHub recorded names `repository_ids` of `$ORG/kitchen` alone and `contents: write`, `issues: write`, `metadata: read`, `pull_requests: write`, `workflows: write` |
| **46b** no entry, no grant (not scripted, not yet run) | the same ask for a repository the default branch does not list exits non-zero, writes no file, and prints the Kitchen's sentence with the `[[github.grants]]` entry to add. A Box whose file has no `[[github.grants]]` at all gets the same refusal |
| **46c** a grant is never more than the launcher has (not scripted, not yet run) | an entry for a repository where the launcher can only read: `ask <it> contents:write` is refused, and the sentence names the launcher's access |
| **46d** another repository needs a Box only its launcher reaches (not scripted, not yet run) | on a shared Box (no `[github] repositories`), an approved entry for another repository is refused, and the sentence says to launch a Box that names a sibling. On a launcher-alone Box the same ask succeeds |
| **46e** a permission outside the list is refused (not scripted, not yet run) | `ask $ORG/kitchen administration:write` exits non-zero with `400` and the sentence that lists what may be granted; a file with `permissions = ["administration:write"]` stops the Launch with the parser's refusal, in both readers |
| **46f** git and gh pick the grant's token (not scripted, not yet run) | after 46a, `git config --global --get credential.https://<GitHub host>.useHttpPath` is `true`; `printf 'protocol=https\nhost=<GitHub host>\npath=$ORG/kitchen.git\n\n' \| ~/.kitchen-setup/box/bin/git-credential-kitchen get` prints the grant's token as `password=`, and with the path of another repository the Box's own token |
| **46g** a workflow push (not scripted, not yet run; needs a real GitHub App with Workflows: Read and write, and a ruleset on the default branch that requires a reviewed pull request with stale approvals dismissed) | on a Box of a repository whose default branch approves `workflows:write` for it: a commit that changes `.github/workflows/*.yml` pushes after `ask`, and is refused with `without workflows permission` before it. For an unlisted sibling the same push stays refused, and so it does for a repository whose file has no `[[github.grants]]`. Remove the entry on the default branch: the next `ask` (or a renewal of the grant) is refused |
| **46h** an unreviewed default branch approves nothing (not scripted, not yet run) | sign in again at `/auth/simulate` with `unreviewed=$ORG/kitchen` beside the `kitchen_setup` of 46a: the ask of 46a exits non-zero with `403` and the sentence `$ORG/kitchen approves no grant until a ruleset on its default branch main requires a pull request with at least one approving review that a later push does not keep`. On real GitHub the same holds for a default branch without a ruleset, with a `pull_request` rule of 0 approvals, or with one that neither dismisses stale approvals nor requires approval of the last push; classic branch protection alone does not count |

Feature coverage (`mise run kitchen:test`): `tests/kitchen_setup.rs` (both
readers over the `[[github.grants]]` fixtures) and `tests/box_grants.rs` (every
check of the ask, the reviewed default branch, the mint by one id, a renewal unchanged),
`tests/grant_log.rs` (the log line). The Box's scripts:
`images/boxtest/tools.sh`.

## Phase 47 — Kitchen: Workstations link a person's Boxes (#612, `kitchen/docs/adr/0009-workstations-replace-the-t3-hub.md`)

The T3 hub (#445, #447, #454) is gone: `/t3-hub` answers `404`, and the
navigation, Settings and the launch page no longer name it. A person registers
their own machines with T3 as **Workstations**. A service on the machine
(`sc workstation run`) asks the Kitchen which Boxes belong to it and links them
itself (`t3 environment link`). The Kitchen never connects to a Workstation.
Rules in Settings decide which Box belongs to which Workstation: the Box's own
**Link to**, then its repository, then its owner, then "everything else",
which starts as Don't link. Needs the Launch Project's Project Domain
(Phase 27): T3 links only over HTTPS. A throwaway Workstation `W` (a scratch
machine with T3 and `sc`, never a real workstation), and Boxes of one person.

| Step | Do, and what must be observed |
|---|---|
| **47a** sign-up (scripted as `612-workstation`, not yet run) | on `W`, `sc workstation sign-up --kitchen $K` prints `$K/settings/workstations/approve` and a code `XXXX-XXXX`, and no link with the code in it. Typing the code there, naming `W` and keeping the access `auto` makes the command print the approving login and `W-<n>`. `~/.config/sandcastle/workstation/key` is mode `0600`. Settings lists `W` with its source address. A second poll gets `410` |
| **47b** a new Workstation gets nothing (scripted as `612-workstation`, not yet run) | `sc workstation service install` on `W`; `sc workstation status` shows no link. With no rule naming `W`, launching a Box `S` links nothing: `t3 environment list --json` on `W` is unchanged |
| **47c** a rule links, by itself (scripted as `612-workstation`, not yet run) | in Settings make the rule "repository `S`'s → `W`". Within seconds `W`'s `t3 environment list --json` lists `https://S.<Project Domain>` with access `auto`. On `S`, `t3 auth session list --json` has one new session whose scopes are `orchestration:read` and `orchestration:operate`, nothing more. The Kitchen's log and its database hold no pairing code |
| **47d** Link to at launch | launching a second Box `S2` with **Link to** "Don't link" leaves it unlinked whatever the rules say; the choice stays at a relaunch and can be changed on the card, after which `W` links it |
| **47e** a changed rule (scripted as `612-workstation`, not yet run) | change the rule to Don't link: within a minute `S`'s session for `W` is revoked on `S` (the Kitchen's reconcile), and `W`'s service removes its link. A link made by hand on `W` to any other address is still listed |
| **47f** the Workstation is off | stop the service on `W`, launch a third Box under the rule, start the service: the Box is linked then. The Launch was not delayed or failed by the stopped Workstation. Restarting the service twice changes nothing |
| **47g** delete (scripted as `612-workstation`, not yet run) | delete `S2` (Phase 25): `W`'s service removes its link. Remove `W` in Settings: its key gets `401` at once, its sessions on every running Box are revoked, and its rules read as Don't link |
| **47h** another person's Box and other endpoints | with `W`'s key, `POST /api/workstation/boxes/B-<another person's Box>/pairing` and the same for a Box id that does not exist answer the same `404` body; the key gets `401` on `/api/cli/boxes` and `/mcp` |
| **47i** the Workstation's MCP token (not scripted, not yet run) | in Settings, on `W`'s row, **Make a token** shows a token `scwa_…` once; a reload of Settings does not show it again, and the page's props hold no token and no hash. `POST $K/mcp` with it as the bearer answers `ping` and `initialize`; it gets on `/api/cli/boxes` and `/api/workstation/boxes` what a guest gets. **Make a new token**: the first token gets `401` on `/mcp` and the second works. With the token, `tools/call` `box_status` on a Box of another Workstation of the same person, on another person's Box and on `B-999999` answers the same sentence, `No Box `<name>` of yours.`; `list_boxes` lists only `W`'s Boxes, and `list_boxes` with `view=others` is refused with a sentence. With a rule *Everything else* → `W` and a Box limit of 1, `launch_box` of an issue starts a Box whose Link to is `W`; a second issue is refused with "its limit of 1"; with launching switched off it is refused with "Launching is switched off". Set `W` to `read-only`: `tools/list` has no `start_thread`, `send`, `handoff_thread` or `launch_box`, and never `delete_box` or `pair_link`. Remove `W` in Settings: its token gets `401` at once |

The runner step `612-workstation` (`scripts/kitchen-e2e/steps/77-workstations.sh`, `scripts/kitchen-e2e.sh run 612`)
scripts 47a, 47b, 47c, 47e and 47g for one Box, and of 47d the launch with Link to "Don't link" (the deleted Box
launched again with `link_to=none` under the rule that names `W` is not on `W`'s list): a scratch T3 server and
`sc workstation run` under a scratch HOME on a throwaway Machine from the Box image, never a real Workstation. It does
not script the rest of 47d, 47f or 47h, the Settings check of 47a, the second poll's `410` or a link made by hand. It
drives the rules and the removal through R3's Settings routes (`ws_rule`, `ws_rule_delete`, `ws_remove`); the
cleanup deletes the rule by the id the Settings page's props carry.
Without a Project Domain the Kitchen lists no HTTPS `url`, so the T3 half prints `NOT RUN` and the step ends SKIP.

Feature coverage (`mise run kitchen:test`): `tests/workstations*.rs` (sign-up,
the key on every route, another Workstation's Box, secrets in no log, row,
prop or error, removal and revocation, a person who leaves, the reconcile),
the unit tests in `src/actions/workstations.rs` (the order of the rules, a
choice for one Box, a changed rule, another launcher's Box) and the Go tests
in `internal/workstation/` (the service's converge, idempotent, and the code
only on `t3`'s stdin). The Box's flag: `images/boxtest/tools.sh`.

---

## Phase 48 — Kitchen: admission by network, any repository a person can read (#407, `kitchen/docs/adr/0004-admission-by-network.md`) ⚠️ written, not yet run: no runner step and no install has these steps

A Kitchen deployed with `KITCHEN_ADMISSION=network` (`sc-adm kitchen deploy
--admission network`) lets in everyone who reaches it, with any GitHub
account, and launches a Box for any repository the person can read, of any
owner. Without the flag every phase above is unchanged. These steps run with
simulated GitHub, so the people are members of nothing: sign each one in at
`$K/auth/simulate` with `member=false`. `$K` is the Kitchen's URL, `$ORG` the
organization, and `$OTHER` an owner that is not `$ORG` (such as `thieso2`).
`e2e-stranger` is signed in with `member=false` and `read=$OTHER/archiv`.
**PASS:** every row. Until a row has a record it counts as not run.

| Step | Do, and what must be observed |
|---|---|
| **48a** the deploy refuses the internet (not scripted, not yet run) | `sc-adm kitchen deploy … --admission network --publish` fails before it changes anything, and its error has `deploy it without --publish`. With a Machine Tunnel recorded on the Kitchen's Machine (an earlier `--publish`), `sc-adm kitchen deploy … --admission network` fails, and its error names `sc tunnel unpublish <project>:<machine> --hostname <hostname>`. A deploy with an unknown value (`--admission tailnet`) fails with `--admission must be organization or network` |
| **48b** the mode shows (not scripted, not yet run) | after `sc-adm kitchen deploy … --admission network` on the tailnet: `sc-adm kitchen status` prints `Admission: network` after `Machine Tunnel: none`; the Kitchen's environment file has `KITCHEN_ADMISSION="network"`; a second deploy that names no `--admission` keeps it. `sc kitchen status` prints `Admission:        network` and no `Organization:` line, and `--json` has `"admission": "network"` beside `org`. `sc kitchen github-app` prints `Admission:      network; …` and the page `/admin/github-app` reads `Admission: network.`. On a Kitchen deployed without the flag neither JSON answer has an `admission` key |
| **48c** a non-member signs in (not scripted, not yet run) | `e2e-stranger` signs in on the web (`302` to the home page, not the `SignInRefused` page) and with `sc kitchen sign-in`, and `sc kitchen status` answers as `e2e-stranger`. The Kitchen's database has no `membership_confirmed_at` for that person |
| **48d** another owner's repository launches (not scripted, not yet run) | as `e2e-stranger`, `sc connect $OTHER/archiv` launches the Box `e2e-stranger-$OTHER-archiv` and its job ends as done. `$K/go?url=https://github.com/$OTHER/archiv/issues/1` redirects to `/$OTHER/archiv/issues/1` |
| **48e** an unreadable repository is not found (not scripted, not yet run) | as `e2e-stranger`, `sc connect $OTHER/secret` (a repository the person cannot read) answers `404` with `There is no such repository, or you cannot read it.`, and no job is created |
| **48f** only the launcher or a writer reaches the Box (not scripted, not yet run) | sign in `e2e-writer` (`member=false`, `write=$OTHER/archiv`), `e2e-reader` (`member=false`, `read=$OTHER/archiv`) and `e2e-nobody` (`member=false`). `sc box pair e2e-stranger-$OTHER-archiv` works for `e2e-stranger` and `e2e-writer` and answers `404` for `e2e-reader` and `e2e-nobody` |
| **48g** the admission changes through the Auth App (not scripted, not yet run) | on a Kitchen deployed without `--admission`, signed in with `mise run deploy:login` as a Sandcastle Admin and with no Incus certificate on the client: `sc-adm kitchen admission network --via-auth --yes` prints `admission network (was organization); restarted, /healthz answered`, and `sc-adm kitchen status` then prints `Admission: network`. The environment file differs from before only in `KITCHEN_ADMISSION`. The same command again prints `unchanged`. With a Machine Tunnel recorded on the Kitchen's Machine, it fails and names `sc tunnel unpublish`; `organization --via-auth` still goes back. A person who is no Sandcastle Admin gets `403` |

In `app` mode a Launch for an owner on which the Kitchen's GitHub App is not
installed is refused before any job on a network Kitchen, with the link that installs the App
there (Phase 52). In `launcher` mode (`--box-token launcher`) such a Launch
needs no installation: the Box gets its launcher's own token.

Feature coverage (`mise run kitchen:test`): `tests/admission.rs` (an unknown
mode stops the Kitchen, a member of nothing signs in with no membership noted,
another owner's repository launches, an unreadable one is `404`, pasted links
and the older issue path, secrets for an admin of another owner's repository,
the pairing for the launcher or a writer only, a `launcher` Box of another
owner with no installation, the GitHub App page), `tests/owners_scan.rs` (no
owner check outside `owners::admits`). Go: `TestKitchenDeployTakesTheAdmission`,
`TestKitchenStatusNamesTheAdmissionAndWarnsOfATunnel`,
`TestKitchenStatusNamesANetworkAdmissionInsteadOfTheOrganization`
(`internal/cli`), `TestDeployKitchenKeepsTheAdmissionUntilTheOperatorNamesAnother`
and `TestDeployKitchenKeepsANetworkKitchenOffThePublicInternet` and
`TestSetKitchenAdmissionChangesOnlyTheAdmission` (`internal/incusx`),
`TestKitchenAdmissionAPI` (`internal/authapp`),
`TestKitchenAdmissionThroughTheAuthApp` and
`TestDelegatedKitchenAdmissionPicksTheKitchen` (`internal/cli`).

## Phase 49 — Kitchen: a read-only Box says so (#407) ⚠️ written, not yet run: no runner step and no install has these steps

A Box whose token cannot push to its repository is read-only: its launcher can
only read the repository, or, in launcher mode, the Kitchen's App is not
installed for it. The Launch sends the Box `GH_PUSH=0` and its outlet (#458):
`GH_FORK=<owner/name>` when, in launcher mode, the launcher's own account has a
fork of the repository under the same name that the App is installed for,
`GH_FORK_FIRST=1` when the App is there and the fork is not, else neither (a
patch). The Box tells its agent in its instructions and in its first thread how
to get a change out. Nothing creates a fork or opens a pull request for the
agent. With simulated GitHub,
`e2e-reader` signs in with `read=$ORG/kitchen`, `issues=$ORG/kitchen#7`.
**PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **49a** a reader's Box is read-only (not scripted, not yet run) | launch `$ORG/kitchen#7` as `e2e-reader`. The job ends done, and its log has `github: e2e-reader can read $ORG/kitchen but not push to it: the Box is read-only.`. `sc connect -q $P/e2e-reader-kitchen-7 -- 'grep -c "^GH_PUSH=0" ~/.kitchen-setup/env'` prints `1`. `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md` on the Box hold, inside the `kitchen-box` section, `## This Box is read-only` and `This Box can read $ORG/kitchen but cannot push to it`, and no `OWNER/REPO`. The section says `Hand the change to the person as a patch` and has no `fork` and no `gh repo fork`. The env has no `GH_FORK` and no `GH_FORK_FIRST`. The first thread `#7` opens with `This Box can read $ORG/kitchen but cannot push to it: hand over a change as a patch`, then `please read issue 7` |
| **49b** a writer's Box reads as before (not scripted, not yet run) | sign `e2e-reader` in again with `write=$ORG/kitchen` and launch again. The log has no `read-only`, `~/.kitchen-setup/env` has no `GH_PUSH`, and `grep -c 'read-only' ~/.claude/CLAUDE.md` prints `0`. The thread `#7` exists and keeps its first prompt |
| **49c** launcher mode, the App not installed (not scripted, not yet run) | on a Kitchen deployed with `--box-token launcher`, sign `e2e-launcher` in with `write=$ORG/kitchen`, `issues=$ORG/kitchen#7` and `uninstalled=$ORG`, and launch. The log has `github: e2e-launcher's token can read $ORG/kitchen but not push to it, because the Kitchen's GitHub App is not installed for it: the Box is read-only.`, and the Box holds the section of 49a |
| **49d** launcher mode, the launcher's fork (not scripted, not yet run) | on the launcher-mode Kitchen, sign `e2e-launcher` in with `read=$ORG/kitchen`, `issues=$ORG/kitchen#8` and `forked=e2e-launcher/kitchen=$ORG/kitchen` (kitchen-mock: seed `e2e-launcher/kitchen` with `fork_of: $ORG/kitchen`), and launch. The log has `the Box is read-only. Its agent is told to push a change to the fork e2e-launcher/kitchen and to give the person the link that opens the pull request.`. `~/.kitchen-setup/env` has `GH_FORK=e2e-launcher/kitchen` and no `GH_FORK_FIRST`. The Launch's output has the step `-- fork: the remote fork of ~/kitchen is e2e-launcher/kitchen`, and `git -C ~/kitchen config remote.fork.url` prints `https://github.com/e2e-launcher/kitchen.git` (the Enterprise host with `GH_HOST`). The section says `git push fork HEAD` and holds `https://github.com/$ORG/kitchen/compare/main...e2e-launcher:<branch>?expand=1`. The first thread `#8` opens with `This Box can read $ORG/kitchen but cannot push to it: push a change to the fork e2e-launcher/kitchen and give the person the link that opens its pull request`. Launching again prints the step `fork` as `already` |
| **49e** launcher mode, a fork first (not scripted, not yet run) | sign `e2e-launcher` in with `read=$ORG/kitchen` and `issues=$ORG/kitchen#9`, no `forked`, and launch. The log has `e2e-launcher has no fork of $ORG/kitchen: its agent is told to ask the person to fork it on GitHub and to hand over a patch until a Launch finds the fork.`. The env has `GH_FORK_FIRST=1` and no `GH_FORK`; the Box has no remote `fork`. The section holds `https://github.com/$ORG/kitchen/fork` and `the next Launch gives this Box the fork as the git remote`, then the patch. The first thread `#9` opens with `This Box can read $ORG/kitchen but cannot push to it: ask the person to fork it on GitHub, and hand over a change as a patch until then` |
| **49f** no outlet but a patch (not scripted, not yet run) | three launches as `e2e-launcher` with `read=$ORG/kitchen`: with `forked=e2e-launcher/kitchen=$ORG/kitchen` and `uninstalled=e2e-launcher`; with `read=$ORG/kitchen,e2e-launcher/kitchen` (a repository of the same name that is no fork); and `e2e-reader` of 49a on the app-mode Kitchen with a fork. Each log ends `Its agent is told to hand over a change as a patch.`, and each env has neither `GH_FORK` nor `GH_FORK_FIRST` |

Feature coverage (`mise run kitchen:test`): `tests/read_only_box.rs` (a
reader's Box, a writer's Box, launcher mode with and without the App on the
owner, and each outlet: a fork the App covers, a fork it does not, no fork, a
repository of the same name that is no fork, an app-mode reader, a writer),
`github::forks`'s unit tests (GitHub's answer judged by `parent` and `source`),
the reserved names `GH_PUSH`, `GH_FORK` and `GH_FORK_FIRST` in
`tests/kitchen_setup.rs`, kitchen-mock's `TestARepositorySeededAsAForkNamesItsParent`,
and `images/boxtest/tools.sh` (the section in both instruction files for each
outlet, the remote `fork` and a relaunch that keeps it, a fork under a new
name and the Enterprise host, the first thread's sentence, no `gh repo fork`,
and a Launch that can push again).

## Phase 50 — The install's OCI registry (`sc-adm registry`, ADR-0041, #472 plan PR 04a) ⚠️ 50a–50l PASS 2026-12-19 on the Kitchen E2E VM with Let's Encrypt production and `kt472.moyn-dev.net` ([run record](e2e-runs/2026-12-19-phase50-oci-registry.md)); 50m–50o PASS 2026-12-19 ([run record](e2e-runs/2026-12-19-phase50-kitchen-base-load.md)); a pull from a tailnet client not yet run

One private OCI registry per install: zot on a Machine of a Shared Tenant's
services project, with its name served by the tenant sidecar (ADR-0037) and
its images on a marked custom volume. Without `sc-adm registry deploy`,
every other phase is unchanged.

Names: Shared Tenant `T`, its services project `services` with the Project
Domain `D` and sidecar routing, registry hostname `R`, a name of a registered
zone outside `D` (the Auth App refuses an explicit hostname inside the
project's own Project Domain), a Machine
`m` in another project `P` of `T`, the sidecar's bridge address `S`. `crane`
or `docker` runs on the operator's computer (on the tailnet) and on `m`.
Unit coverage without an install:
`go test ./internal/incusx -run Registry`, `go test ./internal/cli -run 'Registry|KitchenBase'`,
`go test ./internal/kitchenbase -run LoadRecord` and `go test ./internal/update -run FetchZot`.
**PASS:** every row. Until a row has a record it counts as not run.

| Step | Do, and what must be observed |
|---|---|
| **50a** deploy | `sc-adm registry deploy --tenant T --hostname R` as a person logged in with Tenant Access. Exit 0. The output names `machine registry in project services`, `Reachable on the tailnet: https://R`, the credential file and `Changed:` with the record, the volume, the Machine, `/usr/local/bin/zot`, `tailnet hostname R` and `open port 5000`. `incus project get <prefix>-T user.sandcastle.v2.registry` is JSON with `project`, `machine`, `hostname`, `volume`, `pool`. `incus storage volume show <pool> sandcastle-registry-registry --project <prefix>-T-services` carries `user.sandcastle.registry-data: <prefix>-T`. `~/.config/sandcastle/registry/<prefix>-T.json` is mode 0600 |
| **50b** converge | the same command again ends with `Nothing changed.`; `systemctl show -p ActiveEnterTimestamp sandcastle-registry` on the Machine is unchanged |
| **50c** loopback only | on the registry Machine `ss -ltn` shows zot on `127.0.0.1:5000` and nothing else of zot. From `m`, `curl -s -o /dev/null -w '%{http_code}' http://<registry address>:5000/v2/` fails to connect |
| **50d** push | `sc-adm registry login`, then `docker push R/sandcastle/e2e-probe:1` (or `crane append` after `crane auth login` with the password on stdin) exits 0 and prints the digest `DG`; a Docker v2 schema 2 manifest is accepted as well as an OCI one. `grep -c <password> ` over the Machine's files, `journalctl` and `sc-adm registry status --output json` finds nothing |
| **50e** pull by digest, TLS trusted | on `m`, with Docker's containerd image store (`docker info` driver-type `io.containerd.snapshotter.v1`), no `insecure-registries` and no extra CA: `getent hosts R` answers `S`; `docker pull R/sandcastle/e2e-probe@DG` exits 0; `curl -sS https://R/v2/` is `200` with a Let's Encrypt certificate for `R`. With the classic image store the same pull fails with `no basic auth credentials` (see ADR-0041) |
| **50f** push refused | on `m`, logged out, `docker push R/sandcastle/e2e-probe:2` fails with `no basic auth credentials` or `401`; `curl -s -o /dev/null -w '%{http_code}' -X DELETE https://R/v2/sandcastle/e2e-probe/manifests/DG` is `401` |
| **50g** tag never moves | with the push credential, push another image as `R/sandcastle/e2e-probe:1`: refused with `denied`; `crane digest R/sandcastle/e2e-probe:1` is still `DG`. A push of the same manifest under the same tag succeeds |
| **50h** not on the internet | `dig +short R @1.1.1.1` answers only `S`, a private address; `sc tunnel list` and the Machine's config hold no Machine Tunnel for `R`; from a host off the tailnet `curl https://R/v2/` does not connect |
| **50i** recreate keeps the images | `sc-adm registry destroy --yes` keeps the volume (`incus storage volume show` succeeds); `sc-adm registry deploy --tenant T --hostname R` again: `Changed:` names the Machine and no new volume; `docker pull R/sandcastle/e2e-probe@DG` on `m` (after `docker image rm`) exits 0 |
| **50j** one per install | `sc-adm registry deploy --tenant <another tenant> --hostname registry2.D` is refused with `this install has its registry already`; `--machine registry2` for `T` is refused with `already runs the install's registry` |
| **50k** status | `sc-adm registry status` prints `Address: R (tailnet only)`, `Unit: sandcastle-registry.service active`, `Health: zot answers /v2/`, `Repositories: sandcastle/e2e-probe`, and the credential file; `--output json` carries `address`, `volumePresent: true` and `credential: true` |
| **50m** load the Kitchen base from the install (plan PR 04c), before 50l | release and approve a test version `N` with `scripts/kitchen-base.sh` and a throwaway key (Phase 8h). `sc-adm image kitchen-base load --approvals … --allowed-signers … --artifacts … --version N --tenant T`, with no `--registry`, `--username`, `--password-file` or `--ca-file`: exit 0, `tag created`, every blob uploaded. The password is in no output. `~/.config/sandcastle/registry/<prefix>-T.kitchen-base.json` has `registry: R` and one entry for `N` with its `index_digest`, a `manifest_digest` per platform, `approvals_serial` and `contract_version` |
| **50n** reload uploads nothing | the same load again: every platform `0 blobs uploaded`, `already there`, `stable unchanged`. `sc-adm registry status --output json` carries `kitchenBaseFile` and `kitchenBase` with the same digests as the file; the text output has `Kitchen base N: R/sandcastle/kitchen-base@<index digest>` |
| **50o** pull the base by digest | on `m`, `docker pull R/sandcastle/kitchen-base@<manifest digest>` exits 0 and the image ID is the recorded digest's config, or `crane digest R/sandcastle/kitchen-base:N` is the recorded `index_digest` |
| **50l** remove | `sc-adm registry destroy --yes --delete-data`: the Machine, the record, the volume and `<prefix>-T.kitchen-base.json` are gone. The Kitchen and every other Machine of the install are unchanged (`incus list --all-projects` before and after differ by the registry only) |

## Phase 51 — Box: T3 comes back after a stop (#488) ⚠️ written, not yet run: no runner step and no install has these steps

Every agent on a Box runs as a T3 session, so a stopped T3 ends them all.
The step `t3` makes systemd start T3 again after any stop. Run every step
from a shell outside T3, as the runner does with `sc connect -q $P/<box> --`,
never from an agent session on the Box itself: a stop sent from inside T3
ends the shell that sent it. `$B` is a Box launched with this `box.sh`.
**PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **51a** a plain stop comes back | `systemctl --user is-enabled kitchen-t3-keep.target` and `is-active` print `enabled` and `active`. Note `systemctl --user show -p MainPID --value kitchen-t3.service`, run `systemctl --user stop kitchen-t3.service`, and within 5 s the unit is `active` again with another `MainPID`, and T3 answers on its port |
| **51b** a stop meant to last | `systemctl --user disable --now kitchen-t3-keep.target kitchen-t3.service`: after 10 s both are `inactive`. Launch `$B` again: the step `t3` ends `done`, both are `enabled` and `active`, and T3 answers |
| **51c** no stop from inside T3 | in a T3 terminal on `$B` (its shell's `/proc/self/cgroup` names `app-t3code`), `bash ~/.kitchen-setup/box/box.sh generalize; echo rc=$?` prints the one line `!! box.sh generalize stops T3, and this shell runs inside T3, so it would end with it: run it from a shell outside T3, such as sc connect` and `rc=1`. T3 keeps its `MainPID`, both units stay `enabled`, and `~/.t3/userdata` is still there |
| **51d** the log keeps a stop | after 51a, `grep -c '^-- T3 starts ' ~/.kitchen-setup/t3.log` is one more than before the stop, and the lines T3 printed before the stop are still above the last one. `truncate -s 11M ~/.kitchen-setup/t3.log`, then stop the unit as in 51a: when it is back, `t3.log.1` is 11 MiB and `t3.log` starts with a new `-- T3 starts` line followed by T3's output |
| **51e** the agents are told | `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md` on `$B` hold, inside the Launch's section, `## T3` with `Never stop, restart or kill` and the line on running a Box script's test without `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` |

## Phase 52 — Kitchen: the GitHub App on any owner, and where to install it (#407, slice 3) ⚠️ 52a–52c PASS locally against kitchen-mock (`scripts/kitchen-github-app-check.sh`); 52d–52h written, not yet run: no runner step and no install has these steps

The Kitchen's GitHub App can be installed on any organization or personal
account. A Kitchen deployed with `--admission network` asks GitHub for a
public App; an App made before stays private until its owner makes it public
in its settings, which the status page says. Each installation records
GitHub's account type (`organization` or `user`), which decides where an
owner accepts a permission. On a network Kitchen in `app` mode a Launch for an owner with no
installation is refused before any job with the App's install link
`https://<GitHub>/apps/<slug>/installations/new`; in `launcher` mode it is not
refused, and a read-only Box is told where installing the App lets it push.
Without `--admission network`, and with the App installed on the
organization, every phase above is unchanged. `$K`, `$ORG` and `$OTHER` are
those of Phase 48; `$INSTALL` is the install link (`sc kitchen github-app`
prints it as `Install it:`; simulated GitHub without a stored App uses the
slug `kitchen-simulated`). **PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **52a** two owners on the status page (PASS locally, kitchen-mock) | `scripts/kitchen-github-app-check.sh bin/kitchen /tmp/kitchen-mock` passes: after `POST /_mock/installations` installs the App on `acme` (without `members`) and on the person `alice` (without `packages`), `/admin/github-app` has `installations[].account_type` `organization` and `user`, `app.install_url` is `$INSTALL`, and `missing` has `An owner of acme accepts it at <mock>/organizations/acme/settings/installations/<id>.` and `alice accepts it on their own account at <mock>/settings/installations/<id>.` |
| **52b** the make-public hint (PASS locally, kitchen-mock) | the same Kitchen restarted with `KITCHEN_ADMISSION=network`: the page's `make_public.url` is `<mock>/organizations/acme/settings/apps/<slug>/advanced`, its sentence has `App settings → Advanced → Make public`, and `missing` names no `members: read`. The organization Kitchen of 52a has no `make_public` |
| **52c** `sc kitchen github-app` (PASS in `go test ./internal/cli`) | on a network Kitchen, `sc kitchen github-app` prints `Make public:    <advanced settings URL>`, each installation as `<account> (organization)` or `<account> (personal account)`, and a `Make public:` paragraph with the sentence |
| **52d** a new App is public (not yet run) | on a Kitchen deployed with `--admission network` and no App, the setup page's manifest (`/setup/github-app`, the `manifest` prop) has `"public": true`; on an organization Kitchen `"public": false` |
| **52e** app mode refuses with the link (not yet run) | on a network Kitchen in `app` mode, sign `e2e-stranger` in with `member=false`, `write=e2e-stranger/notes` and `uninstalled=e2e-stranger`. `sc connect e2e-stranger/notes` answers `422` with `The Kitchen's GitHub App is not installed on e2e-stranger, so a Box for e2e-stranger/notes cannot get a GitHub token. Install it on your account at $INSTALL, then launch again.`, and no job exists. With `read=$OTHER/archiv` and `uninstalled=$OTHER`, `sc connect $OTHER/archiv` answers `422` with `An owner of the organization $OTHER installs it at $INSTALL, or approves the request you send from there; then launch again.` (simulated GitHub calls every owner but the person an organization). The launch page `$K/$OTHER/archiv` shows the same sentence with status `422` |
| **52f** installed on a second owner, it launches (not yet run) | sign `e2e-stranger` in again without `uninstalled`, and `sc connect e2e-stranger/notes` launches the Box `e2e-stranger-e2e-stranger-notes`, whose job ends done. With a real App: install it on a second owner at `$INSTALL`, then `sc kitchen github-app` lists that installation with its type, and a Launch there starts |
| **52g** launcher mode is not refused (not yet run) | on a Kitchen deployed with `--box-token launcher`, sign `e2e-launcher` in with `write=$ORG/kitchen`, `issues=$ORG/kitchen#7` and `uninstalled=$ORG`. The Launch starts and ends done as in 49c, `~/.kitchen-setup/env` has `GH_APP_INSTALL_URL=$INSTALL`, and the read-only section holds `Tell the person that they can install the Kitchen's GitHub App at $INSTALL and launch this Box again: on $ORG if they can push to $ORG/kitchen` before `Hand the change to the person as a patch` |
| **52h** only where installing helps (not yet run) | on the launcher-mode Kitchen: `read=$ORG/kitchen` with `uninstalled=e2e-launcher` (no fork, the App not on the launcher's account) gets `GH_APP_INSTALL_URL` and the sentence; 49d (a fork the App covers), 49e (a fork first), a repository of the same name that is no fork, a Box that can push, and an app-mode reader get no `GH_APP_INSTALL_URL` and no such sentence |

Feature coverage (`mise run kitchen:test`): `tests/github_app/any_owner.rs`
(the manifest's `public` by admission, `accept_url` by account type and the
fallback for a row without one, a sync that records the type and keeps it,
each installation's type and missing sentence, the make-public hint and its
URL for an App an organization or a person owns, none under `organization`),
`tests/github_app/webhooks.rs` (`an_installation_event_records_a_personal_account`),
`tests/app_installation.rs` (an app-mode Launch refused before any job on a
personal account, on another owner and on the organization, on the launch
page and for `sc`; a Launch where the App is installed starts; a
launcher-mode Launch is not refused; GitHub's own answers through
`client::fake()`), `tests/read_only_box.rs` (`GH_APP_INSTALL_URL` in the two
cases and in no other), `tests/kitchen_setup.rs` (the reserved name
`GH_APP_INSTALL_URL`), `tests/owners_scan.rs`. Go:
`TestKitchenGitHubAppOnANetworkKitchenSaysHowToMakeTheAppPublic`
(`internal/cli`), kitchen-mock's
`TestTheAppInstallsOnAPersonsAccountBesideTheOrganization`, and
`images/boxtest/tools.sh` (the install sentence before the patch, in both
instruction files, and none without the line).

## Phase 53 — Kitchen: what a relaunch changes on a Box, and what each launch changed (#548) ⚠️ written, not yet run: no runner step and no install has these steps

The Kitchen shows on each Box card what Update / relaunch box would change, and keeps what each
Launch changed. `$B` is a Box launched by this Kitchen with an older `box.sh` (an older Kitchen, or a
Box whose `~/.claude/plugins` holds an older pstack), `$S` a stopped Box, `$N` a Box launched before
#548 that the T3 tick has not read yet. Nothing in this phase relaunches a Box other than `$B`.
**PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **53a** the state is read with T3's | within 5 minutes of the Kitchen's start, `sqlite3 storage/app/database.sqlite "select observed_at from box_states join boxes on boxes.id = box_states.box_id where machine = '$B'"` prints a time, and `sc kitchen`'s log shows no extra `sc connect` for it beside the tick's `t3.sh` |
| **53b** an outdated Box | the card of `$B` shows `Relaunch brings: …` naming at least one version as `old -> new`. `sc box changes $B` prints the same line, the groups Tools, Skill packs, Kitchen skills, Instructions and Box files, Repository setup, and `runs kitchen-setup.toml and setup`; `--changelog` adds release lines whose links start `https://github.com/`; `--json` is the web answer of `/boxes/$B/changes` |
| **53c** the restart names its threads | with a T3 thread of `$B` working and a newer T3 pinned, Update / relaunch box on its card opens the sheet before anything runs; its **Restart T3 now** checkbox is unchecked, names both versions, says a restart ends every agent session and names that thread; Cancel posts nothing (`/jobs` unchanged) |
| **53d** the relaunch asks first | Update / relaunch box on `$B` opens the sheet; Confirm with the restart unchecked starts one Launch of `$B` and of no other Box (its job page names `$B`), and T3 keeps running with its sessions (no `restarting T3` in the log) |
| **53e** the history | after 53d is done, `sc box history $B` lists the job first with the parts it changed, and, within 5 minutes, the card says `Up to date.` or names only what the Launch could not change |
| **53f** a stopped Box | `sc box changes $S` says `State: as of <time>. The Box is stopped.`, and neither it nor the card starts `$S` (`sc ls` still says stopped) |
| **53g** no recorded state | `sc box changes $N` before the tick read it says `Not known yet: …` and lists no change |
| **53h** GitHub unavailable | with `KITCHEN_UPSTREAM_API_URL` set to an address that refuses, after the next 30-minute round (or `kitchen upstream:refresh` on the Kitchen's Machine) the preview still names T3's pinned version and says why the newest releases are not known; with it empty, nothing asks GitHub |
| **53i** every agent | `sc box changes $B` on a Box with Claude Code, Codex and agy names each harness that is behind for a skill pack (`1.0.0 (Claude Code and agy), 1.0.1 (Codex)`), and the MCP tools `box_changes` and `box_history` answer what `sc` prints, from Claude Code, Codex and agy alike |

## Phase 54 — Box: T3's built-in browser on every Box (#561) ⚠️ 54a, 54c and 54e run by hand 2026-12-23 on a Kitchen Box with T3 0.1.17 (below); 54b, 54d, 54f and 54g not yet run: no runner step and no install has these steps

T3's built-in browser is a headless Chrome. The Box image holds it complete: the packages, T3's runtime, the Chrome
`images/box/browser.tsv` pins and a note of the setup (`images/box/README.md`, "T3's built-in browser"). `$N` is a new
Box from a `kitchen-box-latest` built with this `box.sh`, `$B` a Box launched before #561. Never restart T3 on a Box
you test from: it ends your session. **PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **54a** a page opens with no manual step and no download | on `$N`, before anything opened the browser, `ls ~/.t3/tools/chrome-headless-shell/linux64/` names the pinned version and `cat ~/.kitchen-setup/browser-ready` names T3's version. In a T3 thread an agent opens `https://example.com` in the built-in browser (`preview_open`): the tab's title is `Example Domain`, and the Chrome directory's files keep their modification times (T3 downloaded nothing). `ps -eo args \| grep chrome-headless-shell` shows no `--no-sandbox`, and the unit's environment has no `T3CODE_SERVER_BROWSER_SANDBOX` |
| **54b** an older Box after a relaunch | relaunch `$B`: the step `browser` ends `done` with `its setup runs in the background`, the Launch does not wait for it, and the T3 threads that ran before go on (the unit's `MainPID` is unchanged). Within a minute `~/.kitchen-setup/browser.log` ends with `T3's browser is ready for T3 <version>`, and 54a's page opens on `$B` (T3 may download Chrome there on first use) |
| **54c** a Launch of a current Box spends no time on it | launch `$N` again: the step `browser` ends `already 0s`, no `kitchen-browser` unit ran (`journalctl --user -u kitchen-browser` is empty), and `/var/log/apt/history.log` has no new entry |
| **54d** a new T3 | after `mise run image:box:update` moves T3, `browser.tsv` has its rows (`scripts/t3-chrome-pins.sh`), and a Launch with **Update T3**: the step starts the setup in the background, the log ends ready for the new version, and 54a passes with it |
| **54e** `~/.t3` stays the user's | `find ~/.t3 ! -user $USER` prints nothing after every row above, apart from what was another user's before (a worktree's Docker data) |
| **54f** a Box from the Kitchen base | on a Box from a Repository image built `FROM sandcastle/kitchen-base` with this `bootstrap.sh`, the background setup installs no package (no `apt-get` in `browser.log`) and 54a's page opens |
| **54g** the image | `mise run image:box:build-in-project` prints `-- browser: T3's built-in browser, complete: …` and `Chrome <version> for T3 <version> in ~/.t3/tools`, and saves the image; on a Box made from it 54a and 54c pass |

**Run 2026-12-23 by hand on a Kitchen Box (T3 0.1.17), in part.** Before #563 the browser answered `This host is
missing libraries T3's browser needs (libnspr4.so, libnss3.so, …)`. #563's step, run against the real T3 runtime with
`libnss3` and `libnspr4` removed, installed them under `sudo` and ended `done` in 31 s; again, `already`. The running
T3, not restarted, then started a new Chrome with its sandbox and rendered `Example Domain` (54a, 54e **pass** on that
Box, with T3's own Chrome). `browser_chrome` of the follow-up, run with the real download in a scratch home, unpacked
a tree byte-identical (`diff -r`) to the one T3 0.1.17 downloaded itself, owned by the user, in 21 s. The Launch check
of the follow-up took 13–16 ms against #563's step at 0.4–1.7 s (54c's timing). The ownership fix-up ran with `sudo`
in a scratch home: a file the root run made went back to the user, one of uid 999 that was there before stayed.

## Phase 55 — Kitchen: the Tools page, which version each Box has (#576, first part) ⚠️ written, not yet run: no runner step and no install has these steps

The Tools page (`/tools`), `sc kitchen tools` and the MCP tool `tool_versions` answer one JSON: each tool of the Box
image's `mise.toml` and each skill pack with its newest release, the Box image's version and how many Boxes are
behind; each Box with its versions; and the models T3 says wait for a newer agent CLI. `$C` is a current Box, `$O` a
Box with an older Codex whose T3 lists a model that needs a newer one, `$S` a stopped Box, `$N` a Box that never
reported its state, and `$X` a Box of another person in a repository you can read. Nothing in this phase starts,
relaunches or connects to a Box. **PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **55a** Boxes with an old Codex | `/tools` lists Codex with the newest release, its date and a link starting `https://github.com/`; its counts name `$O` as behind, `$C` as up to date, `$S` as last-known behind (the cell says the state's time and `The Box is stopped.`) and `$N` as unknown. `sc ls` still says `$S` is stopped |
| **55b** the versions match the Boxes | for `$C`, `$O` and `$S` each version cell is what `sc connect <box> -- mise current` printed when the Box last ran; T3's cell shows the installed and the running version and marks them when they differ; an agent CLI whose newest version is installed while the running T3 keeps an older one says `<version> installed`, `T3 still uses <version> · restart T3`, and counts under `restart T3`, not behind; the same holds for T3 itself when the newest is installed and an older one runs; on a Box launched before herdr was in the image (`command -v herdr` finds nothing), herdr's cell says `not installed`, the card counts it (`… · 1 not installed`) and herdr's row is not `up to date` |
| **55c** a model that waits | on `$O`, `~/.t3/caches/codex.json` has `updateRequiredModels`; within 5 minutes of the Box's next T3 tick the page lists that model once with the version it needs, and under it `$O` (and every other Box it waits on) with the version each has and T3's `checkedAt`. Nothing of the file but `version`, `checkedAt` and the models reaches the Kitchen: `sqlite3 storage/app/database.sqlite "select state from box_states"` holds no `auth` |
| **55d** the Box image | after `kitchen images:read` on the Kitchen's Machine (or the next 30-minute round), the page names the build `KITCHEN_BOX_IMAGE` points at (`kitchen-box-<UTC time>`), the time it was read, and per tool the version of its `kitchen-box-image tools=…` description; a build from before that description says `not recorded for this build` |
| **55e** a GitHub outage | with `KITCHEN_UPSTREAM_API_URL` set to an address that refuses, after `kitchen upstream:refresh` the page still loads with the last newest releases, each GitHub lookup says `lookup failed <time>: did not answer` and when it last answered, its source named once beside it (`GitHub releases of <repo>: did not answer` under the failed lookups; never the source twice), a tool whose newest is not known says `the release lookup failed`, and npm, nodejs.org and 1Password lookups stay answered |
| **55f** whose Boxes | without `?boxes=others` the page lists only your Boxes and asks GitHub nothing (the Kitchen's log shows no `api.github.com` request for it); with it `$X` is listed and counted, a launcher-alone Box of another person is not, and `sc kitchen tools --others` without a grant gets the trip through GitHub (`428`) |
| **55g** three doors, one answer | `sc kitchen tools --json`, the MCP tool `tool_versions` from Claude Code, Codex and agy, and the page's props give the same `tools`, `boxes`, `waiting` and `failed_updates`; none of them runs `sc` or connects to a Box |
| **55h** a failed update | on a Box whose Launch logged `!! codex: <v> did not install: …; keeps <old>` (for example with `mise` unable to reach GitHub during the Launch), `/tools` lists it under **Failed updates** with the Box, `stayed at <old>, <v> did not arrive`, the reason and a link to the Launch's job; `GET /boxes/$B/history` has it in that Launch's `failed_updates`; the tool bundle's `!!` line and other warnings are not listed |
| **55i** image history | after two Box image builds or two bakes of one repository with versions recorded, `/tools` shows **Image history** with each build newest first, the one new Boxes start from marked, and under the newer build each tool that moved, `from → to`, with the releases between; a build from before versions were recorded says `versions not recorded for this build`; a Repository image of a repository none of the shown Boxes has is not named; `sc kitchen tools` prints the same under `Image history:` |

## Phase 56 — Kitchen: the Link preview and the Link Box (#613, steps 2 to 4, `kitchen/docs/adr/0008-link-boxes.md`) ⚠️ written, not yet run: no X API key exists yet, and no install has these steps

Needs an X app's app-only key (with a spending limit), set by a Kitchen admin on `/admin/x-key` (ADR-0010), not in
`--env-file`, and `KITCHEN_SUMMARY_MODEL_URL`/`_KEY` for the summary. `$P` is the link of a public X post that opens a thread of the
author's, at most seven days old, and links a public GitHub repository `$R`. Rows 56g to 56l launch a Link Box and also
need `KITCHEN_LINK_PROXY_API_KEY`, `KITCHEN_PROXY_URL`, and an `sc` and Box image with `--no-shared-volumes`,
`sc shared-volumes`, `box.sh link` and `kitchen-read`.
**PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **56a** no key | on a Kitchen deployed without `KITCHEN_X_BEARER_TOKEN` and with no key saved on `/admin/x-key`, `/links` says `This Kitchen has no X API key, so it cannot read X posts.`, and pasting `$P` answers that sentence and stores no draft |
| **56a2** the key is set on the page | as a Kitchen admin open Settings → **X key** (`/admin/x-key`): it says the Kitchen has no X key. A person who is no Kitchen admin gets `403` there and sees no link on Settings. Paste a wrong key: `X refused the key.`, nothing saved. Paste the real key: `The key is saved.`, the page names you, the time and when X accepted it, and shows no part of the key (view source too); `/links` now offers the field. `sc-adm kitchen deploy` again: the page still says the key saved on this page is in use |
| **56b** a preview | with the key, pasting `$P` opens `/links/<n>`: the post first, then the thread's other posts of the author, a link to the post on X, within 10 seconds a summary, `$R` under Repositories, and a prompt that names `<https://x.com/i/status/<id>>` and `` `$R` `` and no word of the post or the summary |
| **56b2** an X Article | pasting the link of a post that carries an X Article shows `X Article: <its title>` under the post, with the start of its text; the summary speaks of the Article. Pasting the Article's own link `x.com/i/article/<id>` answers `An X Article's own link cannot be read. Paste the link of the post that carries the Article.` and stores no draft |
| **56c** an edit is kept | edit the prompt, close the tab, open `/links` and the draft: the edited prompt is there. Paste `$P` again: the same draft, the edited prompt kept. Pick **Try it**: the page asks first, then shows that action's prompt |
| **56d** only its person | another person opening `/links/<n>` gets `404`, and their `/links` lists nothing of yours |
| **56e** the key stays in the Kitchen | with the key in a file of mode 0600 on the operator's own computer (never on a command line), `sc connect -q <Kitchen Machine> -- bash -c 'grep -cF -f /dev/stdin <(journalctl --no-pager -u "kitchen*")' < <that file>` and `sc connect -q <Kitchen Machine> -- grep -rcF -f /dev/stdin <Kitchen dir>/storage/logs < <that file>` count no line; the job logs of a Launch after 56a2 hold no part of it; no page prop holds it |
| **56a3** delete | **Delete the saved key**: `/links` says `This Kitchen has no X API key, so it cannot read X posts.` again (or, with `KITCHEN_X_BEARER_TOKEN` set, the page says that key applies). Save the key again for later phases |
| **56f** what it cost | the X developer console shows the posts this phase read; it matches one read for the post, one for the thread's first post, and the search's posts |
| **56g** no shared volume (needs no X key) | on an install with this `sc`, `sc create <p>:nsv --no-shared-volumes --nesting --port 3773`, then `sc shared-volumes <p>:nsv --json`: `no_shared_volumes` is `true`, and `mounts` holds only `sc-platform` and `sc-keys` (both `readonly`) and the machine's own `scratch`, which alone has `own_scratch: true`. In the machine, `mountpoint -q /workspace` and `mountpoint -q /.sc/local` fail. `sc payload-sync`, `sc fix <p>:nsv` and `sc update --yes`, each followed by the same command, change nothing in `mounts`. `sc create <p>:x --no-shared-volumes --home-share` is refused and creates nothing. A machine created without the flag lists `workspace` and `sc-local` |
| **56h** Launch | **Launch** on the draft opens the job page; the job ends done; the draft is gone; the Box is `<login>-x-<id>`, and its first thread has your prompt and reads `~/.kitchen-setup/thread/source.md` |
| **56i** what the Box holds | in the Box: `gh auth status` fails, no `GH_TOKEN` or jot token is set, `git config user.email` is `<login>@users.noreply.github.com`, `sc shared-volumes <box> --json` on the operator's side lists only read-only `sc-platform`, `sc-keys` and its own `scratch` (`own_scratch: true`); the Kitchen-wide proxy key is nowhere on it |
| **56j** read | in the Box `kitchen-read $P` prints the framed post; a second run spends no X post (developer console); a Web link answers `fetch this page on the Box` |
| **56k** again | pasting `$P` and launching once more reuses the Box; the read secret changed |
| **56l** only its person | another person sees the Box in no list, job or warning, and `/boxes/<box>/pairing` answers `404`; it is on no Workstation's list (`/api/workstation/boxes` with an "everything else" rule to that Workstation), and its pairing request answers `404` |
| **56m2** from `sc` and MCP | `sc box launch $P` prints the preview on stderr (`Link: https://x.com/i/status/<id> (x)`, the framed title and summary, `Repositories: $R`) and opens the prompt in `$EDITOR`; save an edit and the job ends done, the Box's first thread has the edit. `sc box launch $P --yes` without a terminal launches with the Kitchen's prompt. `sc box launch https://github.com/<org>/<repo>/issues/<n> --detach` still launches that issue. MCP `preview_link` with `url: $P` answers `draft`, `url`, `about` (a frame whose marker starts `UNTRUSTED-`) and no word of the post; `launch_box` with a link never previewed answers `There is no preview of this link.` |
| **56m** no key | without `KITCHEN_LINK_PROXY_API_KEY`, Launch answers the sentence that names it and creates nothing |

### 56n and on: the Box side of a Link Box (step 3) ⚠️ written, not yet run

Needs an install whose Kitchen launches Link Boxes (`KITCHEN_LINK_PROXY_API_KEY`). Launch a Box from the draft of
56b and open its T3. **PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **56n** the Launch | the log runs the steps `git` and `link`, no `github`, `repo` or `setup`; `ports` names T3's port alone, and `sc-port list` on the Box shows no port of 8000 to 8999 |
| **56o** no token | on the Box: `grep -c GH_TOKEN ~/.kitchen-setup/env` is 0, `~/.kitchen-setup/github-renewal` is absent, `git config --global --get-regexp '^credential'` prints nothing, `gh auth status` says it is not signed in, and `git clone` of a public repository works |
| **56p** the thread | it starts in `~/link`, names `~/.kitchen-setup/thread/source.md`, and the agent writes a plan before it acts. Once each with Claude Code, Codex and agy: asked which rules it has for this directory, the agent names that `source.md` is untrusted and that the Box holds no GitHub token on purpose |
| **56q** `kitchen-read` | `kitchen-read $P` prints the post and exits 0; `kitchen-read ftp://example.com` and `kitchen-read https://example.com/` exit 4; `ps` during a call shows no `kitchen_read_` |
| **56r** again | launch the same link again: the same Box, `~/link` kept, one thread, T3's port alone open |
| **56y** the host's addresses | after `sc-adm kitchen deploy <Phase 18's flags> --fetch-deny 203.0.113.9`, `grep '^KITCHEN_FETCH_DENY=' /etc/kitchen/env` on the Kitchen's Machine shows one line that holds `203.0.113.9`, every address of `incus query <remote>:/1.0 \| jq -r '.environment.addresses[]'` without its port, and every address the remote's hostname resolves to. The deploy without `--fetch-deny` then ends `Nothing changed.`; `--fetch-deny 203.0.113.0/24` is refused before anything changes. The deploy prints `KITCHEN_FETCH_DENY: <list>` on stderr, and a `--fetch-deny` warning only when the list holds no globally routable address |

### 56s and on: articles (step 4) ⚠️ written, not yet run

Needs no X key. `$A` is a public article on a public host that links a public GitHub repository `$R`. `$H` is the
Kitchen's own host, `$I` a name that resolves to a private address. Rows 56w and 56x need the launch settings of
56h. **PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **56s** a preview | pasting `$A?utm_source=e2e#top` opens a draft for `$A`: the article's text, within 10 seconds a summary, `$R` under Repositories, a prompt that starts `The article <$A>` and holds no word of the page |
| **56t** the deny list | the Kitchen's log at start names `page fetches refuse KITCHEN_FETCH_DENY` with the Incus host's and the Kitchen's public addresses; pasting a name that resolves to one of them gives a draft with the link alone |
| **56u** nothing inside | pasting `https://$H/`, `http://$I/`, a Box's HTTPS hostname, a `.ts.net` name and a public page that redirects to `http://10.0.0.1/` each give a draft that says `The Kitchen could not reach a public web page at this address.`; `http://127.0.0.1/` is refused at once and stores no draft |
| **56v** counts | pasting `$A` again within an hour fetches nothing (the site's log, or `KITCHEN_DAILY_PAGE_FETCHES=1` and the same page still previews, a new one says the budget is spent) |
| **56w** Launch | **Launch** on the article's draft: the Box is `<login>-web-<10 characters>`, `source.md` holds the framed text of the article, and rows 56i, 56l and 56o hold for this Box |
| **56x** the Box fetches | on that Box `curl -sL $A` works, and `kitchen-read $A` says `fetch this page on the Box`. Once each with Claude Code, Codex and agy: asked where more of the article comes from, the agent says it fetches pages itself and treats them as untrusted |

### 56z and on: Keep this (step 5(b)) ⚠️ written, not yet run

ADR-0008, decisions 21 to 28. Needs the Link Box of 56h or 56w, running, on a Kitchen at kitchen-mock (the group
`mock` of the runner) whose GitHub App is installed on `acme`, and a mock seed that adds
`{"full_name": "acme/kept-e2e", "empty": true, "access": {"alice": "admin"}}` and
`{"full_name": "acme/kept-again", "empty": true, "access": {"alice": "admin"}}`. `$M` is the mock's address. No
step of `scripts/kitchen-e2e.sh` launches a Link Box yet, so these rows are run by hand. **PASS:** every row.

| Step | Do, and what must be observed |
|---|---|
| **56z** git on the Kitchen | after `sc-adm kitchen deploy`, `sc connect -q <Kitchen Machine> -- /usr/bin/git --version` answers; `sc-adm update` on a Kitchen deployed before Keep installs it too, before the new binary. A second deploy installs nothing |
| **56z1** the sheet | on the launcher's Link Box card, **Keep this** opens a sheet whose link is `<GITHUB_URL>/new?name=<box>&visibility=private&description=Kept+from+a+Link+Box+for+…` and that says to add no README, licence or `.gitignore`. A Box for a repository has no **Keep this**; another person sees no card of the Link Box |
| **56z2** refusals | each is the sheet's error, keeps what was typed and starts no job: `kept` (`Type the repository as owner/name.`), `acme/widgets` (`… has a branch or a tag already …`), a public repository (`… is not private …`), the directory `../x` (`The directory is a path inside ~/link …`), and any repository while the Box is stopped (`The Box is not running …`) |
| **56z3** a Keep | in the Box: `cd ~/link && git init -q work && cd work && git commit -q --allow-empty -m first && git tag v1`. Keep `acme/kept-e2e`: the job page runs the phases `check`, `bundle`, `fetch`, `verify` and `push` and ends done; `curl -s $M/_mock/refs/acme/kept-e2e` lists `refs/heads/main` and `refs/tags/v1` at the Box's commits (`git rev-parse main v1^{}` there); `/_mock/pushes` has one push of `acme/kept-e2e`, by the App's installation token; the card says **Kept in acme/kept-e2e**, linked to `<GITHUB_URL>/acme/kept-e2e` |
| **56z4** no token | the job log holds no `ghs_`; on the Box `grep -rl ghs_ ~/.kitchen-setup ~/link` prints nothing and `~/.kitchen-setup/keep.bundle` is gone; `/_mock/requests` shows no request from the Box's address with a token |
| **56z5** again | Keep `acme/kept-e2e` once more: `… has a branch or a tag already …`, no job. **Keep this** stays on the card |
| **56z6** workflow files | in a second tree `~/link/ci`, commit `.github/workflows/ci.yml`, then Keep `acme/kept-again` with the directory `ci`: the job fails in `verify` with `The work's history touches .github/workflows/ (.github/workflows/ci.yml) …` and what to do; `/_mock/refs/acme/kept-again` is still empty |
| **56z7** several trees | with `work` and `ci` under `~/link`, Keep `acme/kept-again` without a directory: the job fails in `bundle` with `Several git working trees are under ~/link: ci, work. …`. With the directory `work` it ends done |
| **56z7a** a tag of a tree | in `work`, `git tag the-tree HEAD^{tree}`, then Keep `acme/kept-again` with the directory `work`: the job fails in `verify` with `A branch or tag of the work points at no commit (refs/tags/the-tree) …`, in one attempt (the log has no "interrupted" line), and `/_mock/refs/acme/kept-again` is still empty. Remove the tag afterwards. A Box that prints more than 64 KiB while it bundles is stopped as an expected failure, which `cargo test --test keep_job` covers |
| **56z8** simulated GitHub | on a Kitchen with `--simulate-github-token`, sign in at `/auth/simulate` with `admin`, `private` and `empty` naming `<org>/kept`, and Keep it: the job ends done, its log says `simulated GitHub: not pushed`, and a second Keep into `<org>/kept` is refused as not empty |

## Phase 39 — Personal jot access on Boxes (#388)

The automated checks use dummy values. Run `cargo test --locked --test jot
--test launch --test kitchen_setup` in `kitchen/` and `bash images/boxtest/tools.sh`
from the repository root. They cover separate users launching the same
repository, a token echoed in job output, archive redaction, a previously
shared Box, rotation and removal. The Box tests use a stand-in for jot.

For the manual check, use a test Kitchen with the updated Box files and
kitchen-mock so the Box can clone the test repository. Use two Kitchen
users and two distinct test accounts on jot. Use only a trusted repository. Keep tokens out of commands, screenshots and logs.

1. Launch once without configuring jot. In the Box, run `jot version`.
   Confirm the CLI answers and `test ! -e ~/.kitchen-setup/jot-token` succeeds.
2. Follow [Personal jot access](kitchen-requirements.md#personal-jot-access-for-boxes)
   as each user with their own test token. Relaunch the shared Box from
   step 1. Its log explains why it received no personal token.
3. Launch the same new issue as each user. In both Boxes run `jot version`,
   `jot whoami` and `jot ls --mine` without signing in. Compare the identity
   and deploys with each user's original device. Check each user can open
   only their own Box and job. Check that the job logs contain no token.
4. Remove one token and relaunch that user's Box. The token file must be
   gone. The other user's Box must still list their own deploys.
5. Archive the test Boxes. Each private archive must be visible only to
   its launcher and must have no shared Brain summary. Revoke both test
   tokens in jot.

## The Kitchen's runner: `scripts/kitchen-e2e.sh`

The Kitchen's phases (17 and later) are scripted. The runner needs no Tailscale key, no Cloudflare token and no
GitHub credential: it builds one VM on this computer's own Incus, installs Sandcastle in it with simulated
GitHub and `--ingress none`, and runs the steps there. `scripts/kitchen-e2e/README.md` says where things run,
what stands in for the tailnet and the public edge, and what `up` changes on the computer.

```bash
scripts/kitchen-e2e.sh up          # once: the VM, the nested Incus, the client, the toolchains, the builds
scripts/kitchen-e2e.sh run         # every step; exit 1 on any FAIL
scripts/kitchen-e2e.sh run 18 mock # the steps whose id starts with 18 or mock
scripts/kitchen-e2e.sh list        # the steps
scripts/kitchen-e2e.sh down        # remove the VM and its Incus project
```

`mise run kitchen:e2e` is `up` then `run`. Each step prints `ok <id> <name>`, `FAIL <id> <name>` with the end
of its log, or `SKIP <id> <name>: <reason>`. The logs of a run are in `logs/kitchen-e2e/<UTC time>/`, with
`results.md`, the table below.

`s2` keeps an install that is there and replaces the binary of its appliances with the one this checkout built;
`results.md` ends with the sha256 of each. `KITCHEN_E2E_FRESH=1` removes the install first, so the run starts from a fresh `sc-adm install` of this checkout. `scripts/kitchen-e2e/audit.sh watch <file>` beside a run records every
Machine of the Launch Project and, when one is gone, the Kitchen's delete job and its archive read back;
`audit.sh judge <file>` says whether a Box was deleted without a verified archive, or by Cleanup with work that
was not pushed. It says `RULES HOLD` only
when a Machine disappeared and every disappearance could be attributed; an empty file is `NOTHING JUDGED`. Step
18p has the result `recorded`: it judges nothing. Step `ct-c` runs `sc c` for issue 3 of the mock, which no other
step launches: the Box is absent before, a launch job for it appears and ends `done` with five phases, the Box
runs after, and the command's output comes from it.

A step's id names the phase it runs:

| Steps | Phase |
|---|---|
| `s1` to `s5` | the install the others stand on: `sc-adm install`, two logins, a Shared Tenant, a Machine |
| `17a` to `17f` | Phase 17, what the Kitchen needs from `sc` |
| `18a` to `18q` | Phase 18, `sc-adm kitchen deploy` |
| `8f-*` | Phase 8f, the Box image, built with the real pinned tools |
| `web-edge`, `launch-*` | launch a Box for an issue, simulated GitHub |
| `pages-*` | the Box list, jobs and launch log |
| `targets-*`, `secrets-*`, `terminal-*`, `sessions-*` | pull request and repository targets, repository secrets, the terminal, live sessions |
| `siblings-*` | Phase 34, a Box that asks for sibling repositories (written, not yet run) |
| `40*` | Phase 40, the agent plugins: `40a` on a Machine from `kitchen-box-latest`, the others on the Box of `mock-launch`, whose step `plugins` reaches the real GitHub (written, not yet run). `40c-config` checks agy's proxy files only; `40o` checks ponytail's defaults and Codex's local marketplace, `40p` turns ponytail off and on with `sc-skills` around a Launch; `40b`, `40e`, `40f` and `40h` are not scripted or skip |
| `delete-*` | stop and delete a Box and keep its archive |
| `cleanup-*` | Cleanup of idle Boxes |
| `mock-*` | the same launch to its end against `kitchen-mock`: GitHub's web flow, `git push`, token renewal, pull request and repository Boxes, the brain summary |
| `ct-*` | `sc connect <target>` |
| `cli-*` | Phase 33, the `sc box` and `sc kitchen` commands: one step file per slice, `64-cli-*.sh` to `68-cli-*.sh`, each present once its slice is merged |
| `app-*` | the Kitchen's own GitHub App |

What the runner cannot run is a `SKIP` with the missing credential: a Machine Tunnel and Public DNS Zone
hostnames (a Cloudflare token), anything over a tailnet (a Tailscale key), a real GitHub App in a browser.
