# The Kitchen base (#472): a Docker-compatible root filesystem that boots as a Sandcastle Machine once
# internal/machineimage adds the canonical Incus templates. It matches the stock images:ubuntu/26.04/cloud image a
# Kitchen Box starts from, plus the slow packages of images/box/box.sh's tools step. Agents, T3, mise tools,
# credentials and checkouts are never part of it: a Launch installs them after boot.
#
# A repository's own image starts FROM it. Docker's CMD, ENTRYPOINT and runtime ENV are not a Machine's startup:
# Incus boots systemd. docs/machine-image-contract.md has the contract.
ARG UBUNTU=ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
FROM ${UBUNTU}
COPY bootstrap.sh /tmp/kitchen-base-bootstrap.sh
# One RUN: what bootstrap.sh removes at its end, itself in /tmp too, never reaches a layer.
RUN sh /tmp/kitchen-base-bootstrap.sh
LABEL org.opencontainers.image.title="sandcastle kitchen-base" \
      dev.sandcastle.machine-image.contract="1"
