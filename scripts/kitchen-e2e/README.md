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
scripts/kitchen-e2e.sh list         # the steps
scripts/kitchen-e2e.sh build        # after a change: build sc and the Kitchen again and push them
scripts/kitchen-e2e.sh shell [vm|client|kitchen]
```

`mise run kitchen:e2e` is `up` then `run`.

Each step prints one line: `ok <id> <name>`, `FAIL <id> <name>` followed by the end of its log, or
`SKIP <id> <name>: <reason>`. The run ends with the counts and exits non-zero on any FAIL. Every step can be run
again: it removes what an earlier run of it left. Later steps stand on earlier ones (a deployed Kitchen, a Box
image), so a named step needs the steps before it to have passed once.

The logs of a run are in `logs/kitchen-e2e/<UTC time>/`, one file per step with every command and its output,
and `results.md`, the table. `logs/` is not committed. The table of the last full run is in `docs/e2e-sc2.md`.

## Where things run

```
this computer            Incus (remote `local` only), project kitchen-e2e
└─ VM kitchen-e2e        Debian 13, 4 CPUs, 10 GiB, 80 GiB. The Sandcastle host: a nested Incus, `sc-adm`
   ├─ sc2-auth-app …     the install, prefix sc2, `--ingress none`, simulated GitHub
   ├─ client             a container on the VM's incusbr0: the operator's computer. Users e2eadmin and
   │                     e2emember, `sc`, the Incus client, mise
   ├─ tenant kt          the Shared Tenant: projects default, services (the Kitchen's Machine), boxes
   └─ kitchen-mock       the mock GitHub, model provider and brain, once the steps that need it run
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

## What is skipped, and why

A step that needs one of the three absent credentials prints `SKIP` with the reason. Nothing is left out
silently, and a part of a step that could not run prints a `NOT RUN:` line in its log.

| What | Needs |
|---|---|
| Publishing the Kitchen through a Machine Tunnel (18h), and the refusals that depend on a published tunnel (parts of 18n and 18q) | a Cloudflare token and a Public DNS Zone |
| Public hostnames and Let's Encrypt certificates for Machines | the same |
| Reaching anything over a tailnet, `sc login` without `--skip-setup` | a Tailscale auth key |
| `sc-adm update --yes` replacing the Kitchen (second half of 18k) | a GitHub release that carries `kitchen-linux-<arch>.tar.gz`; none exists yet |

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
- `rc_of <command…>` runs without stopping the step and leaves `$rc` and `$out`.
- `same`, `differs`, `has`, `hasnt`, `matches` assert and print what they looked at. `fail <why>` and
  `skip <reason>` end the step.

Slow link: `warm_image <incus project> <alias>` copies a base image into a project as the admin, so a member's
`sc create` does not download it again and time out.
