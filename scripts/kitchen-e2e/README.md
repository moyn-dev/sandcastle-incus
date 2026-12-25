# The Kitchen's end-to-end runner

Teardown, everything this runner made in Incus:

```sh
scripts/kitchen-e2e.sh down
```

That deletes the Incus project `kitchen-e2e` on this computer's own Incus, with the VM in it. "What it changes on
this computer" below lists the rest and how to remove it.

## What it is

`scripts/kitchen-e2e.sh` takes the checkout it is run from to a verdict on the Kitchen (PRD #252), with no
Tailscale key, no Cloudflare token and no GitHub credential:

```sh
scripts/kitchen-e2e.sh up           # once: the VM, the nested Incus, the client, the toolchains, the builds
scripts/kitchen-e2e.sh run          # every step; exit 1 on any FAIL
scripts/kitchen-e2e.sh run 18       # the steps whose id starts with 18
scripts/kitchen-e2e.sh run 17a s5   # named steps
scripts/kitchen-e2e.sh run mock     # the steps of one group: launch, targets, secrets, terminal, delete, mock
scripts/kitchen-e2e.sh list         # the steps
scripts/kitchen-e2e.sh build        # after a change: build sc, the mock and the Kitchen again and push them
scripts/kitchen-e2e.sh shell [vm|client|kitchen]
```

`mise run kitchen:e2e` is `up` then `run`; steps pass through after `--`.

`KITCHEN_E2E_CHECKOUT=<path>` builds and tests another checkout with this runner: a local branch that merges
slices which are not on this branch yet. The results name the commit that was built.

Each step prints one line: `ok <id> <name>`, `FAIL <id> <name>` followed by the end of its log, or
`SKIP <id> <name>: <reason>`. The run ends with the counts and exits non-zero on any FAIL. Every step can be run
again: it removes what an earlier run of it left. Later steps stand on earlier ones (a deployed Kitchen, a Box
image), so a named step needs the steps before it to have passed once.

The logs of a run are in `logs/kitchen-e2e/<UTC time>/`, one file per step with every command and its output,
and `results.md`, the table. `logs/` is not committed. The table of the last full run, beside what ran on a real install, is in `docs/e2e-sc2.md`, section
"Results of the Kitchen phases".

An install that is there is kept, and `s2` brings its appliances (the Auth App, the broker, every tenant's
sidecar) to the binary this checkout built: an appliance keeps the binary it was deployed with, and the steps
would otherwise test an earlier build's Auth App. `results.md` ends with the sha256 of the built binary and of
what each appliance ran.

`KITCHEN_E2E_FRESH=1 scripts/kitchen-e2e.sh run` removes the install first, so that `s2` installs this
checkout's build from nothing: the tenants by `sc-adm tenant delete --purge`, the Auth App and the broker by
hand, since they have no uninstall command. Base images are downloaded again and the Box image is built again:
the copy that should keep the base images did not keep them when this ran.

`scripts/kitchen-e2e/audit.sh watch <file>` runs beside a run and is independent of the steps. It records every
Machine of the Launch Project, whether it holds work that was not pushed, and, when one is gone, the Kitchen's
delete job, Cleanup's notes and the archive read back against the recorded sha256.
`scripts/kitchen-e2e/audit.sh judge <file>` then says whether the two rules held: no Box deleted by the Kitchen
without a verified archive, no Box deleted by Cleanup with work that was not pushed.
It answers `RULES HOLD` only when at least one Machine disappeared and each could be attributed; otherwise
`NOTHING JUDGED`, `NOT JUDGED IN FULL` (the Kitchen or its database could not be read for some) or `RULE BROKEN`,
all with exit 1. Its work check is the Kitchen's own: clones outside hidden directories and `node_modules`. It
reads sshd's penalties from `/var/log/auth.log` on each Box and says on how many Boxes that log had sshd lines.

## Where things run

```
this computer            Incus (remote `local` only), project kitchen-e2e
└─ VM kitchen-e2e        Debian 13, 4 CPUs, 10 GiB, 80 GiB. The Sandcastle host: a nested Incus, `sc-adm`
   ├─ sc2-auth-app …     the install, prefix sc2, `--ingress none`, simulated GitHub
   ├─ client             a container on the VM's incusbr0: the operator's computer. Users e2eadmin and
   │                     e2emember, `sc`, the Incus client, mise
   └─ tenant kt          the Shared Tenant
      ├─ services/kitchen   the Kitchen's Machine, at https://kitchen.services.kt
      ├─ boxes/…            the Launch Project: the Box image and the Boxes
      ├─ default/browser    the browser: curl with a cookie jar, the WebSocket probe
      └─ default/github     kitchen-mock: GitHub, model provider and brain, at https://github.default.kt
```

- The runner uses a private Incus client config, `~/.local/state/kitchen-e2e/incus`, that knows only `local`.
  It never reads `~/.config/incus`, whose default remote may be a real install, and it refuses to run if its
  own default is not `local`.
- `sc` is built here, static, and pushed. The Kitchen is built in the VM, on Debian 13, because a binary linked
  against this computer's glibc may not start on the Kitchen's Machine.
- There is no tailnet. The client reaches Machines through the VM, which routes between its bridges. Two
  things stand in for what the tailnet and the public edge do, both in `steps/10-install.sh`:
  a proxy device on the VM's port 80 for the Auth Hostname, and the Shared Tenant's Incus remote enrolled at the
  host's address (a member's `sc tenant switch` otherwise asks for the sidecar's tailnet address).

- The Kitchen is deployed with `--no-publish`, and its hostname is its Machine Private Hostname,
  `kitchen.services.kt`. Every Machine of the tenant resolves that name and trusts its certificate, a Tenant CA
  leaf served by the Machine's own Caddy, so a Box reaches the Kitchen's `APP_URL`. That Caddy proxies to port
  3000, where a published Machine Tunnel's connector would be; the step `web-edge` puts a socket there that
  forwards to the Kitchen on 8080.
- The browser is a Machine of the tenant, because the client has no tenant DNS and no Tenant CA: its `sc login`
  ran with `--skip-setup`.
- `kitchen-mock` runs on a Machine named `github`, plain HTTP on port 3000 behind that Machine's Caddy. `gh`
  needs GitHub on port 443 under a plain hostname with a trusted certificate; this gives it one with no CA to
  ship to a Box. The model proxy is given as `http://github.default.kt:3000`, since Node ignores the system
  trust store.
- The Kitchen runs in one of two modes, and a step deploys the one it needs (`kitchen_mode`): simulated GitHub
  (`--simulate-github-token`) for the steps of Phase 18 and the groups launch, targets, secrets, terminal and
  delete; a GitHub App at the mock (`--github-url`, the mock's client id and secret, `--env-file` with the
  proxy) for the group mock.
- The Box image is built with the real pinned tools (`mise run image:box:build-in-project`). There is no stub
  mode: the build takes eight minutes on a good link, and `8f-build` keeps an image an earlier run built
  while `images/box` is unchanged (`KITCHEN_E2E_BOX_REBUILD=1` builds again).

## What is skipped, and why

A step that needs one of the three absent credentials prints `SKIP` with the reason. Nothing is left out
silently, and a part of a step that could not run prints a `NOT RUN:` line in its log.
A step that only writes down what it saw has the result `recorded`, not `ok`: 18p, the accepted limit of #278.

| What | Needs |
|---|---|
| Publishing the Kitchen through a Machine Tunnel (18h), and the refusals that depend on a published tunnel (parts of 18n and 18q) | a Cloudflare token and a Public DNS Zone |
| Public hostnames and Let's Encrypt certificates for Machines | the same |
| Reaching anything over a tailnet, `sc login` without `--skip-setup` | a Tailscale auth key |
| `sc-adm update --yes` replacing the Kitchen (second half of 18k) | a GitHub release that carries `kitchen-linux-<arch>.tar.gz`; none exists yet |
| Real GitHub: a pairing link opened in a browser (launch-g) | a GitHub App and a browser. The group mock runs the same launch to its end |
| A Workstation linking a Box in T3, its session on the Box, the revocation and the unlink (the T3 half of 612-workstation; its Kitchen half runs) | a Project Domain (Phase 27): T3 links only over HTTPS, so a Cloudflare token and a Public DNS Zone |
| A Codex thread (mock-codex) | `kitchen-mock` does not serve OpenAI's `/v1/responses` |
| Agents naming their skills (40b), agy answering through the proxy (the half of 40c that `40c-config` leaves out) | a model: `kitchen-mock` answers every request with one reply and serves no Gemini API |
| A Launch across a new plugin release (40e) | a release of pstack or mattpocock-skills published between two Launches |

## What it changes on this computer

`up` is the only command that changes this computer, and it says each change as it makes it.

| Change | Lasts | Undo |
|---|---|---|
| `sudo systemctl start incus.socket incus.service` (not enabled) | until reboot | `sudo systemctl stop incus.service incus.socket` |
| `sudo setfacl -m u:$USER:rw /var/lib/incus/unix.socket` | until the daemon restarts | stop the daemon |
| On an Incus that was never set up: storage pool `default` (dir, `chattr +C` on btrfs) and bridge `incusbr0` on `172.30.0.1/24` | until removed | `incus network delete local:incusbr0; incus storage delete local:default` after `down` |
| Incus project `kitchen-e2e` with the VM | until `down` | `scripts/kitchen-e2e.sh down` |
| Three iptables rules for `incusbr0` in ufw's chains `ufw-user-input` (DHCP, DNS) and `ufw-user-forward`, only where ufw is active | until `ufw reload` or reboot | `sudo ufw reload` |
| `~/.local/state/kitchen-e2e/` (the private Incus config, the simulate tokens of this VM) | until removed | `rm -r ~/.local/state/kitchen-e2e` |

It installs no packages here. It needs `incus`, `go`, `git`, `tar` and `sudo` without a password.

## Adding a step

A step is a function and one `step <id> "<name>" <function>` line in a file under `steps/`; the files load in
name order and the steps run in the order they are registered. `lib.sh` has the helpers:

- `vmsh`, `client`, `kitchen`, `kitchen_sc` run a command on the VM, on the client as a person
  (`E2E_AS=e2emember client …`), on the Kitchen's Machine as root, and `sc` there as the Kitchen's user.
- `browser` runs a command on the browser Machine with the helpers of `steps/50-launch.sh` loaded: `signin`,
  `page` (a page's Inertia JSON), `code`, `answer`, `post`, `job_end`, `mockctl`. `mock` runs one on the mock's
  Machine, `box <machine> <command>` on a Box, and `boxes` lists the Launch Project.
- `steps/63-cli-setup.sh` has the helpers for `sc` against the Kitchen from the client: `cli_as <person>` (sign
  sc out, so the next command signs in as that person), `cli_sc <name> <person> "<sc arguments>"` (run sc to its
  end, with the person typing each code sc asks for), `cli_stdout "$out"`, and the parts `cli_setup`,
  `cli_start`, `cli_approve`, `cli_wait`. `steps/66-cli-jobs.sh` is a short step written with them.
- `rc_of <command…>` runs without stopping the step and leaves `$rc` and `$out`.
- `same`, `differs`, `has`, `hasnt`, `matches` assert and print what they looked at. `fail <why>` and
  `skip <reason>` end the step.

Slow link: `warm_image <incus project> <alias>` copies a base image into a project as the admin, so a member's
`sc create` does not download it again and time out.
