# What release.yml and ci.yml do on GitHub runners, on one amd64 host with BuildKit.
# scripts/release-local.sh drives it: `toolchain` runs GoReleaser and the CI jobs with `docker run`,
# `kitchen` exports the amd64 Kitchen archive, `kitchen-all` the arm64 one as well. BuildKit skips every
# stage its target does not need. No secret ever enters a build.
#
# The named context `ref` is the tree of the ref being built, without .git.

# Ubuntu 24.04 is the release runners' system, so gcc and musl are theirs too.
FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09 AS toolchain
SHELL ["/bin/bash", "-euo", "pipefail", "-c"]
ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl file git incus-client jq make musl-tools openssh-client openssl \
    pkg-config python3 python3-yaml shellcheck unzip xz-utils zstd \
  && rm -rf /var/lib/apt/lists/*

# Node 24, as in the workflows. Checksum from https://nodejs.org/dist/v<version>/SHASUMS256.txt.
ENV NODE_VERSION=24.24.0
RUN f="node-v$NODE_VERSION-linux-x64.tar.xz" && cd /tmp \
  && curl -fsSLO "https://nodejs.org/dist/v$NODE_VERSION/$f" \
  && echo "e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17  $f" | sha256sum -c - \
  && tar -xJf "$f" -C /usr/local --strip-components=1 --no-same-owner && rm "$f"

# The workflow takes the latest v2. Checksum from the release's checksums.txt.
ENV GORELEASER_VERSION=2.20.7
RUN f=goreleaser_Linux_x86_64.tar.gz && cd /tmp \
  && curl -fsSLO "https://github.com/goreleaser/goreleaser/releases/download/v$GORELEASER_VERSION/$f" \
  && echo "64e922d54505a8ac65e01b8d494833092c28310c49f4601a41a9d5bc7cda8553  $f" | sha256sum -c - \
  && tar -xzf "$f" -C /usr/local/bin goreleaser && rm "$f"

# Checksum from https://static.rust-lang.org/rustup/archive/<version>/x86_64-unknown-linux-gnu/.
# rustup verifies the toolchains it installs itself.
ENV RUSTUP_VERSION=1.29.4 RUSTUP_HOME=/opt/rustup
RUN cd /tmp \
  && curl -fsSLO "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/x86_64-unknown-linux-gnu/rustup-init" \
  && echo "dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13  rustup-init" | sha256sum -c - \
  && chmod +x rustup-init \
  && CARGO_HOME=/opt/cargo ./rustup-init -y --no-modify-path --profile minimal --default-toolchain none \
  && rm rustup-init
ENV PATH=/opt/cargo/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

# Only these files of the ref reach the toolchain, so another commit does not rebuild it.
COPY --from=ref go.mod /opt/ref/
COPY --from=ref kitchen/rust-toolchain.toml /opt/ref/kitchen/
COPY --from=ref scripts/kitchen-toolchain.sh /opt/ref/scripts/
RUN CARGO_HOME=/opt/cargo /opt/ref/scripts/kitchen-toolchain.sh x86_64-unknown-linux-musl
# The Go release of go.mod, checked against the checksum Go publishes beside it. GOTOOLCHAIN=local
# in go.env, not in ENV: scripts/e2e.sh runs the tests with an empty environment.
RUN v="$(sed -n 's/^go //p' /opt/ref/go.mod)" && f="go$v.linux-amd64.tar.gz" && cd /tmp \
  && curl -fsSLO "https://dl.google.com/go/$f" \
  && echo "$(curl -fsSL "https://dl.google.com/go/$f.sha256")  $f" | sha256sum -c - \
  && tar -xzf "$f" -C /usr/local && rm "$f" \
  && sed -i 's/^GOTOOLCHAIN=.*/GOTOOLCHAIN=local/' /usr/local/go/go.env \
  && go version

# The caller's uid, so files in the mounted checkout stay the caller's. A new named volume takes the
# owner of the directory it is mounted on, so every cache mount point exists here.
ARG BUILD_UID=1000
ARG BUILD_GID=1000
RUN groupadd -o -g "$BUILD_GID" build && useradd -o -m -u "$BUILD_UID" -g build -s /bin/bash build \
  && install -d -o build -g build /src /src/kitchen /src/kitchen/target /home/build/.cargo /home/build/.npm \
    /home/build/go /home/build/.cache /home/build/.cache/go-build /home/build/cargo-build
USER build
ENV HOME=/home/build USER=build
WORKDIR /src

FROM toolchain AS source
COPY --from=ref --chown=build:build . /src
# scripts/kitchen-build.sh calls `git describe` even when KITCHEN_VERSION is set. The caller passes
# the version and the commit, so that a layer's key is the tree and those two, not a .git directory.
RUN git init -q . && git -c user.name=build -c user.email=build@localhost commit -q --allow-empty -m source
ARG KITCHEN_VERSION
ARG KITCHEN_COMMIT
ARG CACHE_PREFIX=release-local

# The touch: cargo compares source times with its last build in the cache mount. BuildKit may hand
# back sources older than that build, and cargo would then ship the other commit's binary.
FROM source AS kitchen-amd64
RUN --mount=type=cache,id=${CACHE_PREFIX}-cargo-registry,target=/home/build/.cargo,uid=${BUILD_UID},gid=${BUILD_GID} \
    --mount=type=cache,id=${CACHE_PREFIX}-npm,target=/home/build/.npm,uid=${BUILD_UID},gid=${BUILD_GID} \
    --mount=type=cache,id=${CACHE_PREFIX}-cargo-build-amd64,target=/home/build/cargo-build,sharing=locked,uid=${BUILD_UID},gid=${BUILD_GID} \
    find . -path ./.git -prune -o -type f -exec touch {} + \
  && CARGO_BUILD_BUILD_DIR=/home/build/cargo-build KITCHEN_TARGET=x86_64-unknown-linux-musl \
    KITCHEN_ARCHIVE=kitchen-linux-amd64 scripts/kitchen-build.sh

FROM kitchen-amd64 AS smoke-amd64
RUN scripts/kitchen-smoke.sh bin/kitchen "$KITCHEN_COMMIT"

# The archive comes out of the smoke stage, so one that did not pass is never exported.
FROM scratch AS kitchen
COPY --from=smoke-amd64 /src/kitchen/dist/ /

# --- Only for --all-platforms: the arm64 Kitchen, cross-compiled and smoked under qemu ---

FROM toolchain AS toolchain-arm64
USER root
# musl-dev:arm64 holds musl's arm64 headers and aarch64-linux-musl-gcc, a wrapper of the cross gcc.
# Ubuntu serves arm64 from another mirror.
RUN sed -i 's/^Types: deb$/Types: deb\nArchitectures: amd64/' /etc/apt/sources.list.d/ubuntu.sources \
  && printf '%s\n' 'Types: deb' 'Architectures: arm64' 'URIs: http://ports.ubuntu.com/ubuntu-ports/' \
    'Suites: noble noble-updates noble-security' 'Components: main universe' \
    'Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg' >/etc/apt/sources.list.d/arm64.sources \
  && dpkg --add-architecture arm64 \
  && apt-get update \
  && apt-get install -y --no-install-recommends \
    gcc-aarch64-linux-gnu libc6-dev-arm64-cross musl-dev:arm64 qemu-user-static \
  && rm -rf /var/lib/apt/lists/*
RUN CARGO_HOME=/opt/cargo /opt/ref/scripts/kitchen-toolchain.sh aarch64-unknown-linux-musl
# Rust links musl targets with its own crt files and libc.a, so the plain cross gcc is the linker.
ENV CC_aarch64_unknown_linux_musl=aarch64-linux-musl-gcc \
  AR_aarch64_unknown_linux_musl=aarch64-linux-gnu-ar \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=aarch64-linux-gnu-gcc
# qemu called by name: the host needs no binfmt registration.
RUN printf '%s\n' '#!/bin/bash' 'exec /usr/bin/qemu-aarch64-static /src/bin/kitchen "$@"' \
    >/usr/local/bin/kitchen-arm64 && chmod 0755 /usr/local/bin/kitchen-arm64
USER build

FROM toolchain-arm64 AS source-arm64
COPY --from=source --chown=build:build /src /src
ARG KITCHEN_VERSION
ARG KITCHEN_COMMIT
ARG CACHE_PREFIX=release-local

FROM source-arm64 AS kitchen-arm64
RUN --mount=type=cache,id=${CACHE_PREFIX}-cargo-registry,target=/home/build/.cargo,uid=${BUILD_UID},gid=${BUILD_GID} \
    --mount=type=cache,id=${CACHE_PREFIX}-npm,target=/home/build/.npm,uid=${BUILD_UID},gid=${BUILD_GID} \
    --mount=type=cache,id=${CACHE_PREFIX}-cargo-build-arm64,target=/home/build/cargo-build,sharing=locked,uid=${BUILD_UID},gid=${BUILD_GID} \
    find . -path ./.git -prune -o -type f -exec touch {} + \
  && CARGO_BUILD_BUILD_DIR=/home/build/cargo-build KITCHEN_TARGET=aarch64-unknown-linux-musl \
    KITCHEN_ARCHIVE=kitchen-linux-arm64 scripts/kitchen-build.sh

FROM kitchen-arm64 AS smoke-arm64
RUN scripts/kitchen-smoke.sh /usr/local/bin/kitchen-arm64 "$KITCHEN_COMMIT"

FROM kitchen AS kitchen-all
COPY --from=smoke-arm64 /src/kitchen/dist/ /

# --- --fresh runs this first. Another build of the same prefix must not run beside it ---

FROM toolchain AS drop-compiled
ARG CACHE_PREFIX=release-local
RUN --mount=type=cache,id=${CACHE_PREFIX}-cargo-build-amd64,target=/mnt/amd64,uid=${BUILD_UID},gid=${BUILD_GID} \
    --mount=type=cache,id=${CACHE_PREFIX}-cargo-build-arm64,target=/mnt/arm64,uid=${BUILD_UID},gid=${BUILD_GID} \
    find /mnt/amd64 /mnt/arm64 -mindepth 1 -delete
