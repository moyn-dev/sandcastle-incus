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
   cover it with no code of their own. Each entry names its `Creator`:
   `sc-platform` and `sc-local` may be created by any certificate that
   reaches the project, `sc-keys` by a fact holder only (decision 3).
   Machines mount it read-only at
   `/.sc/keys`. It is created with `initial.mode=0755`, root-owned, plus
   `security.shifted=true` on hosts with idmapped mounts. It is not a script
   layer: nothing sources it, and ADR-0022's payload rules do not apply to it.
2. **One key file per project, named after the login user.** The file
   `/.sc/keys/<login user>` is root-owned with mode 0644 and has the format of
   `tenant.AuthorizedKeys.File()`: a header with the sha256 of the body, then
   the key lines. Every app project of a tenant holds the same file, because
   every Machine of a tenant has one login user and one key set.
3. **Only a holder of the facts creates the volume, attaches it and writes
   it.** The set is derived from the infra project and the members' Personal
   Tenants. The admin CLI and the Auth App can read them, and they create the
   volume and its device in the profile render and in the publication. The
   tenant's restricted certificate cannot read the facts, and its commands
   (`sc payload-sync`, `sc update`, `sc fix`) do none of the three. They
   could not write the file anyway, and they run from a CLI that can be newer
   than the Auth App: an Auth App that does not know the volume cannot delete
   a project that holds it (see the rollout note under Consequences). The
   payload onboarding of `sc-adm tenant payload-sync` shares that code and
   leaves `sc-keys` alone too.
4. **One writer, and the write is a rename.** `writeKeyFile` in
   `internal/incusx/authorized_keys.go` is the only code that writes the
   volume. It writes a temporary file next to the target and renames it over
   the target through the SFTP endpoint. On a server without that endpoint it
   renames in the local pool directory when it can reach it. Without either it
   writes in place and the status says `in-place`. An AST test fails when any
   other code writes the volume, deletes from it or names it.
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
   reports each project as `current`, `stale`, `torn`, `extra-entries`,
   `missing-file`, `missing-device`, `missing-volume`, `unknown` or
   `facts-unreadable`.
7. **Nothing reads the volume yet.** (Amended by ADR-0035: sshd now reads
   it, after `~/.ssh/authorized_keys`.) This ADR covers the volume and its
   publication. sshd still reads only `~/.ssh/authorized_keys`, profiles bake
   the same keys as before, and `MachineSSHKeyReconciler` still runs. A
   publication failure does not fail the command that caused it. It is a
   `WARNING:` line on stderr with the repair command, so the operator of the
   admin CLI sees it without `--verbose` and the Auth App writes it to its
   journal.
8. **A fact that cannot be read aborts the publication.** A Tenant Member
   whose Personal Tenant does not exist has no keys, as before. Any other
   failure to read a member's Personal Tenant, and a Kitchen record that does
   not parse, mean the set is unknown. A file written from the rest would drop
   a key that is still granted, and once sshd reads the file that is a
   lockout. So the publication writes nothing for that tenant, every project
   is reported `facts-unreadable` with the cause, and the file on each volume
   stays as it is. The profile render is not stopped: it bakes the keys that
   could be read, as it did before the volume existed, and the next render
   corrects it.
9. **The publisher owns the whole volume.** The Incus API lets the tenant's
   restricted certificate write the volume. A file named after another unix
   user, `root` for example, would be that user's key file once sshd reads
   `/.sc/keys/%u`, and it would survive every revoke. So a publication
   compares the whole key file and overwrites whatever differs, and it deletes
   every other entry of the volume, directories with their content. An entry
   under the key file's name that is not a regular file is deleted before the
   write. `--check` reports such a project as `extra-entries`, names the
   entries and deletes nothing.
10. **A `sc-keys` device that differs is replaced.** A publication sets the
    default profile's `sc-keys` device to the rendered one when it is missing
    or differs, for example when it lacks `readonly`. A default profile that
    Sandcastle did not render is never changed.

## Consequences

- Granting, revoking or rotating a key costs one small file write per app
  project and touches no Machine.
- Existing installs get the volume, the device and the file from the commands
  they already run: `sc-adm update` re-renders every tenant's profiles, and
  each login, grant and revoke publishes. Running Machines see the mount at
  once.
- Until sshd reads the file, a revoke still depends on the per-Machine script.
  (ADR-0035 adds the sshd drop-in. The revoke still depends on the script.)
  Two follow-up changes are planned: an sshd drop-in with
  `AuthorizedKeysFile .ssh/authorized_keys /.sc/keys/%u`, then profiles that
  bake only the tenant's own keys and the removal of the per-Machine script.
- The file is public-key material only. No secret is stored on `/.sc`, as
  ADR-0022 requires.
- A tenant can write its own `sc-keys` volume through the Incus API and so
  admit a key to its own Machines. The tenant has root on those Machines
  already. The next publication removes the edit, and every file the tenant
  added.
- Two publications that run at the same time with different facts end with
  the file of whichever renamed last. The next publication, or `keys-sync`,
  corrects it. There is no lock.
- Deleting every foreign entry also removes the temporary file of a
  publisher that died between create and rename. It can remove the temporary
  file of a second publisher that is still at work. The key file is safe in
  both cases: a rename puts a fully written file in place or fails and
  leaves the target as it was. A publication deletes only the entries it saw
  when it started, and a publisher whose temporary file is gone at chmod,
  chown or rename writes it again, up to three times.
- A project whose default profile Sandcastle did not render is left alone,
  as in the profile render. It is reported `missing-volume` until the
  operator creates the `sc-keys` volume there. The publication then writes
  the file, and the device stays the operator's to add.
- Projects that only a tenant's CLI has touched since this change have no
  `sc-keys` volume. They get it from the next profile render or publication:
  `sc-adm update`, a login, a grant, a revoke or `sc-adm tenant keys-sync`.
- App projects are listed by name and by project metadata, for the render
  too. A name prefix alone would publish tenant `acme`'s keys into the
  projects of tenant `acme-eu`.
- **Rollout: update the Auth App before the admin CLI.** An Auth App without
  this change does not know the volume, and its project delete fails with
  "Only empty projects can be removed" once a project holds `sc-keys`. The
  failed delete has by then removed the project's other volumes (`home`,
  `workspace`, `sc-platform`, `sc-local`). Measured twice on 2026-12-11 on
  one install whose Auth App predates this change (release 0.27.0 at the
  first measurement). A tenant's CLI can no longer cause this, whatever its version, because it
  does not create the volume. The admin CLI still can, with `sc-adm update`,
  `sc-adm tenant keys-sync` and every command that renders a profile. The
  repair is to remove the `sc-keys` device from the default profile, delete
  the volume by hand and delete the project again, or to update the Auth App.
- A login user rename leaves the old user's file on the volume until the
  next publication, which deletes it as a foreign entry.
