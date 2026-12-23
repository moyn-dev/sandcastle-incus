#!/bin/sh
# Runs once, as the only RUN of images/kitchen-base/Dockerfile. It turns Docker's ubuntu image into what the stock
# images:ubuntu/26.04/cloud image is to a Machine (its recipe is distrobuilder's ubuntu.yaml, variant cloud), adds
# the slow parts of images/box/box.sh's tools step, then removes every identity and every Docker-only setting, so
# that each Machine made from the image gets its own.
set -eux
export DEBIAN_FRONTEND=noninteractive

# Docker's ubuntu image makes a login, ubuntu (uid 1000). The stock cloud image has none: cloud-init makes the
# Launch Project's login user from the profile.
if getent passwd ubuntu >/dev/null; then userdel --remove ubuntu; fi
if getent group ubuntu >/dev/null; then groupdel ubuntu; fi

# Docker's image is minimized: dpkg leaves out manuals and docs. A Machine is used by people and agents, so what
# is installed from here on keeps them, as on the stock image.
rm -f /etc/dpkg/dpkg.cfg.d/excludes

# The stock cloud image's packages (debootstrap's minimal system, cloud-init, systemd-resolved,
# systemd-timesyncd, curl, sudo, vim, fuse3, language-pack-en) and what a Machine needs to boot as one: systemd as
# init, udev, D-Bus, netplan with networkd, sshd.
stock='ubuntu-minimal systemd systemd-sysv udev dbus netplan.io systemd-resolved systemd-timesyncd cloud-init
  python3-debian openssh-server openssh-client sudo curl vim fuse3 language-pack-en locales tzdata iproute2
  iputils-ping kmod ca-certificates'
# box.sh's packages: the slow ones, from the distribution. Keep this list equal to box.sh's.
box='git curl ca-certificates gnupg python3 build-essential jq file tmux unzip xz-utils zstd ripgrep sqlite3 acl
  less docker.io docker-compose-v2 incus-client'
# box.sh's browser_packages: what T3's built-in browser needs, installed without recommends as box.sh does. Keep
# this list equal to box.sh's; images/boxtest/tools.sh compares them.
browser='libnss3 libglib2.0-0t64 libatk1.0-0t64 libatk-bridge2.0-0t64 libatspi2.0-0t64 libdbus-1-3 libx11-6 libxcb1
  libxcomposite1 libxdamage1 libxext6 libxfixes3 libxrandr2 libxkbcommon0 libgbm1 libasound2t64 libexpat1 fontconfig
  fonts-liberation'
apt-get update
# shellcheck disable=SC2086 # the lists are meant to split
apt-get install -y $stock $box
# shellcheck disable=SC2086 # the list is meant to split
apt-get install -y --no-install-recommends $browser

# As distrobuilder does for the cloud variant: networkd brings eth0 up from cloud-init's netplan, resolved
# answers DNS, UTC and en_US.UTF-8.
systemctl enable systemd-networkd systemd-resolved
systemctl mask ua-auto-attach.service
locale-gen en_US.UTF-8
update-locale LANG=en_US.UTF-8
ln -sf /usr/share/zoneinfo/UTC /etc/localtime
echo UTC >/etc/timezone

# box.sh tools, the parts that are the image's rather than the login user's. Its steps find them done.
# docker: the daemon at every boot, and no DROP policy on FORWARD, which would stop a nested Incus bridge.
mkdir -p /etc/docker
printf '{\n  "ip-forward-no-drop": true\n}\n' >/etc/docker/daemon.json
systemctl enable docker.service containerd.service
# dhcp: eth0 asks DHCP by its MAC, so a restart keeps the Machine's address.
mkdir -p /etc/systemd/network/10-netplan-eth0.network.d
printf '[DHCPv4]\nClientIdentifier=mac\n' >/etc/systemd/network/10-netplan-eth0.network.d/kitchen-setup-dhcp.conf
# sshd: no penalty for connections that never authenticate, which sc connect's ssh-keyscan makes.
mkdir -p /etc/ssh/sshd_config.d
echo 'PerSourcePenalties noauth:0' >/etc/ssh/sshd_config.d/10-kitchen-box.conf

# Docker's own settings for apt and services inside a container. On a Machine they would stop a package's
# service from starting (policy-rc.d), delete apt's cache and drop translations.
rm -f /usr/sbin/policy-rc.d /etc/apt/apt.conf.d/docker-* /etc/dpkg/dpkg.cfg.d/docker-*

# Identity: each Machine makes its own at first boot. cloud-init writes the seed Incus renders from the image's
# templates, makes SSH host keys and the login user; systemd makes the machine ID.
rm -f /etc/ssh/ssh_host_*
echo uninitialized >/etc/machine-id
rm -f /var/lib/dbus/machine-id
cloud-init clean --logs
rm -rf /var/lib/cloud/* /root/.ssh /root/.bash_history /root/.cache /root/.wget-hsts

# The directory of the seed Incus renders from the image's templates, empty, as on the stock image.
mkdir -p /var/lib/cloud/seed/nocloud-net

apt-get clean
rm -rf /var/lib/apt/lists/* /tmp/* /var/tmp/* /var/cache/debconf/*-old /etc/*-
find /var/log -type f -exec truncate -s 0 {} +
