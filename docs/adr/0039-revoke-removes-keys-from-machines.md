# ADR-0039: a revoke removes the key from every Machine

Date: 2026-12-11. Status: accepted (2026-12-11). Builds on ADR-0034 and
ADR-0035. Issue #232.

## Context

ADR-0034 publishes the Tenant Authorized Keys on the `sc-keys` volume and
ADR-0035 makes sshd read them. A revoke took effect there at once. It did not
take effect in `~/.ssh/authorized_keys`, which sshd reads first:

- Every Machine is created with the full key set baked in by cloud-init.
- `RevokeUserSSHKey` deleted a marker block that the per-Machine key write
  leaves, on one running Machine per project. Baked lines carry no marker.

So a member who was revoked kept logging in to every Machine of the tenant.

An earlier design stripped every line that was not in the current set. It
needed proof that a file was complete before it could touch it, because a
wrong set would lock people out. This design does not need that proof.

## Decision

1. **Tombstones.** Every removal of a key records the key on the tenant's
   infra project, under `user.sandcastle.v2.removed-keys`
   (`tenant.RemovedKeys`): the key material, what it was granted as
   (`tenant`, `member <name>`, `kitchen`) and when. The tombstone is stored
   with the same project write that removes the fact. Four paths write one:
   a member revoke, an allowlist removal, a Kitchen destroy and
   `sc-adm tenant remove-ssh-key`. A login that replaces a user's key writes
   none.

2. **The strip rule.** A line is removed from a Machine only when its key is
   tombstoned and the current derived set does not authorize it. The list is
   built in one place, `AuthorizedKeys.StripList`, as tombstones minus the
   set. Removing a key that nothing grants cannot lock anyone out, so the
   strip runs on every running Machine, a shared `/home` included.

3. **Three guards keep a granted key.** The strip list never holds a key of
   the set. The script also receives the set and keeps every line whose key
   is in it. The script reads the key file mounted at `/.sc/keys` and keeps
   a listed key that the file still holds. Such a key is reported as still
   present, because sshd accepts it from that file: either it was granted
   again while the strip was on its way, or the publication failed.
   The set and the script read a key out of a line by the same rule
   (`tenant.SSHKeyMaterial`): options before the key are skipped as sshd
   skips them, so a key stored with options still protects its plain line.
   A line whose parsed key is not in the set and that holds the data of a
   listed key as any word counts as holding that key, so a line this parser
   reads differently from sshd cannot hide a revoked key.

4. **Facts unreadable means no strip.** When a fact or the tombstone record
   cannot be read, no strip list is built and no Machine loses a line. The
   command says so.

5. **A grant forgets the tombstone.** Every render deletes the tombstones of
   keys the set authorizes again. Without this, a key that was revoked,
   granted again and later replaced by a login would be stripped at the
   rotation, although a rotation removes no key. The render derives the set
   for this from the project as it reads it for the update, not from the
   facts it started with, so it cannot delete a tombstone that a revoke
   stored in between.

6. **The bound.** The record holds at most 128 tombstones
   (`tenant.MaxRemovedKeys`), about 100 kB of RSA-4096 keys. Past the bound
   the oldest tombstone is dropped and the command warns with its
   fingerprint. A Machine that still carries that key is no longer cleaned.
   `keys-migrate --check` reports the key there as an unmanaged line.

7. **The script.** One generator, `tenant.KeyStrip`, renders a check script
   and a remove script for `~/.ssh/authorized_keys` and
   `~/.ssh/authorized_keys2` of the login user. The exec starts as root and
   drops to the login user with `runuser` before it touches a file: `~/.ssh`
   belongs to that user, who could swap a file for a symlink while root
   follows it. A line matches by key
   material, wherever it stands and whatever options it carries. The rewrite
   goes to a temporary file in the same directory, which gets the owner and
   mode of the original and is renamed over it. The directory is locked with
   `flock` against a second strip and against the per-Machine key write. The
   lists travel on standard input, because a full record is longer than one
   exec argument may be. The script names a key by fingerprint and comment,
   never by its data, and ends with
   `revoked-keys: present=N removed=N unmanaged=N`. It exits non-zero when a
   file could not be read or rewritten, and the Machine's row then reads
   `REVOKED KEYS NOT CHECKED` instead of a count.

8. **Order of a revoke.** Store the fact and the tombstone, publish, strip.
   The strip publishes once more before it enters a Machine and reports a
   project whose file it could not bring up to date. The revoke itself only
   warns when its publication fails.
   `sc-adm` strips synchronously and prints one row per Machine. The Auth App
   starts the strip detached with a timeout of eight minutes and logs each
   row. One failing Machine does not stop the others.

9. **Catch-up.** `sc-adm tenant keys-migrate` strips on every running
   Machine. It cleans the Machines a revoke did not reach: stopped, restored
   from a snapshot, or made from an image that carried the key. `--check`
   counts and removes nothing.

10. **A count beside the state.** A Machine row keeps its Machine Key State
    (ADR-0035) and gains a revoked-keys report. The two vary independently:
    an `effective` Machine can hold a revoked key and a `not-installed` one
    can be clean. A state per combination would multiply the enum.
    `MachineKeyStatus.Settled` is the one place that reads both.

11. **Unmanaged lines.** A key line that is neither in the set nor
    tombstoned is counted and named by fingerprint. It is never removed.
    These are hand-added keys and keys revoked before tombstones existed.

12. **Allowlist removal suspends.** Taking a user off the Login Allowlist
    writes `user.sandcastle.v2.suspended` on the user's Personal Tenant. The
    derivation skips a suspended member. Every Shared Tenant that lists the
    user tombstones the user's keys, publishes and strips. The allowlist row
    is deleted after that, so a failure leaves the user listed and the admin
    repeats the removal. A login ends a suspension, and until the row is
    deleted the user can log in. So the user is suspended once more after the
    row is gone. The fact is cleared when the user is allowlisted again, and
    at a login of a user who is allowlisted when the provisioning ends. The membership itself stays, so
    a return restores what was there.

13. **Empty key list.** Cloud-init leaves `ssh_authorized_keys` out when the
    set is empty. An empty list item is a null, fails schema validation and
    ends "degraded done" (measured on Ubuntu 26.04).

## Consequences

- A revoked member's key stops working on every running Machine within the
  run of the revoke command. On stopped Machines it works again after a
  start, until the next `keys-migrate`.
- Profiles still bake the full set, and the per-Machine key write stays.
- An allowlist removal no longer touches the Machines of the user's own
  Personal Tenant. The user's key keeps working there, as it did before.
- `sc-adm tenant set-ssh-key` and a Kitchen redeploy replace keys without a
  tombstone. They are replacements, like a login rotation.

## Limits

- **Keys a member rotated out stay.** A user has one key at a time, and a
  login that replaces it writes no tombstone, so that a second laptop keeps
  working on the Machines that carry its key. When that member is revoked,
  only the key they hold at that moment is tombstoned. An older key that is
  still in a Machine's `authorized_keys` keeps logging in and is reported as
  an unmanaged line. Several keys per user is an open owner decision
  (#232); until then, check the unmanaged lines after revoking a member.
- A login's background key write that started before a revoke can put the
  key back into a Machine after the strip. The next `keys-migrate` removes
  it.
- A removed-keys record that cannot be parsed stops every removal and every
  strip of that tenant until an operator repairs or unsets
  `user.sandcastle.v2.removed-keys` on the infra project.
- `sc-adm user delete` deletes the certificate and no key. Revoke the user
  from their tenants first.
- A member with `sudo` could have planted another key or a second account.
  A strip removes the keys Sandcastle granted, nothing else. The unmanaged
  count is the hint.
- An open SSH session survives a revoke.
- `cloud-init clean` followed by a reboot bakes the profile's set again. The
  profile no longer holds the revoked key after the render.
- A Machine restored from a snapshot taken before the revoke carries the key
  until the next `keys-migrate`.

## Verification

Measured on 2026-12-11 on Incus 7.7, in one throwaway project with an Ubuntu
26.04 container and VM and a Debian 13 container (mawk on all three). Three
throwaway keys were baked by cloud-init. One was tombstoned, one stayed
granted, one was tombstoned and granted. A fourth was added by hand.

- The strip ran as the login user on all three images. Two later changes to
  the awk parser (only `\"` is an escape; a listed key is also found by its
  data) were made after the throwaway project was deleted and ran only in
  the unit tests, with gawk.
- Before the strip all four keys logged in on every Machine.
- After the strip the tombstoned key was refused on every running Machine.
  The other three logged in. Owner, mode and link count of the files were
  unchanged. The key was also removed from an `authorized_keys2` line with
  `command="…",from="x AAAA… y"` options and from inside an old marker
  block.
- A fourth Machine was stopped during the strip. After its start the
  tombstoned key logged in. The next strip removed it.
- The check reported the hand-added key as unmanaged by fingerprint and
  removed nothing. A second strip removed nothing.
- With the tombstoned key still in the published file, the strip kept its
  line and reported it as still present. After a publication without the
  key the next strip removed it.
- An `authorized_keys2` that was a symlink to a file only root can read was
  not followed. The Machine's row read `REVOKED KEYS NOT CHECKED` and the
  target was unchanged.
- A Machine created without `ssh_authorized_keys` ended cloud-init with
  `status: done` and no errors.
