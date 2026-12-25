---
name: sandcastle
description: Drive Sandcastle from the shell with the `sc` and `sc-adm` CLIs. Use when creating, connecting to, listing, starting/stopping, or deleting Sandcastle machines; managing projects, open ports and sidecar routing (`sc port`, in-machine `sc-port`, `sc host`, `sc project routing`), Machine Tunnels (public publishing; legacy public routes are deprecated), base images, tenant DNS, trust, or SSH host keys; running `sc login` or enrolling a remote; operating an install with `sc-adm` (install, tenant/user provisioning, image aliases, fleet updates); or diagnosing a Sandcastle machine that will not connect, resolve, or serve a route.
---

# Sandcastle from the shell

Sandcastle provisions Incus containers and VMs, scoped by tenant and project,
reached over the tenant's own tailnet. `sc` is the tenant CLI; `sc-adm` is the
operator CLI. Both are the same binary, dispatching on `argv[0]`.

## Orient before you act

Install or refresh this skill with `sc skill install` (it ships inside the `sc`
binary; `sc skill status` shows whether your copy is current).

Every reference you type resolves against three ambient settings. Run this
first, every session, before any command that names a machine:

```bash
sc info          # tenant, project, remote (install), auth hostname, project list
sc remote list   # every enrolled install; * marks the active one
sc ls -a         # every machine in every project of the active install
```

Every level listing (`sc ls`, `sc project list`, `sc remote list`, `sc tenant
list`) prints the Sandcastle Path of what it lists first (the project, the
tenant, `/`, the remote), then names only; `-l` gives the table. Parse
`--json`, not the text.

`sc info --json` and `sc ls --json` give the same facts parseably. Every
machine in `sc ls --json` carries `state` (`running`/`stopped`) and
`privateIP` by name, in both shapes: `machines[]` from the project listing
(`sc ls --json`, `sc ls --json 'proj:*'`), where `privateIP` is `""` without
an address, and `listings[].entries[]` from a path listing (`sc ls --json .`),
where it is absent and `fields` holds the columns. Both shapes carry
`publicHostnames` for a machine with public names. Read the names, not
`fields[2]`/`fields[3]`. Read the
result rather than assuming: an install's project prefix, DNS suffix, and remote
name are all operator-chosen and differ per deployment.

`sc stats [--project <name>] --json` gives each machine's CPU, memory, disk
and network I/O and process count: `[{name, state, cpuUsageNs,
cpuAllowanceNs, memoryUsageBytes, memoryPeakBytes, memoryLimitBytes,
diskReadBytes, diskWriteBytes, networkRxBytes, networkTxBytes, processes}]`,
sorted by name. The numbers are present only for a running machine, never
zeroed for a stopped one; the disk keys are also absent when Incus's metrics
cannot be read. The CPU, disk and network counters are cumulative since the
machine started, so take a rate from two readings.

Switch context with `sc remote switch <name>` (install), `sc tenant switch
<name>` (`sc t sw`), `sc project switch <name>`. Every switch writes the nearest
`.sandcastle.yml` (remote, project AND tenant), searching the current directory
then parents; with none, they create it in the current directory. `sc tenant
list` marks the active tenant with `*` and shows the Role (`owner` for your
Personal Tenant, `member` for a Shared Tenant). Messages name machines by their
Sandcastle Path `/install/tenant/project/machine`, which pastes back into any command.
Switches report the path written; `sc remote list` and `sc project list` report
the file read. Global defaults are fallback only, and raw Incus defaults remain
unchanged. `SANDCASTLE_REMOTE` / `SANDCASTLE_PROJECT` override local selection
for one invocation; credentials stay in the global enrollment store.

**Path navigation.** The same four levels form a tree you can walk with a
second, slash grammar — a **Sandcastle Path** `/install/tenant/project/machine`
(the install is the first label of its Auth Hostname; the remote is resolved),
absolute or relative to the **Current Position** (what `sc pwd` prints; the
nearest `.sandcastle.yml`). It is additive: the colon grammar and the switch
commands are unchanged, and any command that takes a machine also takes a path.

```bash
sc pwd                      # /obelix/acme/web  (install / tenant / project)
sc cd backend               # sibling project (from a project, a bare name is ../name)
sc cd ..                    # up to the tenant: sc ls now lists projects
sc cd /obelix/acme/web      # absolute; sc cd -  goes back; sc cd  goes home (global config)
sc ls ../*dev               # every sibling project matching *dev, each block headed by its path
sc ls -d ../*dev            # just their names;  -l a table per level;  -R recurse
sc ls /                     # installs; sc ls /obelix  every tenant its Auth App lists
sc ls -d '../**'            # ** matches across levels: every project and machine of the tenant
sc stop '/**/dev'           # in a machine reference ** is as many * as reach a machine (= '*:*:dev')
sc c ../api/dev             # any machine command takes a path
sc mkdir ../api             # create a project;  sc mkdir -p ../api/dev  project then machine
sc rm ../api                # delete an (empty) project;  sc rm -r ../api  its machines first (one prompt);  -f = no prompt
sc completion zsh           # tab completion of paths (bash, zsh, fish, powershell)
```

Above a project, creating commands refuse a bare name (`not in a project`);
reading and acting ones look the name up across the tenant. A machine is a
leaf: `sc cd` into one is an error, `sc connect` enters it. `cd` validates
like a shell (`--local-only` skips the lookups) and never enrolls a remote.

## The model

```
Tenant                          the ownership / identity / DNS / tailnet boundary
 └── Project                    an Incus project; owns shared /home + /workspace volumes
      └── Machine               a container (CT) or VM; native Incus instance name
```

A tenant is either a **Personal Tenant** (one per user, created by `sc login`)
or a **Shared Tenant** (admin-created with `sc-adm tenant create --member …`;
its members switch to it with `sc tenant switch`, every member's SSH key is on
its machines, and every `sc` command then acts on it). Machines log in as the
tenant's unix user, which defaults to the tenant name; the shell prompt on a
machine is `user@<fqdn>:` (just `<fqdn>:` for the tenant user).

- **Every sandcastle is part of a tailnet by default — that is the main
  operation mode, not an add-on.** Tenant creation brings the tenant's sidecar
  onto the Tenant Tailnet (via auth key, or the printed `login.tailscale.com`
  URL), the Incus remote lives at the sidecar's tailnet IP, and every access
  path — `sc` commands, SSH, tenant DNS — rides the tailnet. There is no
  non-tailnet path; `sc login` refuses a client that is not itself a tailnet
  node.
- A **machine reference** is `[[remote:]project:]machine`. Omitted parts fall
  back to the active install and project.
- Every machine has exactly one **Machine Private Hostname**
  `<machine>.<project>.<suffix>` (tenant CoreDNS, Tenant CA leaf — always
  there, always served) and additionally a **set of Machine Public Hostnames**,
  possibly empty (ADR-0028): the derived `<machine>.<domain>` when its project
  holds a **Project Domain** (`sc project create zp --domain baum.hase.de`,
  under a Public DNS Zone the admin registered), plus any **explicit** name
  under a registered zone (`sc create zp:web --hostname web12.tc42.uk`,
  `sc hostname add|remove|list`; apex-level names allowed). Each public name
  has its own A records, Let's Encrypt certificate and Caddy site block; read
  the set with `sc hostname list` or `sc ls --json` (`publicHostnames`) — see
  `reference/operations.md`. Machines in the tenant's **default project only**
  also answer to the short `<machine>.<suffix>`. The private names and the
  Tenant CA are deprecated (ADR-0036): they work, but build on public names.
- A Project's **routing** (`sc project routing`) decides where TLS ends:
  `machine` (each machine's Caddy, proxies to port 3000), `sidecar` or
  `sidecar-only` (the tenant sidecar ends TLS and routes by name and port to
  an **open port** on the machine). A new Project Domain claim starts on
  `sidecar-only` unless the install names another default; `set-domain` and
  `project create --domain` print the routing, and a `note:` when the claim
  fell back to `machine`. Older claims keep theirs. See "Publish a port" below.
- The same machine name may exist in several projects. A bare name that matches
  more than one is ambiguous — qualify it as `project:machine`.
- Machines are **not** tailnet nodes. They sit on the tenant's private bridge and
  are reached over the sidecar's advertised subnet route, so the client must be
  on the tenant's tailnet with `--accept-routes`.

## Everyday operations

```bash
sc ls                       # the project's path, then its machine names
sc ls -a                    # …across every project (project/machine lines)
sc ls -l -a                 # the table: PROJECT MACHINE TYPE FQDN … CREATED RENDERED STATE (RENDERED = release whose profile the machine booted with)
sc create dev               # create a container in the active project
sc create dev --vm          # …a VM instead
sc create web --image mybase --home-share
sc create build --scratch-size 300GiB      # every machine gets its own /scratch (/tmp, /var/tmp, caches; not backed up); --no-scratch opts out
sc create box --nesting --kvm --vsock       # container that runs containers/VMs inside: security.nesting, /dev/kvm, optional vsock devices; set at creation, no restart
                                            # --kvm needs /dev/kvm on the host; without it the create fails and removes what it made
sc create zp:web --hostname web12.tc42.uk   # …with an explicit public hostname (repeatable; --fqdn alias)
sc hostname add zp:web api.tc42.uk          # claim another public name later; list / remove likewise
sc c dev                    # interactive shell as the login user
sc c dev -- uptime          # run one command, non-interactive
sc c -q dev -- uptime       # …with sc's own "created/started/waiting" lines on stderr: stdout is only the command's
sc c backend:api -- uptime  # …in another project
sc config set ssh-config off # opt out: by default sc c writes ~/.config/sandcastle/ssh_config (+ one Include line atop ~/.ssh/config), so `ssh dev.<project>` / scp / rsync work
sc ssh-config dev           # print the Machine's ssh Host entry; --write stores it (and the Include in ~/.ssh/config)
sc start dev / sc stop dev / sc restart dev      # aliases: up / down / reboot
sc delete dev --yes                              # alias: del / rm
sc shared-volumes dev --json  # which storage volumes it mounts (read-only; lists scratch too)
sc fix dev                  # backfill maintenance fixups over SSH (idempotent)
sc fix dev --only authorized-keys --check   # does this machine's sshd read the Tenant Authorized Keys from /.sc/keys? (one state + repair)
sc p set-image work images:ubuntu/26.04/cloud          # project default image for sc create (unset-image clears); a NEW project gets one at creation: --image, else the tenant's default project's, else the install default (ubuntu 26.04 cloud)
sc p rerender work          # re-render the project's cloud-init profile after a release; NEW machines get it
sc c dev -- install-agentic.sh                   # on the machine: mise + herdr, claude, codex for the login user
```

Short aliases: `new` create, `c` connect, `ls` list, `del`/`rm` delete, `up`
start, `down` stop, `reboot` restart, `st` status, `upd` update, `t` tenant,
`p`/`proj` project, `rem` remote, `img` image, `sw` switch. `sc host` is its own
command (below), not an alias of `sc hostname`.

`sc create` is idempotent about nothing — it fails if the machine exists.
Lifecycle verbs (`start`/`stop`/`restart`/`delete`) never create.

**Globs.** Every part of a reference accepts shell wildcards, so one invocation
acts on a set. Quote them so the shell does not expand them first:

```bash
sc ls 'gbrain:*'        # every machine in project gbrain
sc ls -a '*:web-*'      # web-* machines of every project
sc ls -a '*:*:dev'      # the dev machine of every project of every install
sc stop 'lc*'           # acts on each match, one report line per machine
```

A bare machine name means the **current project's** machine when it exists
there (`sc del dev` in project newbuild2 is `newbuild2:dev`); only when the
current project has no such machine is the name looked up across projects.
To act across projects on purpose, glob: `sc del '*:dev'`.

Globbing the install part requires all three parts spelled out. A glob that
matches nothing is an **error**, never a silent no-op — except a project glob in
`sc ls`, which lists nothing and exits 0. A glob never creates a machine.

## Publish a port, and find a machine

```bash
sc host web                     # state, address, sc connect / ssh commands, HTTPS names and ports
sc host 8123-web.<domain>       # also any public name, a port name or a URL; --ip for the address only
sc host --ports web             # plus the open ports, read from the machine
sc port open web 8123           # open a port from the laptop (machine running); close / list likewise
sc create web --port 8080       # the machine's default port: where its derived name goes under sidecar routing (default 3000)
sc port default web 8080        # change it on an existing machine (running): opens 8080, then sets the key; no port prints it; `default` resets to 3000
sc hostname add web admin-web.<domain> --port 9000   # a name's port, opened on the machine (stopped: prints the sc port open to run later); --port default resets it and opens nothing
sc project routing web          # print the routing; `... web sidecar`, then `... web sidecar-only`; `... web machine` rolls back
```

On the machine, without credentials (the `publish-port` agent skill at
`/.sc/platform/share/skills/publish-port/SKILL.md` says the same):

```bash
sc-port open 8123               # open 8123  https://8123-web.<domain>
sc-port url 8123                # the URL; warns when the port is closed
sc-port list / sc-port close 8123
```

Under sidecar routing: `https://<machine>.<domain>` goes to the default port,
an alias to its claimed port, the **port name** `https://<port>-<machine>.<domain>`
and the **URL port** `https://<machine>.<domain>:<port>` (1024 to 32767) to that
port. A closed port answers 404 with `X-Sandcastle: port-closed`; a stale route
answers 421; an unknown name 404 from the sidecar. The service must allow its
host name (Vite `allowedHosts`, Rails `config.hosts`, Django `ALLOWED_HOSTS`),
trust `X-Forwarded-Proto`, and set host-only cookies. URLs work only on the
tenant's tailnet and have no login in front. SSH never follows a public name:
use `sc connect` or `sc host --ip`. A machine named `add`, `list`, `ls`,
`remove` or `rm` is `sc host project:add`. `sidecar-only` only after `sidecar`;
a tenant with legacy sidecar tailnet publications cannot leave `machine`.

## Deprecations (do not recommend these)

- **`--dns-suffix`** on `sc login` / `sc-adm tenant create`: leave it out. The
  private suffix defaults to the tenant name and is only the machine's private
  identity; public, resolvable names come from **Project Domains** under a
  **Public DNS Zone** (`sc project create <p> --domain <sub.zone>`,
  `sc hostname add`), with Let's Encrypt certificates.
- **`sc dns setup` / `sc trust install`** (local resolver for the private
  suffix, trusting the tenant CA): legacy of the private-DNS era. Reach
  machines by their public names or IP; `sc tenant switch` no longer hints
  them. `sc trust` / `sc dns` still exist for old private-only setups.
- **`zsh` on machines**: the default profile installs `openssh-server` only
  and the login shell is bash (the Dev Image keeps its own zsh setup). A
  project keeps the profile it was created with until it is re-rendered:
  `sc project rerender <name>` (or `sc-adm tenant rerender <tenant>`) applies
  the current cloud-init to NEW machines. A change of the profile's devices
  (the NIC filters of sidecar routing) reaches running machines at once.
  After a release the operator re-renders every tenant with
  `sc-adm update --all`. `sc project routing <p> sidecar` (or `sidecar-only`,
  also when repeated) can be run by any tenant member and re-renders the
  `default` and `homeshare` profiles of every project of the tenant whose
  `default` profile NIC is unfiltered, not only of `<p>`. The filters reach
  running machines at once and cut off a machine that bridges nested VMs or
  containers onto `eth0`, uses extra IPs, or changes its MAC. The command is
  refused with the `incus` command to run when a hand-built profile or a
  machine's own NIC stays unfiltered. Such a NIC causes no re-render, and
  the refusal names the projects re-rendered before it and says when a
  project stays on the sidecar and exposed.
- **Login user `dev`**: new tenants log in as the tenant name;
  `--unix-user` overrides. Existing tenants keep their stored user.
- **`sc update` twice after a CLI upgrade**: no longer needed; one run
  finishes every stage.
- **Non-cloud `images:` refs** (`images:ubuntu/26.04`): refused. Machines are
  configured by cloud-init, so always use the `/cloud` variant.

## Rules that bite

**`sc connect` creates the machine when it does not exist — after asking.**
`Machine /obelix/thieso2/default/dev does not exist. Create it? [y/N]`; anything but
`y`/`yes` cancels. Non-interactively (which is how you run it) there is nobody
to ask, so the create is an **error** unless you pass `--yes` — `sc c --yes dev`
is the deliberate "create it" form. Confirm the name with `sc ls` first, or
reach for a lifecycle verb, which refuses an unknown name. `sc fix` still
creates silently.

**`sc connect <target>` launches a Kitchen Box first.** An argument that is a
URL, holds a `/` or `#`, or is a bare number is a Launch Target, never a
machine: `sc c acme/web#12`, `sc c https://github.com/acme/web/issues/12`, or
`sc c 12` inside a clone. sc asks the install's Kitchen for the Box, launches
it when it is missing (progress on stderr), then connects. The first run, and
each launch of a new Box, prints an approval link and code and waits for the
person to approve in the browser; you cannot approve it yourself, so tell the
person. A non-member of the Kitchen's Shared Tenant gets a message pointing
at the web. While a launch is followed, a Kitchen that fails a request (no
answer, or a `5xx`) does not end the command: sc prints `The Kitchen failed a
request (…). Asking again for up to 2m0s.` and keeps asking; only after about
2 minutes of failures in a row does it exit 1 with `the Kitchen kept failing`,
and then the launch may still be running, so run the same command again to
follow it. `sc kitchen sign-out` revokes the Kitchen token. Machine names
(start with a letter, no `/` or `#`) behave exactly as before.

**Destructive commands need `--yes` without a TTY.** `sc delete`, `sc project
delete`, `sc route delete` (deprecated), `sc ssh-key purge` prompt interactively; with no
terminal the missing confirmation is an error, not a default-no. Pass `--yes`
deliberately.

**`sc c <m> -- …` quoting.** Several arguments are shell-quoted individually and
joined, so `sc c dev -- sh -c 'echo hi'` works. A *single* argument passes
through raw as a shell snippet, so `sc c dev -- 'ls -l /tmp'` is also correct.
Prefer the multi-argument form.

**`sc c` runs as the login user; `sc incus exec` runs as root.** Inside
`sc incus exec`, `$USER` is `root` and `$HOME` is `/root` — name the login user's
home explicitly. Use `sc incus exec` when you need root or when the machine has
no sshd.

**Reading data out of a machine.** Piped `sc incus exec` (and `sc c <bare> --
<cmd>`) runs natively in `sc` and delivers the whole stdout/stderr or fails with
`… stream … ended early, output is incomplete`; a plain `incus exec` can cut a
large output short and still exit 0. `sc c <m> -- <cmd>` prints its
`Connecting to …` line on stderr, so its stdout is only the command's output.

**Never assume the Incus project prefix.** It is `<install-prefix>-<tenant>-<project>`
where the prefix is operator-chosen (the built-in default `sc` maps to `sc2`).
Read the real names from `sc remote list` (PROJECT column) or `sc ls -a`.

**`--json` everywhere, `VERBOSE=1` to see the path taken.** Every command takes
`--json` (or `--output json`). `VERBOSE=1` on stderr reveals whether `sc ls` /
`sc c` were served from the resource cache or fell back to a live Incus query.

**Most write commands take `--dry-run`.** Use it to render the plan before
mutating anything you are unsure of.

**A stale `sc` is announced, not enforced.** Update notices print once per 24h on
a TTY; `SANDCASTLE_NO_UPDATE_NOTIFIER=1` silences them.

## Command index

| Command | Purpose |
|---|---|
| `sc info` / `sc status` / `sc version` | active context / tenant health / CLI version |
| `sc ls`, `sc create`, `sc c`, `sc start\|stop\|restart\|delete`, `sc fix` | machine lifecycle |
| `sc cd`, `sc pwd`, `sc ls <path>`, `sc mkdir`, `sc rm`, `sc completion` | path navigation over /install/tenant/project/machine |
| `sc project …` | create, delete, list, switch, per-project settings |
| `sc tenant …` / `sc remote …` | select tenant (Personal or Shared; `*` marks the active one) / manage and switch installs |
| `sc login` / `sc enroll` | device login and provisioning / enroll from a token |
| `sc host <machine\|name\|url>` | where a machine is and how to reach it |
| `sc port open\|close\|list\|default` / `sc project routing` | open ports on a machine / how a project's names reach machines |
| `sc tunnel …` / `sc tailnet …` | publish a machine port publicly (Machine Tunnel) / over the tenant tailnet |
| `sc route …` | **deprecated** legacy Public Routes; publish with `sc tunnel publish` instead |
| `sc image …` | save, list, remove reusable base images |
| `sc dns …` / `sc trust …` / `sc ssh-key purge` | legacy local resolver / legacy tenant CA / known_hosts |
| `sc tailscale …` | attach, detach, check the tenant sidecar |
| `sc incus …` / `sc incus-infra …` | raw incus, scoped to the tenant's app / infra project |
| `sc shared-volumes <machine>` | the storage volumes a machine mounts |
| `sc payload-sync` / `sc update` | converge the `/.sc` platform payload / update CLI + sidecar |
| `sc config set\|show\|unset` / `sc cloud-identity …` / `sc share …` | local config / GCP federation / storage shares |
| `sc skill install\|status\|uninstall\|show` | install this skill for Claude Code / Codex |
| `sc-adm …` | operator plane — see `reference/admin.md` |

`--help` on any command is the authority for its flags. The reference files below
carry the semantics and gotchas `--help` does not.

## Reference

- **`reference/operations.md`** — per-area recipes and semantics: projects,
  Machine Tunnels, deprecated public routes, base images, DNS and trust, the `/.sc` payload, SSH host keys,
  updates, cloud identity, and the raw-`incus` escape hatch.
- **`reference/admin.md`** — the `sc-adm` operator plane: installing a
  sandcastle, provisioning tenants and users, image aliases, appliances, the
  install's OCI registry (`sc-adm registry`), the opt-in image build service
  (`sc-adm image-build`), and fleet updates.
- **`reference/kitchen.md`** — the Kitchen's Boxes from the shell: `sc box`
  (list, launch, stop, delete, pair, sessions, archives) and `sc kitchen`
  (status, jobs, Repository secrets, Cleanup). Says which commands are built.
- **`reference/internals.md`** — naming rules, Incus project and bridge layout,
  files on disk, environment variables, and JSON output shapes.
- **`reference/troubleshooting.md`** — symptom → diagnosis → fix for connect,
  DNS, tailnet, legacy route, login, listing failures, and a public-named machine's
  per-hostname certificate states (`pending`/`issued`/`installed`/`renewing`/
  `failed:<reason>`, how to read the per-name `cert-state` and `last_error`,
  and what the zone reconciler logs).
