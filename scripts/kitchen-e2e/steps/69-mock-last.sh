# The steps against kitchen-mock that delete the Box of mock-launch, after everything that uses it.
# shellcheck shell=bash

step mock-access "a member without read access sees no launch page and no job" mock_access
step mock-brain "a deleted Box gets a page in the brain, redacted, and its archive links it" mock_brain
step mock-brain2 "a brain that fails is tried again, and the page is written when it answers" mock_brain_retry
step mock-codex "a Codex thread against the mock" mock_codex
