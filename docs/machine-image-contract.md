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

## Releasing the Kitchen base (#472 plan PR 04b)

A repository's Dockerfile starts `FROM sandcastle/kitchen-base:<version>`. That name is the same on every
install. The base is released as files, never pushed to GHCR or another public registry. An operator loads a
release into the install's own registry, and a registry mirror maps the name to that registry. The Dockerfile is
never edited.

**Inputs.** A release is built from `images/kitchen-base` and nothing else. `images/kitchen-base/upstream` pins
the upstream `ubuntu` image per platform by the platform's own manifest digest. The index digest in the
Dockerfile's `ARG UBUNTU` stays the default for local builds, and `scripts/kitchen-base.sh upstream-check`
compares the two with the registry. The input key is a sha256 over the files of `images/kitchen-base` (but the
pins), the platform's pinned upstream, the platform and `machineimage.ContractVersion`. A change to the tool pins
in `images/box`, or to any other file of a checkout, does not change the key.

**Versions.** A version is a positive integer. Each platform of a version is built once, natively, never
emulated. If the store already holds a platform of a version, `release` builds nothing when the input key is the
same, and refuses when it differs, which needs a new version. Docker builds are not byte-reproducible, because
the image config records a build time and apt resolves packages at build time. So "the same inputs give the same
digest" holds because the release is reused, not because it is rebuilt.

**The build.** Docker runs with an empty config directory and an environment of `PATH`, `HOME` and `DOCKER_HOST`
only. No registry credential can reach a build step. The base is checked before it is packed:

- The config names the platform.
- The `dev.sandcastle.machine-image.contract` label equals `machineimage.ContractVersion`.
- The first layers are the pinned upstream's layers.
- No layer above them has forbidden content (see "The root filesystem").

**The artifact.** `kitchen-base-<version>-linux-<arch>.oci.tar` is an OCI image layout with the one image. Its
entries are sorted and have fixed owners, modes and times, so the same image always packs to the same bytes. The
release JSON beside it records the version, the platform, the contract version, the input key, the upstream, the
manifest and config digests, and the artifact's size and sha256. `ssh-keygen -Y sign` signs the JSON with the
namespace `sandcastle-kitchen-base` and the identity `kitchen-base@sandcastle`. This is the method of the tool
bundle in `scripts/box-tools.sh`, with a namespace of its own, so one kind of signature never passes for the
other. A store is `file:///<dir>`. A stored file is never replaced.

**The approval list.** `approvals/kitchen-base-approvals-<serial>.json` lists every approved release. It records
`contract_version` and is signed in the same way. Each list keeps every entry of the list before it. A changed
digest under an approved version is refused.

**Loading.** `sc-adm image kitchen-base load` checks the list's signature against `--allowed-signers`. It then
checks each artifact against the sha256 that the list approves and the image that the artifact holds. Then it
pushes by digest: the blobs, each platform's manifest, and the version's multi-platform index under
`sandcastle/kitchen-base:<version>`. The index is made from the approved entries alone, so each load of a version
gives the same index digest. A version tag that names another digest is refused, never moved. The tag `stable`
follows the newest version that has been loaded and never moves back. A second load uploads nothing.
