# The image snapshot of #472 plan PR 05 against kitchen-mock on this computer's loopback. It needs no VM: the step
# runs scripts/kitchen-472-snapshot.sh, which keeps its own logs under logs/kitchen-e2e/472-snapshot-<time>/.
# shellcheck shell=bash

image_snapshot() {
  "$root/scripts/kitchen-472-snapshot.sh"
}

step 472-snapshot "the image is snapshotted from one pinned default commit, by Git object IDs" image_snapshot
