# The build plan of #472 plan PR 06 against a throwaway registry and BuildKit on this computer's loopback. It needs
# no VM: the step runs scripts/kitchen-472-plan.sh, which keeps its own logs under logs/kitchen-e2e/472-plan-<time>/.
# shellcheck shell=bash

image_plan() {
  "$root/scripts/kitchen-472-plan.sh"
}

step 472-plan "a Dockerfile build is planned to pinned digests, and a solve held to the plan ignores a moved tag" image_plan
