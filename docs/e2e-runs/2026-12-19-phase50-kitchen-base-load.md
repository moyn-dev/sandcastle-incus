# Phase 50m–50o: the Kitchen base loaded from the install's registry record, run of 2026-12-19

Branch `issues/472-pr04c` at `830c731e`, its `sc` pushed with `scripts/kitchen-e2e.sh build sc`, on the shared Kitchen
E2E VM (`kitchen-e2e`, prefix `sc2`, tenant `kt`) under `flock /tmp/kitchen-e2e-472.lock`. Every resource was
disposable and was removed at the end. Setup as in the [Phase 50 run](2026-12-19-phase50-oci-registry.md):
`e2eadmin`'s CLI token via `SANDCASTLE_AUTH_TOKEN`, a temporary `/etc/hosts` line for the Auth Hostname, a
throwaway project `reg472c` with the Project Domain `reg472c.kt472c.moyn-dev.net` (sidecar routing) under the Public
DNS Zone `kt472c.moyn-dev.net`, and `sc-adm registry deploy --tenant kt --project reg472c --hostname R`, with
`R = registry.kt472c.moyn-dev.net`. Test version `904` for linux/amd64 was released and approved on this Box with
`scripts/kitchen-base.sh` and a throwaway ssh key (approval list 1, manifest `sha256:be8dc04d…273abb`).

| Step | Result | Evidence |
|---|---|---|
| 50m | PASS | `sc-adm image kitchen-base load --approvals … --allowed-signers … --artifacts … --tenant kt`, no registry, user, password or CA flag: `Loaded R/sandcastle/kitchen-base:904 from approval list 1 (contract 1)`, index `sha256:ec74916d…adc52d1 (tag created)`, `5 blobs uploaded, 0 present`, `stable now names version 904`. `sc2-kt.kitchen-base.json` (mode 0644, beside `sc2-kt.json`) holds `registry: R`, version `904`, that index digest, the manifest digest for `linux/amd64`, `approvals_serial: 1`, `contract_version: 1`. The push password occurs 0 times in both loads' output, the status JSON and the record |
| 50n | PASS | The second load: `tag already there`, `0 blobs uploaded, 5 present`, `stable unchanged`. `registry status --output json` has `kitchenBaseFile` and `kitchenBase` equal to the file; the text has `Kitchen base 904: R/sandcastle/kitchen-base@sha256:ec74916d… (approval list 1)` |
| 50o | PASS | On a throwaway `images:debian/13/cloud` Machine `m472c` in `sc2-kt-default`, with no Docker config and no extra CA: `getent hosts R` gave `10.90.2.3`, `curl https://R/v2/` gave `200 verify=0`, `crane digest R/sandcastle/kitchen-base:904` gave the recorded index digest, and `crane pull --format oci R/sandcastle/kitchen-base@<recorded manifest digest>` pulled 445M anonymously |
| 50l | PASS | `sc-adm registry destroy --tenant kt --yes --delete-data` removed the Machine, the volume and `sc2-kt.kitchen-base.json`; `status` then said `No registry is deployed on this install.` |

Not run: a Docker pull (crane was used, as Phase 50e documents Docker's classic image store refusing anonymous
pulls), linux/arm64, and a pull from a tailnet client.

Cleanup: `m472c` deleted, `sc project unset-domain` and `delete reg472c`, `sc-adm public-dns-zone remove
kt472c.moyn-dev.net`, the hosts line, the push credential, the token files, crane and the release copy removed.
`/root/.config/sandcastle/registry/sc2-e2emember.json` was there before this run and was left alone.

During setup a command printed the disposable install's `e2eadmin` CLI token in the operator's terminal.
