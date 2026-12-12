# ADR-0038: `sc connect` is the way into a Machine, and `sc host` says where a Machine is

Date: 2026-12-11. Status: accepted, implemented on the branch
`adr/public-names-sidecar-ingress` (see Implementation notes). Decided by Thies.
**Builds on** ADR-0036 and ADR-0037.

## Context

ADR-0037 points every public name at the tenant sidecar. HTTP and HTTPS
follow the name through the sidecar. SSH does not, because it carries no
hostname the sidecar could route by. `ssh testbox.<domain>` reaches the
sidecar, not the Machine.

`sc connect` does not depend on DNS. It finds the Machine through
Sandcastle and dials its address. Its fast path reads the Auth App's
resource cache (ADR-0023) with one request (`internal/cli/connect_cache.go`).

`sc fix --only ssh-key` writes a managed block per Machine into
`~/.ssh/config` (`internal/cli/fix_ssh_config.go`). The block lists the
Machine's names and its address, and it relies on DNS to resolve the names.
After ADR-0037, its public names resolve to the sidecar.

## Decision

1. **`sc connect` is the documented way into a Machine.** It needs no local
   setup and no DNS. Plain `ssh <name>` is not supported for public names.

2. **`sc host` prints where a Machine is and how to reach it.**
   `sc host <name>` accepts:
   - a Machine reference (`testbox`, `default:testbox`);
   - any public name of the Machine (`admin-testbox.<domain>`,
     `8123-testbox.<domain>`);
   - a URL.

   It prints the Machine, its state, its address, the `sc connect` command,
   the equivalent `ssh` user, key and host-key alias, and each HTTPS name
   with the port it reaches. `--ip` prints only the address. `--json` prints
   everything. It reads the resource cache and falls back to the live
   lookup only when the cache is not ready. It never starts a Machine and
   never changes anything. Open ports live on the Machine (ADR-0037), so
   `sc host` lists them only with `--ports`, which reads them from the
   Machine and is slower.

   ```
   $ sc host admin-testbox.default.thies.gutemine.moyn.dev
   machine  default:testbox (running)
   address  10.131.0.17
   connect  sc connect default:testbox
   ssh      ssh -i ~/.ssh/sandcastle thies@10.131.0.17 (HostKeyAlias testbox.default.thies)
   https    https://admin-testbox.default.thies.gutemine.moyn.dev -> port 9000
            https://testbox.default.thies.gutemine.moyn.dev -> port 3000
   ```

   The address, key path and alias in this sample are illustrations.

3. **The SSH config mapping is deferred.** Whether plain `ssh <name>` gets a
   mapping is decided later. Until then, the managed block lists only the
   Machine Private Hostname and the address, not public names. The block
   then keeps working after ADR-0037, because neither of those resolves
   through public DNS. This change ships before ADR-0037 flips any Project
   (its step 4).

## What is not on `main`

- `sc host`, including name parsing for public names, port names and URLs.
  The cache endpoint and the cache-first lookup exist.
- The managed block without public names.

On 2026-12-11, a cache-backed `sc ls` against `gutemine.moyn.dev` took 184,
221 and 255 ms in three runs, against 13 ms for `sc version`. The Project
had no Machines. A lookup with Machines has not been timed.

## Consequences

- **Scripts and tools that use a public name for SSH break** when ADR-0037
  ships. They use `sc connect`, or `sc host --ip` to get the address.
- **Editor remote tools** that read `~/.ssh/config` use the Machine Private
  Hostname until the mapping is decided.
- **`sc host` depends on the Auth App** for its fast path. When the Auth App
  is down, it falls back to the live lookup, which takes seconds.

## Not decided here

The SSH config mapping. Since decided on `main` (PRs #367 and #368): `sc connect`
writes one entry per Machine to the SSH Config File, with a `HostName` line
holding the private address and no public names, on by default. That is the
first candidate below, and it keeps working under sidecar routing because it
names no public hostname. The two candidates were:

- **A `HostName` line per Machine**, reconciled by `sc fix` and
  `sc connect`. It needs `sc` only when it reconciles, but the address can
  go stale between reconciles.
- **One block per Project Domain with `ProxyCommand sc host --pipe %h %p`**,
  where `--pipe` connects to the Machine and relays the SSH stream. It never
  goes stale and covers new Machines and aliases without a reconcile, but
  every `ssh` needs `sc` and one lookup, about 200 ms when the cache is warm.

## Rejected alternatives

- **A per-Machine A record for SSH.** Plain `ssh <name>` works without
  local setup, but every Machine address is back in public DNS, and aliases
  and port names still do not reach SSH.

## Implementation notes

- **`sc host` is its own command.** `sc hostname` lost its alias `host`. The
  hostname verbs are also registered under `sc host`, so `sc host add|list|remove`
  keeps working. A Machine named `add`, `list`, `ls`, `remove` or `rm` is
  written as `project:name`.
- **Every name shows the default port.** The resource cache carries the
  Machine's default port but not a claim's port, so `sc host` prints the
  default port for every name, also for an alias claimed with `--port`.
- **The SSH block drops public names only under sidecar routing.** For a
  Project on `machine` routing, or when the routing cannot be read, the
  managed block keeps them (decision 3 asked to drop them everywhere).
