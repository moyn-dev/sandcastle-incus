#!/bin/sh
# The slow, unchanging half of `mise run setup` (scripts/kitchen-setup.sh), baked into this repository's Box image
# (#472): the apt packages kitchen-setup.toml asks for, Incus from Zabbly and Tailscale. Setup still runs on every
# Launch and skips what is here; it keeps the parts that need the running Box (incus admin init, the user's groups).
set -eu
export DEBIAN_FRONTEND=noninteractive
. /etc/os-release
arch=$(dpkg --print-architecture)

apt-get update -q
apt-get install -y -q --no-install-recommends ca-certificates curl gnupg jq acl make

install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://pkgs.zabbly.com/key.asc -o /etc/apt/keyrings/zabbly.asc
gpg --show-keys --with-colons /etc/apt/keyrings/zabbly.asc | awk -F: '$1 == "fpr" { print $10 }' |
  grep -cx 4EFC590696CB15B87C73A3AD82CC8797C838DCFD >/dev/null || { echo "Unexpected Zabbly key fingerprint" >&2; exit 1; }
cat > /etc/apt/sources.list.d/zabbly-incus-stable.sources <<SRC
Enabled: yes
Types: deb
URIs: https://pkgs.zabbly.com/incus/stable
Suites: ${VERSION_CODENAME}
Components: main
Architectures: ${arch}
Signed-By: /etc/apt/keyrings/zabbly.asc
SRC

base="https://pkgs.tailscale.com/stable/${ID}/${VERSION_CODENAME}"
curl -fsSL "${base}.noarmor.gpg" -o /usr/share/keyrings/tailscale-archive-keyring.gpg
curl -fsSL "${base}.tailscale-keyring.list" -o /etc/apt/sources.list.d/tailscale.list

apt-get update -q
apt-get install -y -q incus tailscale
apt-get clean
rm -rf /var/lib/apt/lists/*
