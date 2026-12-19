# This repository's Kitchen Box image (#472). The Kitchen builds it from the default branch, once per input version,
# and boots fresh Boxes from the verified result. Only this file and the files [image] selects in kitchen-setup.toml
# are sent to the build: never the checkout. Docker's CMD, ENTRYPOINT and runtime ENV do not apply to a Box.
FROM sandcastle/kitchen-base:1
COPY install.sh /tmp/sandcastle-incus-install.sh
RUN sh /tmp/sandcastle-incus-install.sh && rm /tmp/sandcastle-incus-install.sh
