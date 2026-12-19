# The Machine image contract (#137, #472)

A Docker-built root filesystem boots as a Sandcastle Machine only when it meets this contract. The
`internal/machineimage` package implements it. The first proof is `scripts/kitchen-e2e.sh run 472`, which is
Phase 8g of `docs/e2e-sc2.md`.

## Why `templates: {}` is not enough

`scripts/import-docker-image-to-incus.sh` writes `templates: {}`. Incus then renders no NoCloud seed into the
Machine, so cloud-init never reads the project profile's `cloud-init.user-data`. The Machine boots with no
login user, no SSH key and no sshd setup, and `sc connect` cannot reach it. The negative control of step
`472-control` shows this. That script keeps its callers and its behaviour, so use it only for appliances that do
not log in.

## The image

| Part | Contract |
|---|---|
| Format | A split Incus image with `metadata.tar` and a root filesystem tarball. `type: container` |
| Architecture | `x86_64` from Docker's `amd64`, `aarch64` from `arm64`. Any other architecture is refused |
| Templates | The six templates of the stock `images:ubuntu/<release>/cloud` image, byte for byte. These are `/etc/hostname`, `/etc/hosts`, and `meta-data`, `network-config`, `user-data` and `vendor-data` under `/var/lib/cloud/seed/nocloud-net/` |
| Triggers | Every template has `when: [create, copy]` and `create_only: false`. `user-data` and `vendor-data` have the property `default: "#cloud-config\n{}"`. The other templates have no properties |
| Contract version | `machineimage.ContractVersion`. Any change to the templates, the triggers or the normalization increases it |
| Publication | Imported privately (`public: false`) into the Launch Project by fingerprint, with no alias. `sc create --image <fingerprint>` starts a Machine from it. No existing alias moves |

## The root filesystem

The export comes from `docker create` and `docker export`. The container never starts, so a Dockerfile's `CMD`,
`ENTRYPOINT` and runtime `ENV` never run. Incus boots `/sbin/init`, which is systemd.

`machineimage.Normalize` changes only two paths:

- It drops `/.dockerenv`. systemd and cloud-init would otherwise detect a Docker container.
- It makes `/etc/resolv.conf` a link to `../run/systemd/resolve/stub-resolv.conf`, as on the stock image. Docker
  bind-mounts this file during a build, so a `RUN` cannot replace it.

The root filesystem must not contain any of the following. `Inventory.Forbidden` checks both the whole root
filesystem and each Docker layer:

- `/.dockerenv`
- SSH host keys
- A non-empty machine ID. `uninitialized` and an empty file are allowed
- A D-Bus machine ID
- cloud-init state or a seed under `/var/lib/cloud`
- Anything under `/home`
- A login with a uid of 1000 or more, apart from `nobody`. Docker's `ubuntu` image creates `ubuntu`. cloud-init
  creates the Launch Project's login user at uid 2000
- Git metadata
- Agent, T3 and Launch state: `.claude`, `.codex`, `.gemini`, `.t3`, `.kitchen-setup` and `.antigravity`
- mise tools
- Credentials: `.git-credentials`, `.netrc`, `gh` hosts, the Docker `config.json` and root's `.ssh`
- Shell history

## The Kitchen base

`images/kitchen-base` is the base that a repository's Dockerfile starts `FROM`. `bootstrap.sh` builds it from
Docker's `ubuntu:26.04` image, pinned by digest, in these steps:

1. It removes Docker's `ubuntu` login and `dpkg` excludes.
2. It installs the packages of the stock cloud image, together with systemd, udev, D-Bus, netplan and
   networkd, cloud-init, sshd and sudo.
3. It installs the packages of `box.sh tools`, which include Docker Engine and Compose v2.
4. It applies the system-wide settings of `box.sh tools`: the Docker daemon with `ip-forward-no-drop`, DHCP by
   MAC and the sshd `noauth` penalty.
5. It removes Docker's `policy-rc.d` and apt settings.
6. It removes every identity.

`BaseRequired` lists the paths that the base must contain.

The base contains no agents, no T3, no mise tools, no credentials and no checkout. A Launch installs those after
boot. Until plan PR 12, the existing `box.sh tools` step installs them.

## Mounts

Docker `VOLUME` does not create Incus storage. A Machine from the image gets the same devices and mounts from the
project profile as a stock Box, including the shared `/workspace`.
