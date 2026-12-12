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
   A key line in which the parser finds no key, a signature name in place of
   the key type for example, counts as holding a listed key when any of its
   words is that key's data, so such a line cannot hide a revoked key. A
   line whose key was read is judged by that key alone, and a comment line
   is never a key line: the data of a listed key in a comment or an option
   removes nothing.

4. **Facts unreadable means no strip.** When a fact or the tombstone record
   cannot be read, no strip list is built and no Machine loses a line. The
   command says so.

5. **A grant to the same origin forgets the tombstone.** There is one
   tombstone per key and origin. Every render deletes the tombstones of keys
   that are granted again as what they were removed as: a member who is a
   member again, a key added again to the tenant's own, a Kitchen deployed
   again with its key. Without this, a key that was revoked, granted again
   and later replaced by a login would be stripped at the rotation, although
   a rotation removes no key. A grant from another origin keeps the
   tombstone. Two members can hold the same key; when one is revoked the key
   stays on the Machines, because the other still grants it, and the
   tombstone waits on no strip list. The day the other member's login
   replaces the key, nothing grants it and the next strip removes it. With
   one tombstone per key that revoke was lost. The render derives the set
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
   `REVOKED KEYS NOT CHECKED` beside the count of the file that was read. A
   symlink that leads nowhere is no file: sshd reads the files as the login
   user too and finds no key there.

8. **Order of a revoke.** Store the fact and the tombstone, publish, strip.
   The strip publishes once more before it enters a Machine and reports a
   project whose file it could not bring up to date. The revoke itself only
   warns when its publication fails.
   `sc-adm` strips synchronously and prints one row per Machine. The Auth App
   starts the strip detached and logs each row. One failing Machine does not
   stop the others.

   The strip is one exec per running Machine. It does not read the sshd
   setup, so its rows read `running` where `keys-migrate` shows a Machine
   Key State. While the tenant has no revoked key it enters no Machine.
   Each tenant of a detached run has eight minutes of its own. A run whose
   time is up enters no further Machine and leaves one line that counts the
   running Machines it did not ask. A script that is given up on after two
   minutes is cancelled.

   The facts are read again where time has passed. After each publication
   the strip derives the set once more and publishes again when it changed,
   three times at most: a grant stored during the write had published a
   newer set, and the older one must not stay over it. The strip list is
   built from the stored facts for every Machine, so a key granted while
   the run is on its way is on no later Machine's list.

9. **Catch-up.** `sc-adm tenant keys-migrate` strips on every running
   Machine. It cleans the Machines a revoke did not reach: stopped, restored
   from a snapshot, or made from an image that carried the key. `--check`
   counts and removes nothing. While the tenant has no revoked key the run
   only counts the unmanaged lines, and a Machine that cannot run the script
   gets a note on its row and fails nothing: such a Machine passed
   `keys-migrate` before the strip existed.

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
    at a login of a user who is allowlisted when the provisioning ends. The
    membership itself stays, so a return restores what was there.

    Whoever clears the fact reads the allowlist row again afterwards. A
    login can read the row, a removal can then run to its end, and the login
    clears the fact after the removal's last suspend. The second read sees
    the user off the list and suspends and strips once more. A suspend
    tombstones whatever it finds stored, also when the fact is already set.

    Only a failure to store the fact or a tombstone leaves the user listed.
    A Shared Tenant that stored its tombstones and then failed to render its
    profiles is reported on the page and in the activity log, and the
    certificate and the row are deleted all the same: the cause lies in that
    tenant, and it must not keep a user on the list.

13. **The per-Machine key write honours a removal.** That write
    (`ReconcileUserSSHKey`) is older than the Tenant Authorized Keys and
    stays, as the design says. It asked nobody whether a key was granted, so
    it could write a removed user's key back behind the strip. Two checks
    stop that. A device poll starts the write only for a user who is on the
    Login Allowlist at that moment; an approved login is valid for ten
    minutes, longer than a removal takes. And the write into a Shared Tenant,
    at a login and at a grant, asks first whether the key is still granted
    there: the user is on the Login Allowlist, their Personal Tenant does not
    carry the suspended fact, and a fresh read lists them as a member of the
    tenant. An answer that cannot be read counts as not granted.

    A login asks before every Shared Tenant, not once: the walk over a few
    dozen Machines took more than 100 s, and a removal or revoke that landed
    in between was followed by writes to the tenants not reached yet. After
    the write, a login and a grant ask once more for each tenant they wrote
    to and start a strip of those that no longer grant the key, because the
    removal's own strip may have passed a Machine before the write reached
    it. The allowlist row is part of the question because a user without a
    Personal Tenant has no suspended fact to read.

    The other choice was to write only keys the Shared Tenant's derived set
    authorizes. It was not taken: that set needs every other member's
    Personal Tenant to be readable, so one unreadable project would stop
    every member's key write, and a rotated key is in the set only after the
    login has stored it on the Personal Tenant, which orders two detached
    steps. The suspended fact is one read of the user's own project, and it
    is the first thing a removal writes.

14. **A leaving member is tombstoned from every record of their keys.** The
    keys on the member's Personal Tenant, the key in the Auth App's users
    table (what the per-Machine key write used; `sc-adm` has no access to it)
    and, when the Personal Tenant is gone, the member's section of the
    tenant's published key files. Deleting the Personal Tenant first is the
    natural order of an offboarding, and it used to leave nothing to
    tombstone. When no record holds a key the removal still happens and
    warns in capitals that no key of the member was revoked, with the two
    commands that find and remove one.

15. **Empty key list.** Cloud-init leaves `ssh_authorized_keys` out when the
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
- A per-Machine key write that was overtaken by a removal or a revoke
  leaves the key on the Machines of the one tenant it was writing to until
  the strip it starts afterwards has run. sshd on a Machine that reads
  `/.sc/keys` does not accept the key in that time. When that strip fails,
  or the Auth App stops before it, the next `keys-migrate` removes the key.
- A removed-keys record that cannot be parsed stops every strip of that
  tenant until a removal rewrites it. A removal keeps the entries it can
  read, warns about the rest and proceeds; a key that was only in the lost
  part shows as an unmanaged line from then on.
- `sc-adm tenant remove-ssh-key` records any key it is given, also one the
  tenant never held, and warns when it does. That is the way to remove a key
  found as an unmanaged line from every Machine.
- A resume does not write a user's key back into `~/.ssh` on Machines whose
  sshd does not read `/.sc/keys`. The user's next login does.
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

Measured again on 2026-12-12 after the fix round, in one throwaway project
with a Debian 13 container (mawk 1.3.4 20250131) and an Ubuntu 26.04
container (mawk 1.3.4 20260129). The strip was driven by the gated
`TestLiveRevokedKeys` with key files, not by a real revoke. No VM ran and no
SSH login was tried in this round.

- The strip removed the plain line of the tombstoned key and a line whose
  key type could not be parsed and which held the key's data (reported as
  found by its data).
- It kept and did not count as revoked a line of another key with the
  revoked data as its comment, a line of another key with the revoked data
  in an `environment=` option, and a commented line of the revoked key.
  The check and the strip agreed. A second strip removed nothing.
- Owner, mode and link count of `authorized_keys` were unchanged and no
  temporary file was left in `~/.ssh`.
- A dangling `authorized_keys2` symlink was taken for no file, the row had
  no `REVOKED KEYS NOT CHECKED`, and the link was unchanged.
- With the link's target a file only root can read, the row read
  `REVOKED KEYS NOT CHECKED` and still carried the counts and lines of
  `authorized_keys`.
- Not measured live: a link into a directory the login user cannot enter,
  the add path's allowlist check, the leaving member without a Personal
  Tenant, the publish re-check and the per-tenant time limit. Unit tests
  with fake Incus servers cover these.
