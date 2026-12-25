# Sandcastle operator plane (`sc-adm`)

`sc-adm` (aliases: `sandcastle-admin`; also reachable as `sc admin …`) manages
installs, tenants, users, images, and appliances. It uses the **global**
`~/.config/incus/` admin certificates, while the tenant CLI uses the per-remote
restricted certificates — that split must survive any change.

`sc admin update` targets the install `sc ls` is on. `sc-adm` picks its Incus
remote in this order: `SANDCASTLE_ADMIN_REMOTE`, `SANDCASTLE_REMOTE`,
`admin_remote` from config.yml, then detection (else the ambient Incus default
remote, with a warning). A named remote is never replaced by another host. On a host with several sandcastles, name the target explicitly.

## Installing a sandcastle

```bash
sudo sc-adm install-incus            # Zabbly stable Incus + `incus admin init --minimal`; idempotent
sc-adm install \
  --auth-hostname auth.example.com \
  --admin-github-users alice,bob \
  --github-client-id … --github-client-secret … \
  --ingress cloudflare --cloudflare-api-token … \
  --prefix sc --cidr-pool 10.248.0.0/16
```

`sc-adm install` deploys both appliances — the **Auth App** (GitHub login, device
login, tenant provisioning, the OIDC provider, the DNS reconciler) and the
**Broker** (privileged tenant and project lifecycle) — sharing one tenant CIDR
pool. It refuses to run when an install under the same `--prefix` already exists
on the host. `sc-adm auth-app deploy` and `sc-adm bootstrap` deploy the two
pieces separately.

Decisions worth getting right the first time:

- **`--prefix`** scopes tenant project names and appliance names, so several
  sandcastles share one Incus host. It is baked into every name; changing it
  later means a new install.
- **`--ingress`** for the Auth Hostname: `cloudflare` (outbound tunnel, no
  inbound ports — the installer can create the tunnel, ingress rule, and DNS
  record itself given `--cloudflare-api-token`), `acme` (binds host `:80`/`:443`
  for Let's Encrypt; needs a public IP and an A record), or `none` (bring your
  own edge).
- **The `--route-*` flags are deprecated.** Public Routes are superseded by
  Cloudflare Machine Tunnels (`sc tunnel publish <machine> --port <port> --hostname <fqdn>`); the flags still
  work and print a warning. Do not add them to new installs. Legacy semantics:
- **`--route-ingress`** is independent of `--ingress`, so public routes can run
  beside a tunnelled login host: `acme` binds the host ports, `acme-proxied`
  terminates route TLS in the appliance behind an upstream SNI proxy that owns
  them. Empty disables `sc route` for every tenant on the install.
- **`--route-dns-cloudflare-wildcard` + `--route-dns-cloudflare-api-token`**
  are optional and apply DNS-01 only to an exactly allowlisted wildcard Public
  Route. Repeat the wildcard flag for multiple Hostnames. Other wildcard and
  exact routes remain on-demand. Use a zone-scoped `Zone:Read` + `DNS:Edit`
  token and supply it again on appliance redeploy.
- **`--cidr-pool`** must not overlap the host's own network, `incusbr0`, other
  bridges, or another install sharing a tailnet. The allocator sees existing
  tenants, not arbitrary host subnets — an overlap fails at bridge creation with
  `dnsmasq: Address already in use`.
- **`--bridge`** empty (the default) creates a per-install bridge `<prefix>-net`
  so appliances share no network object with another install.
- **`--simulate-github-token`** enables a token-gated `/oauth/github/simulate`
  endpoint for unattended login (`sc login --simulate-token … --as <user>`). It
  coexists with real OAuth. Treat the secret like a password; it is a dev and
  e2e facility.

## Tenants

```bash
sc-adm tenant list                 # every tenant on the install
sc-adm tenant list <tenant>        # every resource in one tenant
sc-adm tenant status <tenant>
sc-adm tenant create acme --ssh-key "$(cat ~/.ssh/id_ed25519.pub)" [--tailscale-authkey …]
                                   # login user = tenant name (--unix-user overrides); CIDR pool derived from the
                                   # install; no --dns-suffix (deprecated: the suffix is the tenant name)
sc-adm tenant create moyn-dev --member thieso2 --member skorfmann   # Shared Tenant: members must have logged in
sc-adm tenant grant acme alice     # Tenant Access: every project + membership + the member's key on machines
sc-adm tenant revoke acme alice    # also strips alice's key from every running machine (rerun completes a failed strip)
sc-adm tenant users acme
sc-adm tenant set-ssh-key acme "ssh-ed25519 …"      # replace the key list
sc-adm tenant add-ssh-key acme "ssh-ed25519 …"      # append / remove-ssh-key drops one (never the last)
                                                     # and strips it from every running machine
sc-adm tenant rerender acme [project]                # re-render profiles after a release (new machines only)
# On a host with several installs, the tenant commands find the tenant's install
# by themselves when SANDCASTLE_INCUS_PROJECT_PREFIX is unset (ambiguous → error);
# `tenant create` and `sc-adm update` still need the prefix (--prefix / env).
sc-adm tenant delete acme --purge --yes              # all-or-nothing (machines, volumes, sidecar, bridge)
sc-adm tenant payload-sync acme --check
sc-adm tenant keys-sync acme --check                  # what each app project publishes of the Tenant Authorized Keys
sc-adm tenant keys-sync acme                          # publish them (one file per project; no machine is touched)
sc-adm tenant keys-sync                               # every tenant of the install
sc-adm tenant keys-migrate acme --check               # sshd state + revoked keys left per running machine (changes nothing)
sc-adm tenant keys-migrate acme                       # publish, set up sshd on machines created before, strip revoked keys
sc-adm tenant keys-migrate                            # every tenant of the install
sc-adm tenant scratch-migrate acme --check            # machines that would get a /scratch volume
sc-adm tenant scratch-migrate acme --project default  # one app project at a time (short or full name; repeatable)
sc-adm tenant scratch-migrate acme                    # create + attach <m>-scratch (idempotent; never moves data)
sc-adm tenant delete acme --purge --yes
```

`keys-sync` publishes the Tenant Authorized Keys (the tenant's own keys, every
member's keys, the Kitchen's key) as the file `<login user>` on the `sc-keys`
volume of every app project, which machines mount read-only at `/.sc/keys`
(ADR-0034). Create, grant, revoke, the `*-ssh-key` commands, `rerender`,
`sc-adm update` and every login publish on their own, so run `keys-sync` to
check or to repair. Rows: `current`, `STALE`, `TORN`, `EXTRA-ENTRIES`,
`MISSING-FILE`, `MISSING-DEVICE`, `MISSING-VOLUME`, `UNKNOWN`,
`FACTS-UNREADABLE`. It exits non-zero when a project is not current.

`keys-migrate` makes sshd read that file on the machines created before sshd
did (ADR-0035); new machines are set up by cloud-init. It publishes like
`keys-sync`, then checks every running machine through the Incus API and
installs an sshd drop-in for the login user plus a bounded wait for the
`/.sc/keys` mount. It writes no key. One row per machine: `effective`, `MOUNT-MISSING`,
`NOT-INSTALLED`, `INSTALLED-NOT-EFFECTIVE`, `FILE-MISSING`, `FILE-REFUSED`,
`UNKNOWN`, and `stopped` or `bare`, which do not fail the run. It exits
non-zero when a project is not current or a machine is in any other state than
`effective`, `stopped` or `bare`. It has no project filter: a write run covers
the whole tenant.

Revoked keys (ADR-0039). A member revoke, a Login Allowlist removal,
`sc-adm kitchen destroy` and `tenant remove-ssh-key` record the key as
removed, publish without it, then strip its lines from `~/.ssh/authorized_keys`
and `~/.ssh/authorized_keys2` of the login user on every running machine.
`sc-adm` does it before it returns and prints one row per machine; the Auth App
does it in the background and logs each machine in the activity log. A key is
stripped only when it was recorded as removed and nothing grants it today. A
granted key is never stripped. When the tenant's keys cannot be read nothing is
stripped and the command says so.

- A revoke's rows read `running` in place of the state (it does not read
  sshd) and go to stderr with `--output json`. It enters no machine while
  the tenant has no revoked key.
- Each `keys-migrate` row gains `; revoked keys: N removed, none present` (or
  `N STILL PRESENT`, and `N unmanaged line(s)`), then one line per key:
  `- removed`, `! revoked`, `? unmanaged`, named by fingerprint.
- `keys-migrate` is the catch-up for machines a revoke missed: stopped,
  restored from a snapshot, made from an image that carried the key.
  `--check` removes nothing and exits non-zero while a revoked key is present.
- Unmanaged lines (neither granted nor recorded as removed: hand-added keys,
  keys revoked before this) are reported, never removed.
- A login that replaces a key, `set-ssh-key` and a Kitchen redeploy record
  nothing; the old key stays in `~/.ssh/authorized_keys`.
- Allowlist removal suspends the user in every Shared Tenant that lists them;
  the allowlist row goes last ("the user is still allowlisted; repeat the
  removal" on failure). A Shared Tenant that stored the suspension and then
  failed to render is named on the page and does not stop the removal
  (`sc-adm tenant rerender <tenant>`, then `keys-migrate`). Membership stays:
  allowlisting again, or the user's next login, restores the keys. The user's
  own Personal Tenant keeps the key.
- A member is recorded with the keys of their Personal Tenant, the login key
  the Auth App stored and, when the Personal Tenant is gone, their section of
  the published key file. `NO KEY OF <user> WAS REVOKED ON THE MACHINES`
  means none was found: find the key as an unmanaged line with
  `keys-migrate --check`, remove it with `tenant remove-ssh-key <tenant>
  <key>` (it records any key, and warns when the tenant never held it).
- A record is per key and origin. A grant to the same origin forgets it; a
  grant from elsewhere leaves it waiting until nothing grants the key.
- At most 128 removed keys per tenant; the oldest is dropped with a
  `WARNING` and from then on shows as unmanaged.
- The strip runs as the login user. `REVOKED KEYS NOT CHECKED` means a file
  could not be read or rewritten, or the tenant's keys could not be read.
  `unmanaged lines not counted` on a tenant without revoked keys fails nothing. A
  revoked key that `/.sc/keys` still holds is kept and counted as present:
  run `keys-sync`, then repeat.
- Limits: a key the member replaced by a later login is not recorded and
  shows as unmanaged, so read the unmanaged lines after a revoke; a `sudo`
  member could have planted another key; open SSH sessions survive; a
  snapshot restore brings the key back until the next `keys-migrate`.

Order on an existing install: update the Auth App, `keys-sync`,
`keys-migrate`, then `keys-migrate --check` until it exits 0. A stopped
machine is set up by a later run or by `sc fix <machine> --only
authorized-keys`.

- The publisher owns the whole volume. A publication deletes every entry
  except the login user's key file, and replaces a `sc-keys` profile device
  that differs. `EXTRA-ENTRIES` names what `--check` found; `--check` deletes
  nothing.
- `FACTS-UNREADABLE`: a member's Personal Tenant could not be read, or the
  Kitchen record does not parse. Nothing was written for that tenant and the
  published files are unchanged. Fix the cause the row names, then rerun.
- A publication that fails after `grant`, `revoke` or a `*-ssh-key` command
  prints `WARNING: ...` on stderr and the command still succeeds. A strip
  that fails after a revoke exits non-zero and names
  `sc-adm tenant keys-migrate <tenant>`. Run
  `keys-sync <tenant>` to repair. The Auth App logs the same line to its
  journal.
- Only `sc-adm` and the Auth App create `sc-keys`. Update the Auth App before
  the admin CLI: an older Auth App cannot delete a project that holds the
  volume ("Only empty projects can be removed"). Repair by hand:
  `incus profile device remove REMOTE:default sc-keys --project P`, then
  `incus storage volume delete REMOTE:POOL sc-keys --project P`, then delete
  the project again.

`scratch-migrate` gives machines created before scratch volumes existed their
own `<machine>-scratch` volume (default `100GiB`) at `/scratch`: live for a
running container, at the next start for a stopped machine, at the next
restart for a running VM. `/tmp` and `/var/tmp` move onto it only once the
guest unit runs, so follow with `sc fix <machine> --only scratch` and a
restart. A same-name volume without the `user.sandcastle.scratch` marker is
reported as `FAILED` and never adopted, by `--check` too. A `--bare` machine
without scratch is reported as `skipped (bare machine: re-create it to get
scratch)`: it has no login for `sc fix` to install the guest unit.

Normal tenants are provisioned automatically by the Auth App on a user's first
`sc login`; `sc-adm tenant create` is the admin-minted path. `--dry-run` renders
the plan first — use it.

**`sc-adm tenant create` re-run without `--unix-user` / `--ssh-key` overwrites the
stored values with defaults**, breaking login for that tenant. Repair through the
product path: an `sc login` against the auth-app re-renders the profile.

`sc-adm tenant create` takes its CIDR and storage pools from the flags
(`--cidr-pool`, `--storage-pool`), then `SANDCASTLE_CIDR_POOL` /
`SANDCASTLE_STORAGE_POOL`, then the targeted install's Auth App environment,
then that install's tenants; it prints each pool and its source on stderr. An
existing tenant keeps its network (its own /16 unless a pool is named) and its
recorded storage pool; a different storage pool is refused.

`--purge` on delete removes durable tenant volumes and the Incus project. Without
it the volumes survive. The Tenant DNS Suffix is immutable, so a tenant
provisioned before a fix keeps its original suffix — use a fresh tenant name to
retest.

## Users and projects

```bash
sc-adm user create alice --tenant acme     # restricted cert + join token
sc-adm user token alice --tenant acme      # another certificate add token
sc-adm user delete alice --yes
sc-adm project create acme backend         # scaffolding only; does NOT extend the cert
sc-adm project delete acme backend --yes   # machines, volumes, profiles, Incus project
sc-adm list acme/backend                   # machines in a tenant/project, queried live
```

The admin `project create` scaffolds only. The tenant's own `sc project create`
goes through the broker, which scaffolds **and extends the tenant's restricted
certificate** to cover the new project. Prefer the tenant path.

## Public DNS Zones

```bash
sc-adm public-dns-zone add hase.de --token-file ~/.cf-token   # or --token <t>, or token on stdin
sc-adm public-dns-zone add e2e.sc.tc42.uk --token-file ~/.cf   # a name inside the Cloudflare zone tc42.uk
sc-adm public-dns-zone list [--output json]                   # ZONE CLOUDFLARE-ZONE CLOUDFLARE-ID TOKEN CLAIMS CREATED-BY CREATED
sc-adm public-dns-zone set-token hase.de --token-file ~/.new  # rotate in place
sc-adm public-dns-zone remove hase.de                         # refused while Project Domains are claimed; no --force
```

The registry of names tenants may claim Project Domains under (ADR-0027). A
Public DNS Zone may be the Cloudflare zone itself or any name inside it; the
Cloudflare zone that contains it is resolved at `add` time (longest match among
the zones the token can see) and shown by `list` as `CLOUDFLARE-ZONE`. Records
are written into that Cloudflare zone under their full names. Every verb takes `--dry-run`; all are thin clients of the Auth App's
admin-only `/api/public-dns-zones`, so they need `sc login` as a Sandcastle
Admin, work through a tunnel, and need no redeploy. `sc admin public-dns-zone …`
is the same command. Token scope: `Zone > DNS > Edit` + `Zone > Zone > Read` on
the containing Cloudflare zone. `add`/`set-token` validate against Cloudflare
first and store nothing on rejection (`Cloudflare rejected the token for zone
<zone>: …`; no containing zone visible → `… the token cannot see a zone
containing <zone> (check Zone > Zone > Read and the zone the token is scoped to)`). Zones
may not nest (`… overlaps registered zone <other>; zones may not nest`). The
token is encrypted at rest and never shown — `TOKEN` is an 8-hex fingerprint.

Which Let's Encrypt the install orders machine certificates from is set at
deploy time: `sc-adm install … --acme-directory
https://acme-staging-v02.api.letsencrypt.org/directory` (staging: no budget
spent, not browser-trusted — e2e and first runs) or the default production
directory; also on `sc-adm auth-app deploy`. Switching re-orders every Machine
Certificate (one per public name). `--acme-email` is the ACME account contact. A tenant provisioned by
an older binary needs `sc-adm tenant payload-sync <tenant>` once before its
projects claim a domain (the zone-aware `caddy-setup` lives in the payload).
After a tenant claims a domain, nothing is asked of the admin: `sc ls` CERT
goes `pending` → `ok` within ~5 minutes; the diagnosis path for anything else
is `reference/troubleshooting.md`.

Default Project Domains are off by default. `sc-adm install … --default-project-domains`
(also `sc-adm auth-app deploy`; a redeploy without the flag turns it off) gives
every Project without a domain `<project>.<suffix>.<auth hostname>`. It needs a
Public DNS Zone covering the Auth Hostname and claims at most 10 new defaults
per 7 days (one Let's Encrypt order each). New Project Domain claims start on
`sidecar-only` routing; `--default-project-routing=machine|sidecar|sidecar-only`
on `sc-adm install` and `sc-adm auth-app deploy` (env
`SANDCASTLE_AUTH_DEFAULT_PROJECT_ROUTING`, empty means `sidecar-only`) changes
that, and a redeploy without the flag returns to `sidecar-only`. Existing
claims keep theirs; moving them is the tenant's own flip (`sc project routing`).
Before new claims can land on the sidecar, update the Auth App, payload-sync the
tenant, and remove legacy sidecar tailnet publications; until then a new claim
falls back to `machine` with a note. Check the proxy with
`incus exec REMOTE:sidecar --project <infra project> -- systemctl is-active sandcastle-route.service`.

## Images

```bash
sc-adm image import base|ai|dev <source-ref>   # OCI image → Incus + Sandcastle alias
sc-adm image sync <image-ref>
sc-adm image build base|ai|dev                 # local OCI build (docker)
sc-adm image build-remote all --ghcr-repo …    # build in the Image Builder appliance, push to GHCR
sc-adm image builder provision|status|destroy
sc-adm image kitchen-base load --approvals F --allowed-signers F --artifacts DIR [--tenant T] [--prefix P] \
  [--version N]                                  # signed Kitchen base → the install's registry, by digest
# --registry HOST --username U --password-file F [--ca-file PEM] load into another registry instead.
# A load into the install's registry is recorded in ~/.config/sandcastle/registry/<prefix>-<tenant>.kitchen-base.json
# (version, index_digest, per-platform manifest_digest, approvals_serial, contract_version);
# `sc-adm registry status --output json` shows it as kitchenBase.
```

Sandcastle needs **no prebuilt images**: base, AI, and dev all default to stock
upstream images pulled on demand. These commands exist for deployments that want
custom ones.

OCI images run as *application* containers under Incus — systemd never boots, so
they are **not** usable as machine images. A machine image must be a system
container image (systemd as PID 1); build one by provisioning a throwaway machine
and publishing it (`sc image save`, or `mise run image:dev:build-in-project`).

## Image build service (opt-in, ADR-0042)

```bash
sc-adm image-build deploy --tenant T [--worker-type container|virtual-machine] [--cpus 2] [--memory-mib 4096] \
  [--disk-gib 30] [--processes 4000] [--build-minutes 30] [--deny CIDR]... [--subnet CIDR]   # controller + restricted build project
sc-adm image-build enroll --tenant T      # the Kitchen's key on its Machine, enrollment, KITCHEN_IMAGE_BUILD_SERVICE drop-in
sc-adm image-build status --tenant T      # controller, workers now, enrollments, egress rules
sc-adm image-build unenroll --tenant T    # back to the Kitchen's builder Box
sc-adm image-build destroy --tenant T --yes
```

The Kitchen then builds `[image]` Dockerfiles in a disposable `ibw-` worker of the project
`imagebuild-<prefix>-<tenant>`, on the bridge `ibn-<hash>`, which reaches the internet and no private or tailnet
address, instead of a `kb-` builder Box. A worker holds no secret and is deleted on every way out. The controller
(Machine `image-build` in the services project) answers only enrolled certificates, with mutual TLS on port 9471.
Its Incus certificate reaches the build project alone. The Kitchen's side is
`sc image build remote|service …` (`reference/kitchen.md` does not need it: the Kitchen runs it). Diagnose with
`sc-adm image-build status` and `journalctl -u sandcastle-image-build` on the controller.

## Fleet updates

```bash
sc-adm update --check                  # version table: appliances + every sidecar
sc-adm update --all --yes              # everything: global components, every sidecar, every tenant's profiles re-rendered, then this CLI
sc-adm update --yes                    # update the install's global components (and the Kitchen if deployed)
sc-adm update --version vX.Y.Z --yes   # pin, or roll back
sc-adm update --tenants acme,beta      # also force-roll named sidecars
sc-adm update --all-tenants
sc-adm update --prefix id              # when several installs share this remote
```

Sidecars are normally tenant-managed through `sc update`; `--tenants` /
`--all-tenants` force the roll. A row reading `unknown` means the instance
predates version stamping and is treated as outdated. Tunnel installs have no
broker appliance, so an auth-app-only table is correct there.

## The Kitchen

The Kitchen is an optional web service that launches a Box for a GitHub
repository, issue or pull request. It runs as a Machine in a services project
of a Shared Tenant, and creates Boxes in a Launch Project of the same tenant.
What it needs from the operator (platform, GitHub App, optional services, each
repository's `kitchen-setup.toml`, and what a redeploy keeps) is listed in
`docs/kitchen-requirements.md`.

```bash
sc-adm kitchen deploy --tenant kitchen --hostname kitchen.example.com \
  --launch-project boxes --github-org acme --admins alice,bob          # prints the GitHub App setup link
sc-adm kitchen deploy ... --github-client-id Iv1.abc --github-client-secret-file ~/.kitchen-secret   # override: an App registered by hand
sc-adm kitchen deploy ... --simulate-github-token SECRET --kitchen-binary bin/kitchen   # dev / e2e, no GitHub App
sc-adm kitchen deploy ... --publish        # public internet via a Machine Tunnel (default: tailnet only)
sc-adm kitchen deploy ... --no-publish     # leave the hostname alone
sc-adm kitchen deploy ... --archive-days 30  # keep a deleted Box's archive 30 days (default 0: for good)
sc-adm kitchen deploy ... --herdr-links    # an "Add to herdr" link on each running Box
sc-adm kitchen deploy ... --launch-domain boxes.example.com   # Boxes get https://<box>.boxes.example.com (needs a Public DNS Zone + sc login)
sc-adm kitchen deploy ... --brain-url URL --brain-token-file F \
  --summary-model-url URL --summary-model-key-file F   # summarize each deleted Box into the brain (all four or none)
sc-adm kitchen deploy ... --1password-vault VAULT --1password-token-file F   # also read Repository secrets from 1Password (both or neither)
sc-adm kitchen deploy ... --no-1password   # stop reading 1Password
sc-adm kitchen deploy ... --ghcr-pull-token-file F   # every Box pulls from ghcr.io with this classic read:packages token
sc-adm kitchen deploy ... --no-ghcr-pull   # drop the pull token
sc-adm kitchen deploy ... --fetch-deny 203.0.113.9   # more public addresses the web fetch refuses (replaces earlier ones; the host's are added by itself)
sc-adm kitchen deploy ... --box-token launcher   # a Box gets its launcher's GitHub token (default: app)
sc-adm kitchen deploy ... --admission network    # everyone on the tailnet, any repo they can read (default: organization)
sc-adm kitchen deploy ... --cleanup report   # Cleanup of idle Boxes: off (default), report or act
sc-adm kitchen deploy ... --cleanup-idle-days 3 --cleanup-stopped-days 30 --cleanup-closed-days 7 --cleanup-every-hours 24
sc-adm kitchen admission network --via-auth  # same change as an admin login, no Incus cert (mise run deploy:kitchen)
sc-adm kitchen status                      # units, /healthz, hostname, tunnel, admission, credential scope
sc-adm kitchen destroy --yes               # Machine + credential; Launch Project and Boxes stay
```

- Deploy is idempotent. A second run with the same inputs ends with
  `Nothing changed.` Re-run it to repair, to finish an interrupted run, or to
  change a setting. Every run migrates; units restart only when something they
  loaded changed (`Changed:` then lists `restart of the units`).
- The Kitchen sets up its own GitHub App. A deploy without
  `--github-client-id` ends with `GitHub App: not set up yet` and a one-time
  link `https://<hostname>/setup/github-app?token=…` (JSON:
  `githubAppSetupUrl`). A person opens it in a browser, confirms on GitHub,
  installs the App on the organization and signs in. The link works once, for
  a day, and only until the Kitchen has its App; every deploy prints a new one
  and ends the one before. Hand the link to the operator; do not open it
  yourself and do not paste it anywhere else. A Kitchen admin sees the App's
  status at `/admin/github-app`.
- `--github-client-id` with a client secret is an override for an App
  registered by hand. Give both or neither. Deploy does not prompt for them.
- A deploy of an existing Kitchen that names no client and no simulate token
  keeps what the Kitchen was deployed with, so an upgrade never ends sign-in.
  `--own-github-app` drops the client and the simulate token; the Kitchen
  then sets up its own App and deploy prints the setup link. It is refused
  together with a client or a simulate token.
- The client secret goes in `--github-client-secret-file` or
  `SANDCASTLE_KITCHEN_GITHUB_CLIENT_SECRET`, never on the command line. A
  secret flag wins over the environment variable.
- `--github-url <url>` points the Kitchen at a GitHub Enterprise Server.
  `--env-file <file>` adds `KEY=value` settings the command has no flag for
  (the model proxy: `KITCHEN_PROXY_URL`, `KITCHEN_PROXY_API_KEY`). A later
  deploy keeps them without the file; a new `--env-file` line replaces the
  kept one of the same name, and `--unset-env KEY` (repeatable) removes one.
  A malformed `--env-file` line, one that is not UTF-8 systemd reads (a
  noncharacter such as U+FDD0, a NUL or a line over 64 KiB included) or one whose
  value is nothing but `=` (a padded token pasted on its own line) is refused
  by its number only.
  The deploy stops, naming only the line number, on a line of
  `/etc/kitchen/env` it cannot read safely (a quoted value over several lines,
  a trailing backslash, a lowercase name, CRLF endings, a non-ASCII space,
  invalid UTF-8, a noncharacter, a NUL, an extra setting of nothing but `=`
  that this run does not unset or replace): edit or remove that line on the Kitchen's Machine and deploy
  again. It also stops when the file changed during the run ("run the deploy
  again"), before its files and an existing Kitchen's record are written but
  after the service user setup, the `op` install and a new `--launch-project`. That check narrows a race
  between two deploys and does not close it: run one deploy at a time.
- Brain summaries take the brain's token in `--brain-token-file` or
  `SANDCASTLE_KITCHEN_BRAIN_TOKEN` and the model's key in
  `--summary-model-key-file` or `SANDCASTLE_KITCHEN_SUMMARY_MODEL_KEY`. A
  deploy without the brain flags turns summaries off.
- 1Password takes the service account's token in `--1password-token-file` or
  `SANDCASTLE_KITCHEN_1PASSWORD_TOKEN`, never as a flag value. Deploy installs
  `op` 2.43.0 on the Kitchen's Machine and refuses a token that sees another
  vault, or not the named one, before it writes anything about 1Password. It
  cannot check that the token only reads: tell the operator to give the
  service account read access to that one vault and nothing more, because
  every member of the Shared Tenant can read the token. A deploy that names
  neither keeps the vault and the token; `--no-1password` drops them. The
  vault holds one item per repository, titled `owner/repo`, with a field
  `github-repository-id` and a field per secret name.
- A Box's own GitHub token cannot pull the organization's private images from
  ghcr.io (GHCR refuses App tokens). `--ghcr-pull-token-file` (or
  `SANDCASTLE_KITCHEN_GHCR_PULL_TOKEN`) gives every Box a classic token whose
  only scope is `read:packages`; the deploy refuses any other token. On the
  Box, Docker's helper for ghcr.io uses it unless a `docker login ghcr.io`
  was made there. Everyone who can reach a Box can read it. A deploy that
  names none keeps it; `--no-ghcr-pull` drops it.
- `--box-token launcher` gives every Box its launcher's GitHub user token
  instead of the App's: anyone who reaches the Box acts on GitHub as the
  launcher for up to 8 hours. A deploy that names none keeps the mode;
  `--box-token app` (the default) goes back.
- `--admission network` lets in everyone who reaches the Kitchen, with any
  GitHub account, and launches a Box for any repository the person can read,
  of any owner; `--github-org` becomes optional (the default owner of
  `repo#12`). The deploy refuses it with `--publish` and while the Kitchen's
  Machine has a Machine Tunnel, naming the `sc tunnel unpublish` command. A
  deploy that names none keeps the mode; `--admission organization` (the
  default) goes back. `sc kitchen status` then prints `Admission: network`
  instead of `Organization:`.
- Cleanup of idle Boxes is `off` on a fresh deploy. `--cleanup report` notes
  what it would stop and delete and changes nothing; `--cleanup act` does it. A
  Kitchen admin (`--admins`) changes the mode on the Kitchen's `/cleanup` page,
  and that choice wins over the flag from then on. A Box with work that was not
  pushed is never deleted, and a Box whose activity cannot be read is kept.
- `--simulate-github-token` prints a `WARNING: simulated GitHub mode ENABLED`
  line, and `kitchen status` shows `GitHub: SIMULATED`. Never use it in
  production.
- A tenant has one Kitchen, named by a record on the tenant's infra project
  (`user.sandcastle.v2.kitchen`) that only an admin can write. `status`,
  `destroy` and `sc-adm update` resolve the Kitchen from it; a Machine stamped
  `user.sandcastle.kind=kitchen` by hand is not a Kitchen. A deploy with
  another `--project` or `--machine` is refused: destroy first. A new
  `--hostname` is refused while the old one is published: run the
  `sc tunnel unpublish <project>:<machine> --hostname <old>` it prints.
- Every member of the Shared Tenant can reach the Kitchen's Machine as root
  and read all its secrets. Treat Tenant Access to that tenant as access to
  everything the Kitchen holds (issue #278).
- The Kitchen is on the tailnet only by default: the deploy claims the
  hostname for the Kitchen's Machine with port 8080 (`sc hostname add
  services:kitchen <host> --port 8080`), served by the tenant sidecar. It
  needs a Public DNS Zone covering the hostname, a Project Domain on the
  services project with sidecar routing, and `sc login` as a person with
  Tenant Access to the Shared Tenant. Without a login the deploy still
  succeeds up to `/healthz` and then says the hostname does not reach it.
- Going public is always explicit: `--publish` uses a Machine Tunnel to port
  8080 instead. A tunnel an earlier deploy published is kept and reported
  with the `sc tunnel unpublish` command that moves the Kitchen to the
  tailnet. GitHub webhooks do not reach a tailnet Kitchen.
- The Kitchen's certificate (`kitchen-<prefix>-<tenant>` in the trust store) is
  restricted to the Launch Project's Incus project. `sc` on the Kitchen's
  Machine, as the user `kitchen`, works in the Launch Project and is refused
  in every other project. The Kitchen's SSH key is tenant-wide: every new
  Machine of the Shared Tenant authorizes it. It is kept in the Kitchen
  record, not among the tenant's own keys.
- On the Machine: `/usr/local/bin/kitchen`, `/usr/local/bin/sc`,
  `/etc/kitchen/env`, `/etc/kitchen/app.key` (generated once, never
  rewritten), units `kitchen-web`, `kitchen-queue`, `kitchen-bake` (bakes of Repository images), `kitchen-scheduler.timer`.
  Logs: `journalctl -u kitchen-web -u kitchen-queue -u kitchen-bake`.
- A probe of `/healthz` by address must send the Kitchen's hostname as `Host`,
  or it gets a `400`.
- `sc-adm update` updates the Kitchen with the other components: both
  binaries, `kitchen migrate --force`, restart of the web, queue and bake
  units. It writes `kitchen-bake.service` on a Kitchen deployed before it.
- Repository images (#395) are on by default: the Kitchen bakes
  `kitchen-repo-<owner>-<repo>` in the Launch Project, and a writer's Launch
  starts from it. `KITCHEN_REPOSITORY_IMAGES=false` in `--env-file` turns
  them off. Bakes run under `kitchen-bake` (`journalctl -u kitchen-bake`).
- `destroy` refuses while the Machine publishes a tunnel and prints the
  command: `sc tunnel unpublish <project>:<machine> --hostname <fqdn>`. It
  needs no running Machine, leaves the tenant's own SSH keys alone, and a
  destroy that stopped midway is finished by running it again.

## The install's OCI registry

Opt-in, one per install (ADR-0041): zot on a Machine of a Shared Tenant's
services project, reachable on the tailnet and from the install's Machines
only, under a hostname the tenant sidecar serves with Let's Encrypt TLS.

```bash
sc-adm registry deploy --tenant kitchen --hostname registry.example.com   # needs sc login, a zone, sidecar routing
sc-adm registry deploy ... --no-hostname         # leave the name unclaimed
sc-adm registry deploy ... --rotate-credential   # new push password; the old one stops working
sc-adm registry status [--output json]           # address, machine, volume, repositories, credentialFile
sc-adm registry login                            # docker login with the push credential (stdin)
sc-adm registry destroy --yes [--delete-data]    # Machine + record; the volume stays unless --delete-data
```

- Anyone who reaches it pulls; push is user `sandcastle-push` with the
  password in `~/.config/sandcastle/registry/<prefix>-<tenant>.json` (0600).
  Never copy that file to a Machine, Box or build worker.
- A tag never moves: a push of another manifest under an existing tag is
  `denied`. Push a new tag; refer to images by digest.
- On the Machine: `/usr/local/bin/zot`, `/etc/sandcastle-registry/`,
  unit `sandcastle-registry.service` (`journalctl -u sandcastle-registry`),
  zot on `127.0.0.1:5000`, data on volume `sandcastle-registry-<machine>`
  at `/var/lib/sandcastle-registry`.
- A destroy keeps the volume, and the next deploy with the same tenant and
  Machine serves the same images.
- `--hostname` must lie outside the project's own Project Domain (the Auth App
  refuses an overlapping explicit name), e.g. `registry.<zone>`.
- Anonymous pull needs a containerd-based client (Docker's containerd image
  store, BuildKit, crane). Docker's classic store fails with `no basic auth
  credentials`: zot answers its `/v2/` ping with 401 by design.

## Services and appliances

`sc-adm auth-app serve` and `sc-adm project broker-serve` are the long-running
services; the deploy commands install them under systemd inside their appliances.
`sc-adm sidecar tls-sign` runs on a tenant sidecar and serves the tenant-CA leaf
signer. You run these only when operating an appliance by hand — inspect them
with journalctl instead:

```bash
sc-adm incus exec <install>:<auth-app-instance> --project <infra-project> -- \
  journalctl -u sandcastle-auth-app -n 100 --no-pager
```

`sc-adm tld refresh` regenerates the embedded IANA TLD and special-use deny-list
snapshots used to validate Tenant DNS Suffixes; it writes Go source and belongs
in a commit, not on a server.
