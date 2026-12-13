# ADR-0037: The tenant sidecar ends TLS and routes names and ports to Machines

Date: 2026-12-11. Status: accepted, implemented on the branch
`adr/public-names-sidecar-ingress` (see Implementation notes). Decided by Thies.
Reviewed adversarially by three models on 2026-12-11; this version
incorporates that review.
**Builds on** ADR-0036. **Amends** ADR-0028 decision 4 (certificates are
installed in the Machine), ADR-0031 decision 1 (every Machine's Caddy
proxies to `localhost:3000`) and ADR-0013 (no per-tenant HTTPS proxy).

## Context

TLS for public names ends inside each Machine today. The Auth App pushes the
Project Certificate and its key into every Machine of the Project
(`/etc/sandcastle/tls/<project domain>/`). Each Machine's Caddy serves
`:443` and sends every name to `localhost:3000` (ADR-0031). This has four
effects:

- Root on any Machine of a Project can read a key that is valid for every
  name in the Project. In a Shared Tenant (ADR-0029) that includes the
  Machines of other members.
- Every public name needs its own A record, because each points at a
  different Machine address.
- Only port 3000 is reachable over HTTPS. The Kitchen works around this with
  a second Caddy in the Box image (`images/box/box.sh`) that reads
  `<port>.<box>.<domain>` and serves ports 8000 to 8999.
- An agent on a Machine has no way to publish a port.

The tenant sidecar is already on the data path. It is the Tailscale subnet
router for the tenant network, so every request from the tailnet to a
Machine passes through it. It has a fixed bridge address, the tenant's DNS
address (`.3`, `DNSHostOctet`). It runs in the tenant's infra project, which
the tenant's restricted Incus certificate cannot list (`RestrictedProjects`
in `internal/tenant/create_plan_v2.go`). It already runs the Sandcastle
binary for the certificate signer (`sandcastle-admin sidecar tls-sign` on
`9443`). It has no Caddy unless the deprecated sidecar tailnet publication
installed one (`internal/incusx/tailnet_publications.go`).

All Machines of a tenant, across Projects and Shared Tenant members, share
one bridge on one host. No Machine NIC sets Incus' `security.ipv4_filtering`
or `security.mac_filtering`, and the login user has passwordless sudo, so
today a Machine can claim another Machine's address on the bridge.

## Decision

1. **TLS ends on the tenant sidecar, in a Sandcastle proxy.** The sidecar
   runs `sandcastle-admin sidecar route`, a subcommand of the same binary
   that runs the signer. It holds every certificate of the tenant: one
   Project Certificate per Project, and any per-name certificate. It picks
   a certificate per connection from its certificate directory, so a new or
   renewed certificate needs no restart. The Auth App pushes certificates
   and keys to the sidecar only. The sidecar does not use Caddy.

2. **DNS points at the sidecar's bridge address, never at a Machine.** Each
   Project Domain gets one wildcard A record, `*.<domain>`, with the
   sidecar's bridge address. An explicit name outside a Project Domain gets
   one A record with the same address. The proxy listens only on that
   address. Clients reach it through the subnet route, as they reach
   Machines today. Machines reach it directly on the bridge.

3. **The sidecar routes from a Route Table it reads, not from config.** The
   Auth App writes the **Route Table** to the sidecar as one file, replaced
   atomically. The proxy re-reads it when it changes and keeps existing
   connections open. Each entry maps a name to a Machine, its current
   address and a port:
   - A Machine's derived name, and an explicit wildcard name such as
     `*.testbox.<domain>`, map to the Machine's **default port**.
   - An alias maps to the port it was claimed with
     (`sc hostname add … --port 9000`).

   Two forms are read from the request and never stored:
   - A **port name** `<port>-<machine>.<domain>` maps to that Machine and
     port. It applies to Machine names only, not to aliases. Alias labels
     that match `^[0-9]+-` are refused at claim time, so a port name can
     never be shadowed. A port name longer than 63 characters is refused.
   - A **URL port** `https://<name>:<port>` maps to the Machine of `<name>`
     and to `<port>`. The proxy listens on `:443`, and an nft rule on the
     sidecar redirects ports 1024 to 32767 on the bridge address to it,
     except the ports the sidecar uses itself (`53`, `9443`). The proxy
     reads the port from the `Host` header.

   An unknown name gets a 404 from the proxy. Plain HTTP on `:80` redirects
   to HTTPS.

4. **A forwarder on each Machine passes traffic to its loopback.** The
   **forwarder** is a second site in the Machine's existing Caddy, on a
   fixed plain-HTTP port on the Machine's bridge address.
   *Amended during implementation:* the forwarder is its own systemd unit,
   `sandcastle-forwarder.service`, running the platform Caddy with its own
   config (`/etc/sandcastle/forwarder/Caddyfile`, `admin off`), independent
   of caddy-setup and the Caddy Owned Marker. See `implementation-notes.md`
   (2026-12-11). The sidecar
   proxy sends each request there with two headers, which it always
   overwrites: the target port and the intended Machine name. The
   forwarder:
   - refuses a request whose Machine name is not its own (421), so a stale
     Route Table entry never reaches the wrong Machine;
   - checks that the port is open (decision 5);
   - removes both headers and passes the request to `localhost:<port>`,
     trying IPv4 and IPv6, because dev servers often bind only `::1`.

   The two hops together carry HTTP/1.1 with Upgrade (websockets), stream
   responses without buffering (server-sent events), set no body size
   limit, keep `Host`, and set `X-Forwarded-For`, `X-Forwarded-Proto` and
   `X-Forwarded-Host`. HTTP/2 to the service and gRPC are out of scope for
   the first release.

5. **Ports are closed until opened, and the Machine alone decides.** The
   forwarder passes a request only to an **open port**: a port with a file
   in `/etc/sandcastle/ports.d/` (for example `ports.d/8123`). One file per
   port makes opening and closing atomic. The forwarder checks the file on
   every request, so opening a port needs no reload. Nothing else grants a
   port: the headers carry no permission, and the Auth App holds none.
   - `sc create` opens the default port. `sc hostname add --port N` opens
     `N`.
   - `sc port open|close|list <machine> [<port>]` changes the directory
     from a laptop. It writes through Incus with the user's restricted
     certificate, the way `sc tunnel publish` installs its connector.
   - `sc-port open|close|list [<port>]` changes it on the Machine and needs
     no credentials. The directory is writable by the Machine's login user.

   A closed port gets a 404 that names the command to open it and carries
   the header `X-Sandcastle: port-closed`, so it cannot be mistaken for the
   service's own 404.

6. **The boundary is the Tenant Tailnet, and there is no login.** The proxy
   does not authenticate requests, and access control is the service's own
   job. The forwarder accepts requests only from the sidecar's address, but
   that is not a security boundary: the subnet router translates every
   tailnet peer's address to the sidecar's. The open list is the control.

7. **Machines cannot impersonate each other on the bridge.** Machine NICs
   get `security.ipv4_filtering` and `security.mac_filtering`, so a Machine
   can no longer claim the sidecar's or another Machine's address. That
   protects the plain-HTTP last leg, which now crosses the bridge between
   the sidecar and the Machine. It is a precondition for decision 4.

8. **Machine Tunnels stay separate.** A Machine Tunnel connects Cloudflare
   to `localhost:<port>` from inside the Machine. It bypasses the sidecar
   and the open list on purpose: publishing a tunnel is itself the explicit
   step that exposes that port.

9. **The Machine Private Hostname keeps its own path until it is removed.**
   The Machine's Caddy keeps serving the private name on `:443` with the
   Tenant-CA leaf, as ADR-0036 promises for the deprecated stack. It stops
   serving public names.

10. **An agent on a Machine can publish a port.** The platform payload
    ships `sc-port`, which also prints URLs (`sc-port url 8123` prints
    `https://8123-<machine>.<domain>`), and a short agent skill. The
    in-machine agent setup (`bin/install-agentic.sh`) and the Box setup
    (`images/box/box.sh`) install it. The skill tells an agent to:
    - open the port with `sc-port open <port>`;
    - allow the hostname in its dev server (Vite `allowedHosts`, Rails
      `config.hosts`, Django `ALLOWED_HOSTS` and `CSRF_TRUSTED_ORIGINS`),
      and trust `X-Forwarded-Proto`;
    - use host-only cookies;
    - give the user the URL from `sc-port url <port>`, and say that it
      works only on the tailnet and has no login.

## Samples

The Project Domain is `default.thies.gutemine.moyn.dev`, shortened to `D`.
The Machine `testbox` runs an app on 3000 and an admin service on 9000. The
alias `admin-testbox` was claimed with `--port 9000`. Port 8123 is open.

| URL | Route | Result |
| --- | --- | --- |
| `https://testbox.D` | `testbox`, default port 3000 | forwarded |
| `https://admin-testbox.D` | `testbox`, alias port 9000 | forwarded |
| `https://8123-testbox.D` | `testbox`, port name 8123 | forwarded, 8123 is open |
| `https://testbox.D:8123` | `testbox`, URL port 8123 | forwarded, same as above |
| `https://5432-testbox.D` | `testbox`, port name 5432 | 404 `port-closed` from the forwarder |
| `https://ghost.D` | none | 404 from the sidecar |
| `https://admin.testbox.D` | none | resolves through `*.D`, then fails the TLS handshake: no certificate covers two labels (ADR-0036) |
| `sc hostname add default:box 8123-testbox.D` | none | refused at claim: an alias may not look like a port name |

## The order of the move

The move is per Project. The proxy, the forwarder and the open list reach
every Machine through the platform payload first, while the old path keeps
working.

1. Turn on NIC filtering (decision 7) and verify it with DHCP on the tenant
   bridge. This is the first step because it protects every later one.
2. Ship the forwarder site, `ports.d` and `sc-port`. Each Machine's default
   port and alias ports are written to `ports.d`. Nothing routes through it
   yet.
3. Ship the sidecar proxy. The Auth App pushes certificates and the Route
   Table to the sidecar, and still pushes certificates to the Machines.
4. Flip a Project: the Auth App replaces its per-Machine A records and
   `*.<machine>` records with `*.<domain>`, in one reconcile pass. Rolling
   back is flipping the records back, because the Machines still hold valid
   certificates.
5. Retire the old path for that Project: the Auth App stops pushing
   certificates to its Machines, deletes the pushed keys from
   `/etc/sandcastle/tls/`, and the Machine's Caddy drops its public site
   blocks. **This is the point of no return.** After it, rolling back means
   pushing certificates to the Machines again.
6. Update the Kitchen: the Box sets its default port to 3773, opens the
   ports it publishes today (8000 to 8999) in `ports.d`, drops its router,
   and installs the agent skill. The Kitchen stops waiting for the router's
   readiness line (`ROUTER_READY` in `kitchen/src/actions/boxes.rs`) and
   takes the T3 origin from the Box's derived name. Box links change from
   `<port>.<box>.<domain>` to `<port>-<box>.<domain>`.
7. Retire the deprecated sidecar tailnet publication, which would otherwise
   install its own Caddy on the sidecar.

If the sidecar is recreated, the Auth App pushes the Route Table and every
certificate again from its own state. The proxy reports the version of the
table it serves, and the Auth App pushes again when it differs.

## What is not on `main`

All of it, in the order above. Two parts have never been tried:
`security.ipv4_filtering` on a DHCP-addressed Machine on the tenant bridge,
and checking a `ports.d` file per request from the Machine's Caddy. Both
need a prototype before step 1.

## Consequences

- **Keys leave the Machines** after step 5. Root on a Machine can no longer
  read a key that serves another Machine's name.
- **New names need no DNS change.** Creating a Machine, adding an alias and
  opening a port do not call the Cloudflare API, and they work without
  waiting for DNS to propagate.
- **Changes do not drop connections.** The Route Table and certificates are
  data the proxy reads, so a Machine starting in a Shared Tenant does not
  reset other members' websockets.
- **Only HTTP and HTTPS follow a name.** Every name resolves to the sidecar,
  so `ssh testbox.D` and a database client pointed at `testbox.D:5432`
  reach the sidecar and fail the TLS handshake. ADR-0038 covers SSH. Other
  TCP services use the Machine's address or `ssh -L`.
- **The managed SSH config block breaks for public names.** It lists them
  and relies on DNS. ADR-0038 removes them from the block before step 4.
- **The sidecar carries all HTTPS of the tenant.** It already carries all
  tailnet traffic of the tenant. A failed proxy stops HTTPS while
  `sc connect` keeps working.
- **Services see the real client.** The proxy ends the connection on the
  sidecar, so `X-Forwarded-For` carries the tailnet client's address.
- **Cookies are shared more widely than names suggest.** Browsers ignore
  the port, so `testbox.D:3000` and `testbox.D:8123` share host cookies.
  Every service under `D` can also set a `Domain=D` cookie that all its
  siblings receive, across Machines and, in a Shared Tenant, across members.
  The skill asks for host-only cookies. ADR-0036 covers the Auth App's own
  cookies.
- **A Machine that owns its Caddy** (ADR-0031) stops receiving certificates
  after step 5. To keep serving its own config, it listens on plain HTTP on
  its default port.
- **Machine-to-Machine traffic by name** goes through the sidecar.
- **NIC filtering limits networking inside a Machine** (decision 7). The
  bridge drops frames from any MAC or IPv4 address but the Machine's own.
  Macvlan interfaces, nested containers bridged onto the Machine's NIC, and a
  subnet router that keeps its clients' source addresses (Tailscale's
  `--snat-subnet-routes=false`) stop working. Nested containers behind NAT
  and a subnet router with SNAT, Tailscale's default, keep working.
- **The forwarder's Machine-name check is not authentication.** The 421 for
  a foreign `X-Sandcastle-Machine` keeps a stale Route Table entry from
  reaching the wrong Machine. The forwarder answers 403 to any peer but the
  sidecar's bridge address, which forwarder-setup takes from the Machine's
  `SIGNER` and NIC filtering (decision 7) keeps other Machines from using.
  So another Machine of the tenant cannot reach an open port bound only to
  loopback over port 61080 directly. It still reaches it through the
  sidecar, by name, like any tailnet peer. The open list and the tenant
  boundary are the access control.
- **Single host.** The bridge, the subnet route and the plain-HTTP last leg
  assume all Machines of a tenant run on one Incus host, as they do today.
- **`CONTEXT.md` adds** Route Table, forwarder, open port and port name.

## Rejected alternatives

- **Keep the certificate in every Machine** (today). Every Machine holds a
  key for every name of its Project, every name needs an A record, and port
  routing lives in each Machine's Caddy and the Box router.
- **Caddy on the sidecar.** Rendering the Route Table into Caddy config
  means a reload for every Machine start, stop and renewal in the tenant,
  and a reload closes upgraded connections such as websockets and T3
  sessions. Caddy is also not installed on most sidecars, and the
  deprecated tailnet publication rewrites its config wholesale.
- **The sidecar forwards encrypted traffic by TLS server name** to each
  Machine's `:443`. The wildcard record works, but the key stays in every
  Machine and routing is split between the sidecar and the Machines.
- **The sidecar forwards straight to `<machine address>:<port>`.** No
  forwarder is needed, but every service has to listen on the tenant
  network, and dev servers bind to loopback by default.
- **Redirect to loopback with nft on the Machine** (`route_localnet` and
  DNAT of sidecar traffic). It needs no headers, but it cannot refuse a
  request meant for another Machine, and it relies on a kernel setting most
  hosts leave off for good reason.
- **A new forwarder binary.** The platform payload already ships Caddy to
  every Machine, and a second static site there does the job.
- **Every port open by default.** Every loopback service becomes reachable
  from the tenant network, including databases and debuggers that bind to
  loopback to stay private.
- **Open a port when a service first listens on it.** A listening socket
  does not say whether the developer wants it reachable. Explicit opening
  costs one command, for a person or an agent.
- **Keep the open list in the Auth App.** An agent on the Machine would
  need credentials to change it, and the forwarder would need a second
  source of truth.
- **A login in front of every name.** The tenant tailnet is the boundary.
  An app that needs a login has its own.
- **Drop URL ports.** Port names already reach every port. URL ports stay
  because they are what people type, and the nft redirect makes them cheap.
- **ADR-0013's objection to a per-tenant HTTPS proxy** was that each
  sidecar would run its own DNS-01 issuance. That no longer applies: the
  Auth App orders certificates centrally and pushes them.

## Left open

- A deny list for ports that are rarely meant for a browser (22, 2375,
  5432, 6379) that `sc-port open` refuses without `--force`.
- Isolating Machines from each other on the bridge
  (`security.port_isolation`). It would block direct Machine-to-Machine
  traffic that some users rely on.

## Implementation notes

Decisions taken while building this ADR that differ from or add to the text
above. `implementation-notes.md` (2026-12-11) has the reasons.

- **The forwarder is its own unit.** `sandcastle-forwarder.service` runs the
  platform Caddy (`/.sc/platform/sbin/caddy`) with
  `/etc/sandcastle/forwarder/Caddyfile` and `admin off`, on port 61080. It is
  independent of caddy-setup and of the Caddy Owned Marker, so a Machine that
  owns its Caddy still forwards (amends decision 4).
- **The proxy is installed lazily.** The Auth App installs
  `sandcastle-route.service` on a tenant's sidecar when the tenant's first
  Project routes through the sidecar, by a move or by a new claim (#376). While the sidecar holds a legacy tailnet
  publication, which binds `:443` and `:80`, that flip is refused with the
  hostnames and the `sc tailnet unpublish` command.
- **Routing is a column on the Project Domain claim.** It takes `machine`
  (the default for every claim, so nothing changes until a Project flips),
  `sidecar` (step 4: DNS at the sidecar, Machines keep their certificates)
  or `sidecar-only` (step 5: no certificates on Machines). The tenant sets it
  with `sc project routing [<project>] [machine|sidecar|sidecar-only]`.
  `machine` to `sidecar-only` in one step is refused. Flipping back pushes the
  certificates to the Machines again. A tenant whose last Project leaves the
  sidecar gets an empty Route Table and no certificates.
  **Amended 2026-12-12 (#376):** a new claim starts on the install's
  default routing, `sidecar-only` unless `auth-app serve
  --default-project-routing` names another, because under `machine` routing a
  new Machine has no certificate until the next five-minute pass. Creating a
  claim is not a move, so the `machine` to `sidecar-only` rule does not apply.
  A new claim on the sidecar passes the same checks as a move off `machine`
  (legacy tailnet publications, the deployment pre-check, NIC filters), and
  only after the domain itself passed validation and the conflict scan, so a
  refused request changes nothing. If they refuse (a legacy publication, an
  unfiltered NIC, no sidecar), the claim starts on `machine` and the answer
  says why. If they fail to answer, an explicit claim fails with nothing
  stored and a Default Project Domain waits for the next backfill pass: a
  passing outage must not leave a claim on `machine` for good. A Project
  that already has explicit Machine Public Hostnames starts on `machine`:
  those names resolve to its Machines today, and a claim, which a Default
  Project Domain makes with no user action, must not re-point existing
  records. The tenant moves the Project with `sc project routing`. Claims that
  existed before keep their routing, and a replaced domain keeps the
  Project's routing.
- **The order is enforced per pass.** DNS moves to the sidecar only after the
  push succeeded and the proxy reports the pushed Route Table version. Under
  `sidecar-only` a Machine's certificate is removed only after its name
  already resolved to a verified sidecar.
- **A moved record counts after its TTL.** The reconciler writes every A
  record with a TTL of 60 seconds, so a resolver may give the old answer for
  that long after a move. A pass therefore treats a record as moved only
  after it read the record in its new place for the TTL plus ten seconds.
  Until then the sidecar keeps the route and the certificate of a name whose
  records returned to the Machines, and under `sidecar-only` a Machine keeps
  the certificate of a name whose records reached the sidecar. A name inside
  the Project Domain that kept a record of its own at its Machine, waiting
  for the forwarder, counts from the pass that read that record gone, not
  from the Project's wildcard. The pass that
  starts the wait asks for a pass at its end. The time is kept in memory: a
  restarted Auth App waits again from its first pass.
- **The way back has the same order.** `sidecar-only` to `machine` in one
  step is refused with 409, like `machine` to `sidecar-only`. After a move to
  `machine`, a record returns to a Machine only after a pass has read the
  usable certificate and its key on it. Until then the record stays at the
  sidecar, which keeps the route and the certificate until the record was
  read elsewhere for its TTL (see above). A name without a record waits the same way, so a Machine
  that was stopped under `sidecar-only` gets its record only with its
  certificate. A record whose place is unknown, because the sidecar lookup
  failed or the zone was not read, is held when the tenant's sidecar was
  handed its name. A Project's first Machine and a Machine without a per-name
  Caddy Setup Marker get their record at once, as under ADR-0028.
- **The way there waits for the forwarder.** Under `sidecar` and
  `sidecar-only` a name's own record moves to the sidecar only after a pass
  saw `sandcastle-forwarder.service` active on its Machine. The pass that
  moves the record asks the Machine itself: an answer from an earlier pass
  does not move a record, so a forwarder that stopped after a first move and
  a rollback holds the name at the Machine. A Project that is settled at the
  sidecar is not asked. A Machine created
  before the forwarder shipped has none until its next caddy-setup refresh,
  so the pass runs the platform payload's `forwarder-setup` on it once, and
  once more after each change of the Project's routing. Until
  the forwarder is seen, the Machine keeps its records next to the Project's
  wildcard and keeps its certificates, also under `sidecar-only`, and the
  routing status lists its names with the place `machine` and the reason
  `forwarder-missing`. A stopped Machine is not asked.
- **Held names are reported.** `GET /api/projects/{name}/routing` and
  `sc project routing <project>` list the names whose records the last pass
  left where they were, under every routing: at the sidecar after a move to
  `machine`, at the Machine while its forwarder is missing. Each has the
  place of the record and the reason. A Machine without a
  per-name Caddy Setup Marker never receives a certificate, so its names stay
  at the sidecar after a move to `machine`. That case is logged once as a
  warning. `implementation-notes.md` (2026-12-12) has the reasons.
- **The served version is read over Incus.** The Auth App has no network path
  to the tenant bridge, so it reads `/etc/sandcastle/route/served-version`
  back through the Incus API of the sidecar instance.
- **The proxy unit is sandboxed.** `sandcastle-route.service` runs the proxy
  as root with `CAP_NET_BIND_SERVICE` only, `NoNewPrivileges`,
  `ProtectSystem=strict` with `/etc/sandcastle/route` writable,
  `PrivateTmp`, `ProtectHome` and the address families `AF_INET`, `AF_INET6`
  and `AF_UNIX`. The two `nft` lines run outside the sandbox (`+`). The unit
  deletes the URL port redirect when the proxy stops.
- **`NoNewPrivileges` needs a drop-in in a container.** In an LXC container
  the image's generator writes
  `/run/systemd/system/service.d/zzz-lxc-service.conf` for every service. It
  sets `NoNewPrivileges=no`, `ProtectProc=default`, `ProtectControlGroups=no`
  and `ProtectKernelTunables=no` after the unit's own settings. systemd
  applies the drop-ins of a unit in the order of their file names, whichever
  directory holds them, so the push also writes
  `/etc/systemd/system/sandcastle-route.service.d/zzzz-sandcastle-route.conf`
  with `NoNewPrivileges=yes`, which is read last. The other three settings
  stay as the generator leaves them: the unit never set them, and they need
  mounts that an unprivileged container may not make.
- **The served version is proof of a live proxy.** The file exists only while
  the proxy has bound both listeners, serves a Route Table and has loaded
  every certificate directory present. The proxy removes it when it starts,
  when it stops and while a directory fails to load. A push that changes a
  file or starts the unit removes it and waits for the proxy to write it
  again.
- **Explicit outside names keep `*.name`.** An explicit name outside a
  Project Domain keeps its wildcard record and subtree reservation. Under
  sidecar routing both the name and `*.name` point at the sidecar, and the
  Route Table maps both to the claim's port, else the default port.
- **The default port is an instance key.** `sc create --port N` sets
  `user.sandcastle.v2.default-port`. Without it the default port is 3000; the
  Kitchen creates Boxes with 3773. `machine` routing still proxies to 3000.
  `sc port default <machine> [<port>|default]` reads or changes it on an
  existing Machine: it opens the port first, then sets the key. A Box from
  before step 6 is updated with `sc port default <box> 3773` and a new Launch
  (`images/box/README.md`, "Boxes created before sidecar routing").
- **What opens a port.** The forwarder's setup opens the default port once,
  when it creates `ports.d`. `sc hostname add --port N` stores the port the
  name routes to and then opens `N` on the Machine with the script
  `sc port open` runs, as decision 5 says. The opening is done by the CLI
  over Incus, not by the Auth App. On a stopped Machine the claim is kept
  and the CLI prints the `sc port open` command to run later. `--port
  default` opens nothing.
- **NIC filtering is on the default profile's `eth0`.** It is applied to
  running Machines by the profile re-render. It was not prototyped live before
  step 1, as "What is not on `main`" asked; see the 2026-12-11 note.
