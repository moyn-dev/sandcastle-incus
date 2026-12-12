# ADR-0036: Every Machine gets a public name; the internal DNS is deprecated

Date: 2026-12-11. Status: accepted, implemented on the branch
`adr/public-names-sidecar-ingress` (see Implementation notes). Decided by Thies.
**Amends** ADR-0011 (Tenant CA leaves for machine HTTPS), ADR-0027 and
ADR-0028 decision 3 ("CoreDNS and the Tenant CA are not legacy").
ADR-0037 builds on this ADR and decides where TLS ends.

## Context

A Machine has two kinds of names today.

- The **Machine Private Hostname** `<machine>.<project>.<Tenant DNS Suffix>`,
  for example `testbox.default.thies`. The tenant sidecar's CoreDNS answers
  it, and the Machine serves it with a leaf signed by the Tenant CA. Before a
  browser accepts it, a client needs a resolver entry for the suffix
  (`internal/localdns`) and the Tenant CA in its trust store (`sc trust`,
  `internal/localtrust`).
- **Machine Public Hostnames** under a Public DNS Zone (ADR-0027,
  ADR-0028). Cloudflare answers them, and the Machine serves them with a
  Let's Encrypt certificate that the Auth App orders through DNS-01. A client
  needs no local step.

The documents disagree about the private stack.
`docs/spec/public-dns-zones.md` calls it legacy. ADR-0028 decision 3 says it
is not. Code written since then builds only on public names: Project
Certificates, the Kitchen's Box hostnames and Machine Tunnels.

A Machine gets a public name only when its Project has a Project Domain. On
the install `gutemine.moyn.dev` on 2026-12-11, the Kitchen's Boxes live in
the Shared Tenant `moyn`, Project `boxes`, with names such as
`thieso2-7os-home.boxes.gutemine.moyn.dev` (`sc ls --json`,
`publicHostnames`). That Project claimed the Project Domain
`boxes.gutemine.moyn.dev`, most likely through `sc-adm kitchen deploy
--launch-domain`. A Project without a Project Domain has no public name on
`main` at `ac41f0f9`: `sc create testbox --dry-run` in the `default` Project
of the Tenant `thies` prints only `DNS: testbox.default.thies (also:
testbox.thies)`.

Today a derived name `<machine>.<Project Domain>` also gets a wildcard DNS
record `*.<machine>.<Project Domain>`. The Project Certificate covers
`*.<Project Domain>`, which is one label, so it does not cover
`<anything>.<machine>.<Project Domain>`. A name below a Machine needs its own
certificate (`docs/spec/project-certificates.md`).

## Decision

1. **Public DNS and Let's Encrypt are the naming path.** New features use
   Public DNS Zones, Project Domains, Project Certificates and Machine
   Certificates. They do not use the sidecar CoreDNS, the Tenant DNS Suffix
   as a DNS zone, or the Tenant CA.

2. **The internal DNS stack is deprecated.** This covers the Machine Private
   Hostname, the Default Project Short Hostname, the sidecar CoreDNS zone,
   the Tenant CA and its leaf signer (`tlssign`), the client resolver setup
   (`localdns`) and the client trust install (`localtrust`, `sc trust`).
   Deprecated means that it keeps working and gets fixes, but no new
   features.

3. **Every Project has a Default Project Domain.** A Project without an
   explicit Project Domain uses `<project>.<Tenant DNS Suffix>.<Auth
   Hostname>`. The Tenant DNS Suffix is unique per install (ADR-0020), so two
   tenants' Projects named `default` never collide. A Machine gets
   `<machine>.<Default Project Domain>`.

4. **An explicit Project Domain replaces the default.**
   `sc project set-domain` gives `<machine>.<Project Domain>`, as it does
   today. `sc project unset-domain` returns the Project to its Default
   Project Domain.

5. **Names under a Machine are flat, and a Machine has no wildcard by
   default.** A name for something on a Machine is one label,
   `<name>-<machine>.<domain>`, for example `admin-testbox.<domain>`. It is
   never `<name>.<machine>.<domain>`. Every such name is one label below the
   Project Domain, so the Project Certificate covers it. These names are the
   aliases that exist today (`sc create --alias`, `sc hostname add`), claimed
   explicitly, first come. A Machine no longer gets `*.<machine>.<domain>`.
   A Machine that needs it asks for it with
   `sc hostname add '*.<machine>.<domain>'`, which orders its own
   certificate. Dropping the default wildcard removes existing behaviour.
   Thies authorised that on 2026-12-11.

## Samples

The install is `gutemine.moyn.dev`, the Tenant DNS Suffix is `thies`, and
the registered Public DNS Zone is `moyn.dev`. `example.dev` stands for any
domain a Project claims.

| Command | Name | Certificate |
| --- | --- | --- |
| `sc c testbox` | `testbox.default.thies.gutemine.moyn.dev` | Project Certificate of `default.thies.gutemine.moyn.dev` |
| `sc c testbox --alias admin-testbox` | `admin-testbox.default.thies.gutemine.moyn.dev` | same |
| `sc c testbox` | no `*.testbox.default.thies.gutemine.moyn.dev` | none |
| `sc c api:worker` | `worker.api.thies.gutemine.moyn.dev` | Project Certificate of `api.thies.gutemine.moyn.dev` |
| `sc project set-domain default boxes.example.dev`, then `sc c testbox` | `testbox.boxes.example.dev` | Project Certificate of `boxes.example.dev` |
| `sc hostname add default:testbox admin-testbox.boxes.example.dev` | `admin-testbox.boxes.example.dev` | same |
| `sc hostname add default:testbox '*.testbox.boxes.example.dev'` | `*.testbox.boxes.example.dev` | its own wildcard certificate |
| `sc hostname add default:testbox web.example.dev` | `web.example.dev` | its own certificate |
| `sc project unset-domain default` | back to `testbox.default.thies.gutemine.moyn.dev` | Project Certificate of the default domain |

In a Shared Tenant the suffix is the shared tenant's own. A Machine `kitchen`
in the Project `boxes` of a tenant with the suffix `team` is
`kitchen.boxes.team.gutemine.moyn.dev`.

## What is not on `main`

Decisions 1 and 2 change how new work is designed and need no code.
Decision 3 needs the following:

- A Public DNS Zone that covers the Auth Hostname. On `gutemine.moyn.dev`
  that is `moyn.dev`. Whether it is registered there has not been checked.
- Deriving the Default Project Domain and claiming it like an explicit one.
- One Project Certificate per default domain, released when the Project
  sets its own domain.

Decision 5 needs the Auth App to stop writing `*.<machine>.<domain>` for
derived names (`desiredZoneRecords` in `internal/authapp/zone_reconcile.go`).

Decision 3 also needs the Auth App's cookies to carry the `__Host-` prefix
(`sandcastle_session` in `internal/authapp/app.go`, `sc_login_next` in
`internal/authapp/login.go`). Default Project Domains sit under the Auth
Hostname, so without the prefix any service on a Machine could set a
`Domain=<Auth Hostname>` cookie that the Auth App reads.

## Consequences

- **One certificate per Project, none per Machine.** The Default Project
  Domain `default.thies.gutemine.moyn.dev` gets one Project Certificate with
  the names `default.thies.gutemine.moyn.dev` and
  `*.default.thies.gutemine.moyn.dev`. It covers `testbox.…` and
  `admin-testbox.…` alike.
- **The certificate budget is per Project.** Let's Encrypt allows 50 new
  certificates per registered domain per week (ADR-0027). Every install
  under `moyn.dev` shares that budget, and every new Project spends one.
- **Tenant and Project names become public.** Each certificate is logged in
  Certificate Transparency. Machine names and aliases are not, because the
  wildcard covers them.
- **Flat names can be ambiguous.** Machine names may contain hyphens, so
  `admin-testbox` can be a Machine or an alias of `testbox`. The
  install-wide reservation settles it: a name is either a Machine's derived
  name or a claimed alias, never both, first come. Nothing is inferred from
  the hyphen.
- **Existing subdomains under a Machine stop working.** The Auth App writes
  `*.<machine>.<domain>` today, and the Kitchen's Box router reads
  `<port>.<box>.<domain>`. An app that relies on a subdomain under a Machine
  moves to an alias or requests the wildcard explicitly. ADR-0037 replaces
  the Box router.
- **Machines share a cookie scope with the Auth App.** Every default name
  sits under the Auth Hostname. The `__Host-` prefix above keeps the Auth
  App's own cookies out of reach. Two Projects of a tenant can still set
  cookies for `<suffix>.<Auth Hostname>`.
- **Default names are deep.** `testbox.default.thies.gutemine.moyn.dev` is
  four labels below `moyn.dev`. Cloudflare's default edge certificate covers
  one label below the zone, so a Machine Tunnel cannot publish a default
  name to the Internet. A Project that needs that sets a Project Domain one
  label below the zone.
- **`CONTEXT.md` marks the private stack as deprecated** and adds Default
  Project Domain.

## Not decided here

- When the private stack is removed, and how existing Machines move off it.
  The host key is pinned under the Machine Private Hostname (`HostKeyAlias`,
  ADR-0020, ADR-0028), so removal needs a stable replacement first.

## Rejected alternatives

- **Keep both stacks as equals** (ADR-0028 decision 3). Every feature needs
  a private and a public variant, and the private one needs two client steps
  that the public one does not.
- **A default domain without the tenant label**, such as
  `<project>.<Auth Hostname>`. It is shorter, but two tenants' `default`
  Projects collide.
- **One certificate per Machine** (the original ADR-0027 shape, `<machine>`
  plus `*.<machine>`). It covers names below a Machine, but it costs one
  order per Machine against the weekly budget and logs every Machine name in
  Certificate Transparency.

## Implementation notes

- **Default Project Domains are off by default.** Decision 3 is an
  install-level setting, `auth-app serve --default-project-domains` (also on
  `sc-adm install` and `sc-adm auth-app deploy`). When on, new Projects claim
  the default, existing Projects are backfilled, and `unset-domain` returns to
  it. When off, behaviour is unchanged. The reason is the certificate budget:
  one Let's Encrypt order per Project against 50 per week shared under
  `moyn.dev`. The install makes at most 10 new default claims in any 7 days.
  The count comes from an append-only log of default claims, so deleting a
  Project does not free its slot.
- **Explicit outside names keep `*.name`.** Decision 5 drops the wildcard of
  the derived name only. An explicit name outside a Project Domain keeps its
  wildcard record and subtree reservation.
- **Cookies.** The Auth App uses the `__Host-` names whenever it is served
  over HTTPS. Over plain HTTP (`--ingress none` without TLS at the edge) it
  keeps the old names, because a browser drops a `Secure` cookie there.
  Over HTTPS it expires an old unprefixed cookie the browser still sends, so
  each web user signs in once after the upgrade.
- **Alias labels.** An explicit name whose first label starts with digits and
  a dash is refused, because ADR-0037 reads it as a port name. Every label is
  at most 63 characters.
- **Cross-origin POSTs.** A Machine under a Default Project Domain is
  same-site with the Auth App, so `SameSite=Lax` does not keep its pages from
  posting with the session cookie. The Auth App refuses an unsafe request
  that carries a session cookie and whose `Sec-Fetch-Site` or `Origin` header
  names another origin. Token requests carry no cookie and are not affected.
