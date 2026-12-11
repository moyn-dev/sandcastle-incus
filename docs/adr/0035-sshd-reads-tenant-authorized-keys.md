# ADR-0035: sshd reads the Tenant Authorized Keys from `/.sc/keys`

Date: 2026-12-11. Status: accepted (2026-12-11). Amends ADR-0034 (decision 7:
the volume now has a reader). Issue #232.

## Context

ADR-0034 publishes the Tenant Authorized Keys as one key file per app project
on the `sc-keys` volume, mounted read-only at `/.sc/keys`. Nothing read it.
This ADR makes sshd read it, on new Machines and on the ones that exist.

Measured on Incus 7.7 with `images:ubuntu/26.04/cloud` (OpenSSH 10.2) and
`images:debian/13/cloud` (OpenSSH 10.0):

1. Both images include `/etc/ssh/sshd_config.d/*.conf` before any other
   directive and set no `AuthorizedKeysFile` of their own. The service is
   `ssh.service` on both.
2. A `Match User` block in a drop-in ends with that file. A probe drop-in
   `60-*.conf` placed after ours set two global directives. Both reached
   `root`, and `sshd -T -C user=root,host=x,addr=127.0.0.1` still showed the
   default `AuthorizedKeysFile`. For the login user only that one line
   differed.
3. On an Ubuntu 26.04 VM, sshd served about 1.5 s before the agent mounted
   `/.sc/keys`. Logins with a key that is only on the volume were refused in
   that window, and the failures cost the client OpenSSH's PerSourcePenalties,
   a lockout of 16 s. Debian 13 showed no window. A unit drop-in whose
   `ExecStartPre` polls `mountpoint -q /.sc/keys` removed the refusals on both
   images. With the device removed, sshd started after the full wait and a
   key in `~/.ssh/authorized_keys` logged in.
4. `systemctl show ssh.service -p StateChangeTimestamp` moves when the
   service starts and when it reloads.
5. A volume without idmapped mounts shows a file written after the attach as
   `65534:65534`. StrictModes refuses it.

## Decision

1. **A drop-in scoped to the login user.**
   `/etc/ssh/sshd_config.d/50-sandcastle-keys.conf` holds a
   `Match User <login user>` block with
   `AuthorizedKeysFile .ssh/authorized_keys .ssh/authorized_keys2 /.sc/keys/%u`.
   `root` and every other unix user keep sshd's default, so a file planted on
   the volume under another name is never read. This deviates from the
   issue's unscoped `%u` directive, as the adversarial review asked. A value
   in a Match block also overrides a global `AuthorizedKeysFile` from any
   other file.
2. **`.ssh/authorized_keys2` stays.** OpenSSH's default lists it, and this
   change removes nothing that logs in today. `~/.ssh` comes before the
   volume.
3. **sshd waits for the mount, for a bounded time.**
   `/etc/systemd/system/ssh.service.d/50-sc-keys-wait.conf` adds
   `ExecStartPre=-/bin/sh -c '…'`, which polls `mountpoint -q /.sc/keys` 300
   times, 0.1 s apart. After 30 s without the mount it prints
   `sc-keys: /.sc/keys not mounted after 30s, starting sshd anyway` and sshd
   starts. The leading `-` makes systemd ignore a failing wait. Containers
   and VMs carry the same file.
4. **One definition.** `tenant.SSHDKeysSetup` holds the two files, the check
   script and the apply script. Cloud-init, `sc fix --only authorized-keys`
   and `sc-adm tenant keys-migrate` render from it.
5. **New Machines get it from cloud-init.** The profile's user-data and the
   Dev Image user-data write both files and then run
   `systemctl daemon-reload` and, after `sshd -t`,
   `systemctl try-reload-or-restart ssh`. An sshd that refuses the
   configuration loses the drop-in again. A `--bare` Machine gets nothing:
   it has no login user and no sshd. A Dev Image Machine renders its own
   user-data from the project's profile and carries the setup exactly when
   that profile does, because a profile from an older release belongs to a
   project that may have no `sc-keys` device.
6. **One state per Machine: `tenant.MachineKeyState`.** A Machine is in the
   first state that applies:

   | State | Meaning |
   |---|---|
   | `mount-missing` | nothing is mounted at `/.sc/keys` |
   | `not-installed` | the drop-in or the wait is absent, or is not the one this release writes |
   | `installed-not-effective` | both files are there and sshd or systemd does not use them |
   | `file-missing` | the volume holds no key file for the login user |
   | `file-refused` | StrictModes refuses the file's owner or modes, or the login user cannot read it |
   | `effective` | a key in the published file logs in |

   Three more states are not read from inside the Machine: `stopped`, `bare`
   and `unknown` (the check could not run). `sc fix`, the fleet step and
   `sc connect` report the same enum.
7. **`mount-missing` comes first, and the setup is never installed without
   the mount.** The wait would hold every sshd start for 30 s in a project
   that has no volume. The repair of that state is the operator's Key
   Publication, not the Machine's fixup.
8. **"Effective" is asked, not assumed.** The check runs
   `sshd -T -C user=<login user>,host=x,addr=127.0.0.1` and compares the
   resolved value. It runs the same for `root`, which must not see
   `/.sc/keys`. It asks systemd whether the loaded `ExecStartPre` holds the
   wait. When the service is active, it compares the drop-in's modification
   time with the service's `StateChangeTimestamp`, which catches an apply
   that stopped between the write and the reload. It walks owner and modes
   from the key file up to `/`, as StrictModes does, and reads the file as
   the login user.
9. **State is derived from the Machine and stored nowhere.** There is no
   marker file and no instance config receipt. `sc image save` and a
   snapshot restore carry files, so a marker would lie.
10. **The apply writes no key and removes none.** It runs `sshd -t` before
    any change and writes nothing when that already fails. It moves each
    file into place whole, reloads systemd and sshd, and removes the drop-in
    again when sshd refuses it. It finds the service as `ssh.service` or
    `sshd.service`. It then runs the check. It exits non-zero only when the
    setup itself is not in effect afterwards. A missing mount or key file is
    the publication's to repair and is reported, not failed.
11. **`sc-adm tenant keys-migrate [tenant...] [--check]` is the fleet
    step.** No tenant named means every tenant of the install. It publishes
    first, as `keys-sync` does, then runs the check on every running Machine
    of every app project through Incus exec and applies where the state is
    `not-installed` or `installed-not-effective`. Stopped and bare Machines
    are listed and do not fail the run. One failing Machine does not stop the
    others. `--check` publishes and installs nothing and exits non-zero when
    a project is not current or a Machine is in any state but `effective`,
    `stopped` or `bare`.
12. **No second mechanism for hosts without idmapped mounts.** Such a host
    is reported as `file-refused` with the owner in the detail. Keys in
    `~/.ssh/authorized_keys` keep working there.
13. **`sc connect` names the cause of a refused key.** When ssh ends with
    `Permission denied (publickey…`, the CLI asks the Machine for its state
    over the tenant's restricted Incus API and prints the state and the
    repair command. It says nothing when it cannot ask.

## Consequences

- The change is additive. Profiles bake the full key set, the per-Machine
  key script (`MachineSSHKeyReconciler`) still runs at login, grant and
  revoke, and nothing is removed from any `~/.ssh/authorized_keys`. A revoke
  therefore still depends on that script. Stripping is a follow-up change.
- Migration order for an existing install: update the Auth App, run
  `sc-adm tenant keys-sync`, then `sc-adm tenant keys-migrate`, then
  `keys-migrate --check` until it exits 0. A stopped Machine is set up by a
  later run or by `sc fix <machine> --only authorized-keys`.
- `keys-migrate --check` runs a read-only script as root in every running
  Machine of the tenant.
- A login user whose name is not a plain unix name gets no setup: no Match
  pattern can carry it safely. Such a Machine boots as before, and `sc fix`
  names the reason.
- A Machine whose image sets `AuthorizedKeysFile` in an earlier Match block
  for the same user reports `installed-not-effective`. sshd keeps the first
  value, and the apply cannot change that.
- The fixup handles an image whose unit is `sshd.service`. Cloud-init is
  rendered for `ssh.service`, as the rest of the cloud-init document is
  written for the Debian family.
- A Machine that loses the `sc-keys` device waits 30 s at every sshd start.
  The check then reports `mount-missing`.
- The reload comparison has a resolution of one second. The apply writes
  before it reloads, so a completed apply never reads as interrupted.
- The first `sc connect` after a refused key costs one Incus exec in the
  Machine, bounded to 15 s.
