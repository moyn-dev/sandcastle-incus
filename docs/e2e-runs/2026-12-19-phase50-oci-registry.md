# Phase 50: the install's OCI registry, run of 2026-12-19

Branch `issues/472-pr04a`, the `sc` built from it (`scripts/kitchen-e2e.sh build sc`), on the shared Kitchen
E2E VM (`kitchen-e2e`, nested Incus, install prefix `sc2`, tenant `kt`), held under
`flock /tmp/kitchen-e2e-472.lock`. Every resource was disposable and was removed at the end.

Setup beyond the runner: the operator is root on the VM, with `e2eadmin`'s CLI token handed to
`sc-adm` via `SANDCASTLE_AUTH_TOKEN` and `SANDCASTLE_AUTH_HOSTNAME=http://auth.kitchen-e2e.test`, plus a temporary
`/etc/hosts` line for the Auth Hostname, removed afterwards. A throwaway project `reg472` of `kt` with the
Project Domain `reg472.kt472.moyn-dev.net` (sidecar routing), under the Public DNS Zone `kt472.moyn-dev.net`
registered with the E2E Cloudflare token. The install's Auth App uses Let's Encrypt production. `R =
registry.kt472.moyn-dev.net`. The pushing client was `crane` v0.20.6 on the VM. The pulling Machine was `m472`,
`images:debian/13/cloud` in `sc2-kt-default` with Debian's `docker.io` 26.1.5.

| Step | Result | Evidence |
|---|---|---|
| 50a | PASS | A first deploy with `--no-hostname` took 34 s. Its `Changed:` listed the project, record, volume, Machine, attach, zot, config, htpasswd, unit and restart, plus the credential file. The record is `{"project":"reg472","machine":"registry","hostname":…,"volume":"sandcastle-registry-registry","pool":"default"}` and the volume carries `user.sandcastle.registry-data: sc2-kt`. The credential file is `600 root`. A later deploy with the hostname listed `tailnet hostname R`. |
| 50b | PASS | `Nothing changed.`, and the unit's start time stayed the same. |
| 50c | PASS | `ss -ltnp` shows only `127.0.0.1:5000` for `zot`. |
| 50d | PASS | `crane auth login` read the password from the credential file on stdin, and the push printed `sha256:5241ab6a…9676c`. The password matched no file under `/etc`, `/var/lib/sandcastle-registry`, `/root` or `/home` on the registry Machine, no journal line and no `status --output json` field. The htpasswd file is `640 root:zot` and holds a `$2a$` hash. The first push failed `MANIFEST_INVALID` on a Docker v2 schema 2 manifest. That was fixed by zot's `compat: ["docker2s2"]`, and the redeploy changed only the config and restarted the unit. |
| 50e | PASS, with a limit | On `m472`, `getent hosts R` returned `10.90.2.3`. `curl https://R/v2/` gave `200`, `ssl_verify_result=0`, a leaf for `R` and `*.R` from Let's Encrypt `YE1`, with no extra CA and no `insecure-registries`. With the containerd image store, `docker pull R/sandcastle/e2e-probe@sha256:5241…` printed `Downloaded newer image`. With Docker 26's classic image store, the same pull failed with `no basic auth credentials`, because zot answers `401` to a Docker `/v2/` ping when anonymous and authenticated policies are mixed (`pkg/api/authn.go`, Docker workaround). curl and crane read anonymously (`200`). |
| 50f | PASS | An unauthenticated `docker push R/sandcastle/e2e-probe:2` failed with `no basic auth credentials`. An anonymous `DELETE` of the manifest returned `401`, and an anonymous blob-upload `POST` returned `401`. |
| 50g | PASS | With the push credential, another manifest under tag `1` got `DENIED: requested access to the resource is denied`, and `crane digest R/sandcastle/e2e-probe:1` still returned `sha256:5241…`. Re-pushing the same manifest under `1` exited 0. A new tag `3` was pushed. `crane delete` with the push credential also got `DENIED`. |
| 50h | PASS | DoH at `cloudflare-dns.com` returned only `A 10.90.2.3` and no AAAA. The instance config holds no Machine Tunnel key. From a host on the internet that is not on the tenant tailnet, `curl https://R/v2/` exited 7 (no connection). |
| 50i | PASS | `destroy --yes` kept the volume and removed the record. The next deploy's `Changed:` named the record, the Machine and the attach, with no new volume. The Machine had a new boot id. `crane ls` listed `1` and `3`, and `docker pull …@sha256:5241…` on `m472` succeeded after `docker image rm`. |
| 50j | PASS | `--tenant e2emember` was refused with `this install has its registry already, in tenant kt (sc2-kt-reg472/registry)`, and `--machine registry2` with `tenant kt already runs the install's registry on reg472/registry`. No `registry2` instance exists. |
| 50k | PASS, after a fix | Status prints the address, unit, health, `Repositories: sandcastle/e2e-probe` and the credential file. JSON has `volumePresent: true` and `credential: true`. The first run had no `repositories`, because a nested single quote cut the catalog probe short. That is fixed and guarded by `TestRegistryProbesQuoteForBash`. |
| 50l | PASS | `destroy --yes --delete-data` left no volume, no record and `No registry is deployed on this install.` `incus list --all-projects` matched the list taken before the run. The explicit name's DNS record was gone a minute after the Machine was deleted. |

Not run: a pull from a client on the tenant tailnet. The `kt` sidecar on this VM is logged out of Tailscale. The
sidecar's listener on `10.90.2.3` that the Machines used is the one the tailnet reaches through the subnet route
(ADR-0037), but no tailnet client was exercised.

Cleanup: `sc project unset-domain reg472`, `sc project delete reg472`, `sc-adm public-dns-zone remove
kt472.moyn-dev.net`, `m472` deleted, the temporary hosts line, credential file, crane binary and crane's docker
auth entry removed. DoH then returned no record for `R`, `registry.reg472.kt472.moyn-dev.net` or
`*.reg472.kt472.moyn-dev.net`.

During the run, a command printed the first 16 characters of the disposable install's `e2eadmin` CLI token in
the operator's terminal.
