# ADR-0034: Tenant Authorized Keys are published on a third `/.sc` volume

Date: 2026-12-11. Status: accepted (2026-12-11). Amends ADR-0022 (a third
`/.sc` volume, and one that is not a script layer) and ADR-0029 (where a
Shared Tenant's key set lives besides the profiles). Issue #232.

## Context

A Tenant's Machines authorize the Tenant Authorized Keys: the tenant's own
keys, every Tenant Member's keys and the key of the tenant's Kitchen. Until
now the set reached a Machine in two ways. Profiles bake it into cloud-init,
which runs once, so a changed set reaches new Machines only. For existing
Machines, `MachineSSHKeyReconciler` runs a script inside a Machine at login,
grant and revoke. It writes one Machine per project, on the assumption that a
project's Machines share `/home`, which has been false since `/home` became
machine-local. It also made `sc login` slow enough for a proxy to cut the
request.

A prototype on Incus 7.7 with Ubuntu 26.04 and OpenSSH 10.2 measured what a
shared volume can do:

1. A custom volume created with `initial.mode=0755` and `security.shifted=true`
   and attached `readonly=true` shows `0:0 755` for `/`, `/.sc` and `/.sc/keys`
   and `0:0 644` for a file written as root, in a container and in a VM. sshd's
   StrictModes accepts a key file there.
2. Adding the disk device to the default profile reaches a running container
   and a running VM at once.
3. The volume-file POST truncates and rewrites in place. During such writes 4
   of 40 SSH logins on a container and 9 of 40 on a VM were refused. A
   temporary file renamed over the target through the volume's SFTP endpoint
   (`custom_volume_sftp`) gave zero short reads in millions of reads.
4. Incus refuses a profile whose disk device names a volume that does not
   exist while an instance uses the profile.

## Decision

1. **A third volume, `sc-keys`, in every app project.** It is the third entry
   of `tenant.V2SCVolumes()`, so the create, profile-device and delete paths
   cover it with no code of their own. Machines mount it read-only at
   `/.sc/keys`. It is created with `initial.mode=0755`, root-owned, plus
   `security.shifted=true` on hosts with idmapped mounts. It is not a script
   layer: nothing sources it, and ADR-0022's payload rules do not apply to it.
2. **One key file per project, named after the login user.** The file
   `/.sc/keys/<login user>` is root-owned with mode 0644 and has the format of
   `tenant.AuthorizedKeys.File()`: a header with the sha256 of the body, then
   the key lines. Every app project of a tenant holds the same file, because
   every Machine of a tenant has one login user and one key set.
3. **Content is written only by a holder of the facts.** The set is derived
   from the infra project and the members' Personal Tenants. The admin CLI and
   the Auth App can read them. The tenant's restricted certificate cannot, so
   its commands (`sc payload-sync`, `sc update`, `sc fix`) create the volume
   and attach the device and never write the file. Read-only is a property of
   the mount. The Incus API lets the tenant's certificate write the volume, so
   a publication compares the whole file and overwrites whatever differs.
4. **One writer, and the write is a rename.** `writeKeyFile` in
   `internal/incusx/authorized_keys.go` is the only code that writes the
   volume. It writes a temporary file next to the target and renames it over
   the target through the SFTP endpoint. On a server without that endpoint it
   renames in the local pool directory when it can reach it. Without either it
   writes in place and the status says `in-place`. An AST test fails when any
   other code writes the volume or names it.
5. **Profile render and publication are one path.**
   `renderProfilesAndPublishKeys` is the only caller of the profile-pair
   writer. It derives the set once, creates missing `/.sc` volumes before the
   profile names them (fact 4), renders, and then publishes to every app
   project of the tenant, also when it rendered only some. Tenant create,
   project create, the Project Domain, member grant and revoke, the tenant's
   own keys and the Kitchen record all go through it.
6. **State is derived, never stored.** A publication reads each project's
   volume, writes the file only when its bytes differ, and reads it back. One
   failing project does not stop the others, and a rerun repairs the rest.
   `sc-adm tenant keys-sync [tenant...] [--check]` runs it on demand and
   reports each project as `current`, `stale`, `torn`, `missing-file`,
   `missing-device`, `missing-volume` or `unknown`.
7. **Nothing reads the volume yet.** This ADR covers the volume and its
   publication. sshd still reads only `~/.ssh/authorized_keys`, profiles bake
   the same keys as before, and `MachineSSHKeyReconciler` still runs. A
   publication failure is logged and does not fail the command that caused it.

## Consequences

- Granting, revoking or rotating a key costs one small file write per app
  project and touches no Machine.
- Existing installs get the volume, the device and the file from the commands
  they already run: `sc-adm update` re-renders every tenant's profiles, and
  each login, grant and revoke publishes. Running Machines see the mount at
  once.
- Until sshd reads the file, a revoke still depends on the per-Machine script.
  Two follow-up changes are planned: an sshd drop-in with
  `AuthorizedKeysFile .ssh/authorized_keys /.sc/keys/%u`, then profiles that
  bake only the tenant's own keys and the removal of the per-Machine script.
- The file is public-key material only. No secret is stored on `/.sc`, as
  ADR-0022 requires.
- A tenant can write its own `sc-keys` volume through the Incus API and so
  admit a key to its own Machines. The tenant has root on those Machines
  already. The next publication removes the edit.
- Two publications that run at the same time with different facts end with
  the file of whichever renamed last. The next publication, or `keys-sync`,
  corrects it. There is no lock.
- A project whose default profile Sandcastle did not render is left alone,
  as in the profile render. It is reported `missing-volume` until someone
  onboards it with `sc payload-sync`.
- App projects are listed by name and by project metadata, for the render
  too. A name prefix alone would publish tenant `acme`'s keys into the
  projects of tenant `acme-eu`.
- **Update the Auth App before the clients.** A CLI with this change creates
  `sc-keys` in a project on `sc fix`, `sc payload-sync` and `sc update`. An
  Auth App without it does not know the volume, and its project delete then
  fails with "Only empty projects can be removed" (measured against release
  0.27.0). The repair is to delete the `sc-keys` volume by hand or to update
  the Auth App.
- A login user rename leaves the old user's file on the volume. Nothing
  reads it once the user is gone.
