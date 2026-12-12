# Changes in PR #364: public names through the tenant sidecar

This file lists what PR #364 changes for people who use `sc`, for operators
who run `sc-adm`, and for Kitchen Boxes. The design is in
[ADR-0036](docs/adr/0036-public-names-by-default-internal-dns-deprecated.md),
[ADR-0037](docs/adr/0037-tenant-sidecar-ends-tls-and-routes-ports.md) and
[ADR-0038](docs/adr/0038-sc-connect-default-and-sc-host.md). The end-to-end checks are
Phase 35 in [`docs/e2e-sc2.md`](docs/e2e-sc2.md).

Nothing moves until you ask for it. A project keeps today's behaviour, TLS on
each Machine, until its owner runs `sc project routing <project> sidecar`. The
two exceptions are the Kitchen deploy, which moves its Launch Project, and the
Auth App cookie rename, which signs every web user out once.

## What you can do after this PR

- Reach any port of a Machine over HTTPS with a Let's Encrypt certificate,
  as `https://8123-web.<project domain>` or `https://web.<project domain>:8123`.
- Open and close ports per Machine. A port is closed until someone opens it.
- Give a second service on one Machine its own name, such as
  `admin-web.<project domain>`, that reaches its own port.
- Look up a Machine, a name or a URL with `sc host`, and get its address, its
  names and its open ports.
- Get a Project Domain without registering one, when the operator turns on
  Default Project Domains.
- Let an agent on a Machine open a port and print its URL with `sc-port`. The
  publish-port skill tells it how.

## New commands

| Command | What it does |
|---|---|
| `sc host <machine\|name\|url>` | Prints the Machine, its state, its address, how to connect, and each HTTPS name with the port it reaches. `--ip` prints only the address. `--ports` prints the open ports. Reads the resource cache, so it answers in about 200 ms. |
| `sc host add\|list\|remove` | The same as `sc hostname add\|list\|remove`. `host` used to be an alias of `sc hostname`; it is now its own command with these three subcommands. Write a Machine named `add`, `list`, `remove`, `rm` or `ls` as `project:name`. |
| `sc port open <machine> <port>...` | Opens ports on a Machine. The Machine must be running. Installs the forwarder first if it is missing. Fails on a Machine that cannot run the forwarder, such as a Dev Image Machine. |
| `sc port close <machine> <port>...` | Closes ports. |
| `sc port list <machine>` | Lists the open ports. |
| `sc port default <machine> [<port>\|default]` | Without a port, prints the Machine's default port. With a port, opens it and makes it the port the Machine's own name reaches. `default` goes back to 3000; on a Box whose router is gone, nothing listens there. The Machine must be running. Used to update Boxes created before this PR. |
| `sc project routing [project] [machine\|sidecar\|sidecar-only]` | Without a mode, prints the routing of the project and every name that is held back, with the reason. With a mode, moves the project. A move must pass through `sidecar`: `machine` to `sidecar-only`, and back, is refused. `--output json` includes `held`. |
| `sc-port open\|close\|list\|url` | Runs on the Machine, with no login. `sc-port url 8123` prints the port's HTTPS URL. Linked into `/usr/local/bin`, so it works in non-interactive shells too. |

## Changed commands and flags

| Command or flag | Change |
|---|---|
| `sc create --port <n>` | New. Sets the Machine's default port, the port its own name reaches. Default 3000. Kitchen Boxes use 3773. |
| `sc hostname add --port <n\|default>` | New. Sets the port the name reaches, and opens it. Without the flag, a name that already exists keeps its port. |
| `sc hostname add`, `sc create --alias` | A name whose first label looks like a port name (`<digits>-...`) is refused, because `8123-web` must always mean port 8123 of `web`. Machine names already start with a letter. |
| `sc ls --json` | In the listing of a project (`sc ls --json <project>`, which the Kitchen reads) each Machine has a `defaultPort` field, 3000 for a Machine without the key. The `<project>:<machine>` form and the current project's listing have the field only when the Machine has the key. |
| `sc-adm install`, `sc-adm deploy`, `sc-adm auth-app serve` | New flag `--default-project-domains`. Off by default. |
| `sc fix --only ssh-key` | Under `sidecar` and `sidecar-only` routing, the managed SSH block leaves out a Machine's public names, because they now point at the sidecar. `sc connect` is the documented way in. Under `machine` routing, the block is unchanged. The SSH Config File that `sc connect` writes (from `main`, on by default) has only the private address and needs no change. |

## Behaviour changes

### Routing modes

Each project has a routing mode, stored on the project.

- **`machine`** is today's behaviour and the default. Each name has its own
  DNS record pointing at its Machine. The Machine's Caddy ends TLS with the
  certificate the Auth App copies onto it.
- **`sidecar`** moves TLS to the tenant sidecar. DNS for the project domain is
  one wildcard record pointing at the sidecar. The sidecar's proxy,
  `sandcastle-admin sidecar route`, holds the certificates and forwards plain
  HTTP to the Machine's forwarder. The Machines keep their certificates, so
  the project can move back.
- **`sidecar-only`** is `sidecar` with the certificate keys deleted from the
  Machines. Moving back from here first returns the certificates.

Moves are make-before-break. A name moves to the sidecar only after the
sidecar has confirmed the new Route Table and the Machine's forwarder is
running. A name returns to its Machine only after its certificate is on the
Machine. A place keeps serving a name for 70 seconds (the 60-second DNS TTL
plus 10) after DNS stopped pointing at it, so clients with a cached answer do
not fail. `sc project routing` lists the names that are still waiting.

### The forwarder and open ports

Every Machine with Caddy gets `sandcastle-forwarder.service`, a second Caddy
on port 61080. It answers only the sidecar's address. It needs the
`X-Sandcastle-Machine` header to name this Machine (421 otherwise), and it
forwards to `127.0.0.1:<port>`, then `[::1]:<port>`, only when the port is in
`/etc/sandcastle/ports.d`. A closed port gets 404.

Only the default port is open on a new Machine. Services that listen only on
loopback, such as Vite, work without changes.

### Names and DNS

- **Port names.** `<port>-<machine>.<project domain>` reaches that port. The
  project certificate covers it, so no extra certificate is ordered.
- **URL ports.** `https://<machine>.<project domain>:<port>` reaches the same
  place. The sidecar accepts ports 1024 to 32767, except 9443. Browsers share
  cookies across all ports of one hostname, so port names stay the
  recommended form.
- **Flat aliases.** A Machine gets no `*.<machine>.<domain>` by default. Name
  a second service `<name>-<machine>`, claimed with `sc hostname add`.
- **No Machine addresses in DNS** under sidecar routing. Only HTTP and HTTPS
  follow a public name. `ssh web.<project domain>` and a database client
  pointed at a public name reach the sidecar, not the Machine. Use
  `sc connect`, `sc host --ip` or `ssh -L`.

### Default Project Domains

With `--default-project-domains`, a project without its own domain gets
`<project>.<tenant suffix>.<auth hostname>`. The Auth Hostname's zone must be
a registered Public DNS Zone. At most 10 default domains are claimed per
install per 7 days, counted from an append-only log, so deleting a project
does not free its slot. This keeps an install inside Let's Encrypt's limit of
50 new certificates per registered domain per week.

### Network filtering

Machine NICs now carry `security.ipv4_filtering` and `security.mac_filtering`,
set in the tenant's Machine profile. A Machine cannot take the sidecar's
address or another Machine's, so it cannot read the plain-HTTP leg. The
sidecar's NIC is not filtered, because it routes the tailnet.

A tenant made before this PR gets the filters when its profiles are
re-rendered: by `sc-adm update --all`, by `sc-adm tenant rerender <tenant>`,
or when one of its projects is set to `sidecar` or `sidecar-only` routing.
Incus applies them to running Machines without a restart.

All projects of a tenant share one bridge, and the filters limit what the
sending NIC may claim. So every `sc project routing <project> sidecar` or
`sidecar-only`, a repeat included, checks the `default` profile and the
Machines of every project of the tenant and re-renders each project whose
`default` profile has an unfiltered NIC. A tenant whose profiles are filtered
costs the reads only. A NIC that the re-render does not reach refuses the
request with `409`: the `default` profile of a project Sandcastle did not
render (the re-render skips it), or a NIC a Machine has outside its profile.
Such a NIC does not cause a re-render. The message names each NIC and the
`incus` command that filters it. If a project of the tenant is on the sidecar
already, the message says that it stays there and stays exposed until the NIC
is filtered. NICs on other networks are not checked.

The answer and the Auth App log name the re-rendered projects, also when the
request is then refused with `409` or fails with `502`
(`rendered_projects`).

**A request by one tenant member changes other projects of the tenant.** Any
member of the tenant can ask for sidecar routing of a project. The request
re-renders the `default` and `homeshare` profiles of every app project of the
tenant whose `default` profile NIC is unfiltered, not only of the project
named. A re-render replaces the profile, so changes made to it by hand are
lost.

**Turning the filters on can cut off running Machines.** Incus applies the
filters to running Machines at once. A Machine loses network traffic that
does not come from its own MAC address and its one DHCP address. That affects
a Machine that bridges nested VMs or containers onto `eth0`, uses extra IP
addresses, or changes its MAC address. Nested containers behind NAT keep
working.

### Auth App

- **Web users sign in once after the upgrade.** Session cookies are renamed
  with the `__Host-` prefix over HTTPS, because default project domains sit
  under the Auth Hostname. The old cookies are expired on the next request.
  CLI logins are not affected.
- **Cross-origin form posts are refused** with 403. This guards
  `/device` approval and the other state-changing forms.

### Internal DNS is deprecated

The tenant CoreDNS names (`<machine>.<project>.<suffix>`) and the Tenant CA
still work, unchanged. New features use public DNS and Let's Encrypt only.
SSH still uses the private name for its host-key alias; that has to move
before the private names can be removed.

### Tenant sidecar

The sidecar runs a new unit, `sandcastle-route.service`, next to CoreDNS,
Tailscale and the certificate signer. It binds port 443 and the URL-port
range only after its Route Table is loaded and all its certificates are read.
It runs with `NoNewPrivileges=yes`, set by the drop-in
`zzzz-sandcastle-route.conf` so it wins over the LXC drop-in.

## Kitchen Boxes

- New Boxes are created with `--port 3773`, so their own name reaches T3.
- `kitchen deploy --launch-domain <domain>` moves the Launch Project (`boxes`)
  to `sidecar` routing on every such deploy and prints that it did. Moving it
  back with `sc project routing boxes machine` lasts only until the next
  deploy with `--launch-domain`. A deploy without the flag leaves the routing
  as it is.
- Links to a Box's ports change from `<port>.<box>.<domain>` to
  `<port>-<box>.<domain>`. The old form fails under sidecar routing: it
  resolves to the sidecar through the project's wildcard record, and the
  sidecar has no certificate and no route for two labels.
- The Box router, the second Caddy on port 3000 that sent `<port>.<box>`
  names to their ports, is removed on Boxes whose default port is T3's port.
  Older Boxes keep it.

### Boxes created before this PR

An old Box has no default-port key, so Sandcastle treats its default port as
3000. Its router still listens on 3000 and sends the Box's own name to T3 on
3773. T3, its shells and pairing keep working in every state below. The full
trace is in [`images/box/README.md`](images/box/README.md), section "Boxes
created before sidecar routing".

| State | `https://<box>.<domain>` | `<port>.<box>.<domain>` (old links) | `<port>-<box>.<domain>` (new links) | Kitchen link |
|---|---|---|---|---|
| After the Auth App upgrade, project still on `machine` routing | T3, through the router | only if someone claimed `*.<box>.<domain>` | does not resolve | private address `http://<ip>:3773`; the Kitchen of `main`, until it is deployed again, still links `https://<box>.<domain>` |
| After `kitchen deploy` moved the project to `sidecar` | T3, through the sidecar and the router | only with the `*.<box>` claim | 404, because only 3000 is open | private address |
| After a re-Launch with the new `box.sh`, still no key | T3, the router stays | only with the `*.<box>` claim | works for 3773 and 8000 to 8999 | private address |
| After `sc port default <box> 3773` and a re-Launch | T3 directly, the router is gone | a claimed `*.<box>` now also reaches T3, not its port | works | `https://<box>.<domain>` |

The upgraded Auth App no longer writes a `*.<box>.<domain>` record for derived
Machine names, under any routing. Old dotted links over HTTPS already needed a
claimed `*.<box>.<domain>`, because the project certificate covers only one
label, and a claimed name keeps its own record and certificate.

To update an old Box in place:

1. Run `sc port default <box> 3773`. It opens 3773, stores the key, and then
   writes `/etc/sandcastle/default-port`, so the Box's name never routes to a
   closed port. The Box must be running. The key change starts an
   Auth App pass, so the tenant sidecar sends the Box's name to 3773, usually
   within seconds and at most a minute later. Check that
   `https://<box>.<domain>` answers before the next step.
2. Launch the Box again from the Kitchen. The Launch removes the router and
   opens ports 8000 to 8999.
3. Replace any `<port>.<box>.<domain>` links with `<port>-<box>.<domain>`.

Deleting the Box and launching a new one gives the same result.

## Upgrading an install

1. Update the operator binary and run `sc-adm update --all`. That updates the
   Auth App, the broker and every tenant sidecar, including the new
   `sandcastle-route.service`, and then re-renders the Machine profiles of
   every tenant. A plain `sc-adm update` leaves the sidecars and the profiles
   alone. To do those two parts by hand, run `sc-adm update --all-tenants`
   and then `sc-adm tenant rerender <tenant>` for each tenant.

   The re-render is what gives a tenant made before this PR the new Machine
   profile. Running Machines get the NIC filters at once and keep their
   addresses. Machines created from then on install the forwarder at create.
   Without it a new Machine in an old tenant has no forwarder and no
   `ports.d` until someone runs `sc port open` or moves its project.
2. Push the new platform payload to each tenant with
   `sc-adm tenant payload-sync <tenant>`, or let users run `sc update`.
   Existing Machines get the forwarder, `sc-port` and the publish-port skill
   from the payload. The forwarder is installed the first time the project
   moves to sidecar routing or someone runs `sc port open`.
3. Tell web users they will be signed out once.
4. Move projects one at a time with `sc project routing <project> sidecar`.
   The request first re-renders the `default` and `homeshare` profiles of
   every app project of the tenant whose `default` profile NIC is still
   unfiltered, so a tenant that step 1 missed gets the NIC filters before the
   plain-HTTP leg exists. Any member of the tenant can send this request, and
   it reaches projects other than the one named. Before the first request for
   a tenant, check its running Machines: the filters cut off a Machine that
   bridges nested VMs or containers onto `eth0`, uses extra IP addresses, or
   changes its MAC address. If the re-render fails, the request is refused
   with `502`. If a NIC stays unfiltered, it is refused with `409` and names
   the NIC and the command to filter it. Both answers name the projects that
   were re-rendered before the refusal. Run the same command again
   afterwards: it is also the repair for a project that is on `sidecar`
   already, which stays on `sidecar` and exposed until then.
   Check `sc project routing <project>` until no names are held, then test the
   project's URLs. Move back with `sc project routing <project> machine`.
5. Only after a project has worked under `sidecar` for a while, move it to
   `sidecar-only` to delete the keys from its Machines.

## Known gaps

- `sc tailscale up` and `sc tailscale status` target the Incus project name
  instead of the sidecar instance. This is older than this PR; see
  [issue #370](https://github.com/moyn-dev/sandcastle-incus/issues/370).
- Nothing re-renders a tenant's profiles on its own after a plain
  `sc-adm update`. A tenant with no project on `sidecar` keeps unfiltered
  NICs until the operator runs the re-render of upgrade step 1.
- The filters are checked when a routing request arrives and not afterwards.
  One unfiltered NIC on the tenant bridge, in any project, can pose as the
  sidecar or as a Machine of every sidecar-routed project of that tenant. A
  NIC that loses its filters later, or a project with a hand-built profile
  added later, is not noticed until the next `sc project routing <project>
  sidecar`. A refused request does not move a project that is on `sidecar`
  already back to `machine`.
- Network filtering on Machines that were already running at upgrade time was
  checked live on three Boxes: the filters appear on the NIC and the address
  stays. On one of them a spoofed address got no answer. It was not checked
  on VMs.
- The round trip through `sidecar-only` back to `machine` is checked by unit
  tests and one credentialed E2E run, not under load.
