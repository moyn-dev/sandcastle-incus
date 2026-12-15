# Box caches: a git cache and Repository images

> Status: part A **decided and implemented** (2026-12-15, #394, ADR-0040): option 1, on by default, opt-out with
> `sc-adm kitchen deploy --git-cache=false`. Part B is **implemented** in #395; "What #395 decided differently"
> lists where it departs from this design. Words as in `kitchen/CONTEXT.md`.

A new Box takes 1 to 5 minutes. Almost all of it is phase 4, and almost all of phase 4 is the repository's own
`mise run setup`. The Box image's steps already take 0s. This document designs two caches:

- **A. The git cache:** bare mirrors on `/workspace`, updated first at every Launch, cloned from with `--reference`.
- **B. Repository images:** a Box image per repository, with the repository's setup already done, so a new Box
  starts where a relaunched Box starts (about 10s).

A covers part of B's win with no new image machinery. B covers everything: apt packages, Docker images, `node_modules`
and the clones. They combine: A makes B's builds fast and helps Launches that cannot use B.

## Measurements

Launch jobs on gutemine, phase 4 (`sc kitchen job show <n>`):

| Job | Repository | Phase 4 | Repo clone | `mise run setup` | What setup spends it on |
|---|---|---|---|---|---|
| 33 | moyn-dev/7os-home | ~235s | 8s | 211s | `home sync`: 8 GitHub siblings and 6 upstreams on `git.moyn.dev` (2.2 GB of `.git`), then mise (7s) and `npm ci` (12s) |
| 40 | moyn-dev/sandcastle-incus | ~180s | 7s | 156s | `scripts/kitchen-setup.sh`: apt for Incus (Zabbly) and Tailscale, ~100 dependent packages |
| 25 | moyn-dev/sandcastle-incus | ~48s | 8s | 28s | the same, on a warmer apt mirror |
| 27, 19, 18 | any | 9-11s total | | | a Launch of an existing Box: every step `already` |

Clone timings measured on Box `thieso2-7os-home-35` (git 2.53, `/home` on ZFS):

| Repository | Plain clone | `--mirror` (cache create) | Mirror `fetch` (cache update, nothing new) | Clone `--reference <mirror>` | `--reference --dissociate` |
|---|---|---|---|---|---|
| github.com/moyn-dev/7os (124 MB) | 6.2s | 6.6s | 0.8s | 1.6s | 2.4s |
| git.moyn.dev/…/fox, `--filter=blob:none` (311 MB) | **175s** | 444s (845 MB) | 0.4s | **3.7s** (also with `--filter=blob:none`) | not measured |

GitHub is fast. `git.moyn.dev` is the bottleneck: about 1.8 MB/s. The cache turns 175s into 4s.

## A. The git cache on `/workspace`

> Implemented as designed below, with these changes (`implementation-notes.md`, 2026-12-15): the mirror holds
> origin's branches and tags only, not `--mirror`'s every ref; a mirror that cannot be updated is made again; the
> helper removes unused mirrors itself instead of a Kitchen Cleanup rule; and the cache is **on by default**, not
> off. Then a `git` wrapper on the Box's `PATH` replaced the per-repository opt-in below ("Who calls it"), so no
> repository changes. `images/box/README.md`, "The git cache", describes the helper and the wrapper as built.

### Facts it rests on

- `/workspace` is the Launch Project's shared custom volume (`gutemine-moyn-boxes_workspace`, ZFS, 3.2 TB free). It is
  mounted read-write on **every** Box of the Launch Project, for every repository and every launcher.
- Every Box has the same login user, `moyn`, uid 2000. File modes cannot keep one Box out of another's files.
- The repository's clone is `box.sh`'s (step `repo`, `gh repo clone`). Siblings and upstreams are cloned by the
  repository's own setup, for 7os-home by `cmd/home` (`git clone --quiet [--filter=blob:none] [-c <credential>]`).
  `box.sh` cannot reach those clones except through the `git` on `PATH`.
- 7os-home keeps a credential in each upstream clone's `.git/config` (`credential.https://git.moyn.dev.helper`).

### Layout

```
/workspace/.kitchen/git/<host>/<owner>/<repo>.git    bare mirror (git clone --mirror)
/workspace/.kitchen/git/<host>/<owner>/<repo>.lock   flock: one updater at a time
```

The mirror's config holds the URL without user info, `gc.auto=0` and no credential. Credentials come from the
caller's environment only: the Box's `gh` credential helper for GitHub, `-c` arguments for other hosts.

### The helper: `kitchen-git-cache`

A new script in `box/bin/`, first on `PATH` like `gh`:

```sh
ref=$(kitchen-git-cache [-c <git config>]... <url>)   # prints the mirror's path, or nothing
git clone --reference-if-able "$ref" --dissociate <url> <dir>
```

1. Takes the lock (`flock -w 600`).
2. Without a mirror: `git clone --mirror <url> <tmp>`, then `mv` into place, so a half-made mirror is never seen.
3. With a mirror: `git fetch --prune` in it. This is the "update first" of every Launch.
4. Prints the path. On any failure it prints nothing and exits 0. A clone then runs as today, so the cache can
   only make a Launch faster, never stop it.

`--dissociate` copies the objects the clone needs into the clone, so a Box never depends on the cache afterwards.
It costs about 1s per 100 MB. Without it, the clone would use the mirror through `objects/info/alternates`, and a
mirror that another Box damages or prunes would break this Box's clone.

### Who calls it

`box/bin/git`, a wrapper first on the Box's `PATH`, calls it for every `git clone` of a network URL, and adds
`--reference-if-able "$ref" --dissociate` after `clone`. No repository changes.

| Clone | How it takes the cache |
|---|---|
| The repository (`box.sh` step `repo`) | `gh repo clone <slug> <dir>` as before: gh runs git from `PATH`, which is the wrapper |
| GitHub siblings and upstreams cloned by the repository's setup (7os-home's `cmd/home`) | Its full `git clone --quiet [-c <credential>]` goes through the wrapper; the `-c` reaches the helper too. A `--filter=blob:none` clone goes to origin as before: through the full mirror it cost more than it saved (see "Measured" below) |

This draft first had each repository opt in, and rejected the wrapper because it rewrites the arguments of every
program's git. The user decided for the wrapper (ADR-0040, decision 5). It rewrites only a clone it fully
understands and passes everything else to the real git untouched (`images/box/README.md`, "The git cache").

### The decision this needs: who may read the cache

Everything in `/workspace` is readable by every Box of the Launch Project. A private repository mirrored there
is readable by every launcher of every repository, also by one whom GitHub does not let read it. That breaks the
Kitchen's rule that GitHub decides access (`kitchen/CONTEXT.md`, "Access"). The same holds for the upstreams on
`git.moyn.dev`, which only Boxes with `GIT_MOYN_TOKEN` should read.

Options:

1. **Accept it per install.** `sc-adm kitchen deploy --git-cache` turns the cache on. The operator states that
   everyone who may launch in this Launch Project may read every repository the Boxes clone. This is true for a
   Launch Project that only the organization's own team uses. Smallest change.
2. **One cache volume per repository.** The Kitchen creates `gitcache-<owner>-<repo>` and attaches it only to that
   repository's Boxes. The volume still holds siblings and upstreams. It needs a Sandcastle change (`sc create
   --volume`), and it only narrows the problem.
3. **A caching git proxy outside the Boxes** (like Google's `goblet`). It checks each request with the requester's
   own token (`ls-remote` upstream), then serves the pack from its cache. It is the only option that keeps
   GitHub's access rules exactly. It is a new service.

Recommendation: option 1, off by default, for the first version. Option 3 if a Launch Project ever holds Boxes of
people with different access.

Decided (ADR-0040): option 1, **on by default**, because every Launch Project today is used by one team. Option 3
is the path if that changes.

### Other risks

- **Damage.** Any Box can write the mirrors. Objects are named by their hash, and a clone takes its refs from
  origin, not from the mirror, so a planted object cannot become part of a branch. A Box can delete or corrupt a
  mirror. `--reference-if-able` plus the fallback in the helper turns that into a slow Launch. `fetch.fsckObjects`
  in the clone catches a corrupt object.
- **Concurrency.** The lock serialises updates of one mirror. Clones read during an update. Git updates refs
  atomically, so a reader sees the old or the new refs.
- **Measured, 2026-12-15 (7os-home on gutemine).** The setup step took 296 s before the cache, 989 s on the first
  Launch with an empty cache, and 109 s and 121 s with the cache full. The partial clones of the read-only
  upstreams made the empty-cache Launch slow: their mirrors are full (`educa` 4.0 GB, `educa-notenverwaltung`
  925 MB, `fox` 849 MB, `sdui-monorepo` 727 MB), and `--dissociate` copied every blob into each Box. So partial
  clones bypass the cache. A partial mirror for them is possible, but a full clone through a partial mirror fails
  (`unable to read <blob>`, `cannot repack to clean up`), so it would need a second mirror per repository.
- **Disk.** Mirrors are full: `fox` is 845 MB as a mirror and 311 MB as a partial clone. 7os-home's set is about
  3 GB. `/workspace` has a quota of 3.2 TB. A Kitchen Cleanup rule can remove mirrors that no Launch has used for 30
  days (the helper touches `<repo>.git/kitchen-used`).

## B. Repository images

### Idea

After a Box of a repository is set up once, keep its disk as an image: `kitchen-repo-<owner>-<repo>`. A new Box of
that repository starts from this image instead of `kitchen-box-latest`. `box.sh` is idempotent, so the Launch
then only repairs: fetch and switch branch (1-2s), `mise run setup` with everything there (7os-home: `npm ci` 12s,
sandcastle-incus: apt `already`). Expected phase 4: 20-30s instead of 156-235s.

This uses what Sandcastle already has: `sc image save` (ADR-0019) and `sc create --image`. On ZFS, a Box from
an image is a clone of the image's dataset, so creating it takes seconds.

### Bake

A new Kitchen job, **bake**, for one repository:

1. Create `bake-<owner>-<repo>` from `kitchen-box-latest`, with the host access the repository's
   `kitchen-setup.toml` asks for.
2. Run phases 2 to 4 as a Launch of the repository's default branch (`<kind>` `repo`), with the Repository
   secrets, no personal jot token, and proxy `-`.
3. `box.sh generalize` (new verb), then stop the machine.
4. `sc image save bake-<owner>-<repo> kitchen-repo-<owner>-<repo>-<UTC time>`, move the alias
   `kitchen-repo-<owner>-<repo>` to it, delete the machine, keep the previous build for a rollback.

Building takes about the length of a slow Launch plus the image save (the Box image's save took 124s).

### `box.sh generalize`: what must not be in a Repository image

| Remove | Why |
|---|---|
| `~/.kitchen-setup/env`, `github-renewal`, `agent.env`, the GitHub token cache | the Launch's secrets and token |
| `user.name`, `user.email` in `~/.gitconfig` | the step `github` sets them only when unset, so a baked identity would sign every later launcher's commits |
| `~/.t3/userdata` (pairing, threads, sessions), keep `~/.t3/runtime` | another Box's T3 state |
| Claude Code and Codex sessions and their proxy config, shell history, jot's token | as above |
| `~/.kitchen-setup/ports-opened` | per-Box marker; the step `ports` runs again |

Host keys and `machine-id` are already renewed at first boot (ADR-0019). DHCP by MAC (step `dhcp`) holds.

What `generalize` cannot know: secrets that the repository's own setup wrote into the tree, like the credentials
7os-home keeps in its upstream clones' `.git/config`. Therefore:

### Who gets a Repository image

A Repository image may hold the Repository secrets. A Launch uses it only when this Launch would hand the Box the
same secrets, which means the launcher can write to the repository (`kitchen/CONTEXT.md`, "Repository secret").
Any other Launch uses `kitchen-box-latest`, as today. The image records a hash of the secret names and values in
its description. A change of a secret makes the image stale.

### When an image is stale

The Launch uses the image anyway when it exists. Being stale only costs time, because `box.sh` repairs. The
Kitchen bakes again, in the background:

- after the first successful Launch of a repository that has no image,
- when `kitchen-box-latest` moves (the image's description records the base image's fingerprint),
- when the default branch changes `kitchen-setup.toml` or `mise.toml` (hash in the description),
- when a Repository secret changes,
- otherwise once a day, from `kitchen-scheduler.timer`, for repositories launched in the past 14 days.

A Launch whose Box cannot be created from the Repository image falls back to `kitchen-box-latest` in the same
attempt loop that today asks for less host access.

### What #395 decided differently

`images/box/README.md`, "Repository images", describes what was built. It departs from the design above here:

- **A bake runs with the Kitchen's GitHub App alone.** It is no person's Launch: the App's installation token for
  the repository at write, with the siblings `[github] repositories` names that the installation reaches. So the
  daily bake needs nobody online. A Kitchen without an App, such as one on simulated GitHub, bakes nothing.
- **The secrets a bake sends are those the default branch's `kitchen-setup.toml` asks for**, as a writer's Launch
  gets them, not every value the repository has. The secrets hash must cover the set a Launch compares against.
- **The description records the repository's GitHub id and the siblings.** `repository=<id>`: two names can come
  to one alias (`a.b` and `a-b`), and a Launch uses an image only when the id is its own repository's.
  `siblings=<list>`: the image may hold clones of them, so a Launch uses it only when its own token reaches every
  one.
- **Bakes have a queue of their own.** Queue `bakes`, worker `kitchen-bake.service`, so a Launch never waits behind
  a bake. One bake per repository runs at a time.
- **The daily bake follows a writer's Launch that went well.** Each repository with such a Launch in the past 14
  days and no bake in the past 24 hours gets one. A reader's Launch and a failed one count for nothing.
- **`sc image alias` lists and moves aliases, not `sc incus`.** The Kitchen's Machine has no `incus` binary, so
  `sc incus image alias` and `sc incus query` failed there. `sc image alias list` and `sc image alias set` use the
  Incus API with the user's certificate, as `sc image save` does. The Box image's promote uses them too.
- **A Launch that cannot list the aliases starts from the Box image**, with one line in its log, instead of
  stopping.

### Alternative not chosen: copy a stopped template Box

`incus copy` of a stopped template instance is a ZFS clone with no publish step, so a refresh takes seconds, not
minutes. Sandcastle has no `sc copy`, and a copy carries per-machine state that `sc create` sets up: the scratch
volume, the `user.sandcastle.*` keys, DNS and the Machine Certificate. Worth revisiting if bakes become frequent.

## Open questions

1. A: which access option (1, 2 or 3)? Decided: option 1, on by default (ADR-0040).
2. B: does Incus on de01 clone image → instance with `zfs clone` for these images (`zfs.clone_copy` is unset, so
   the default `true` applies)? Measure `sc create --image kitchen-repo-…` once. Still open: the local Kitchen
   E2E uses the `dir` driver, which made a full copy in 32s.
3. B: the size of a 7os-home image, and whether the Kitchen's restricted certificate may run `sc image save` in the
   Launch Project. The certificate may: on the local Kitchen E2E it saved a 2.1 GB Box in 191s, and `sc image
   alias set`, `sc image alias list` and `sc image rm` work with it. The size of a 7os-home image is still open.
4. Both: should a bake also pull the Docker images the repository's compose files name? They are in the image then,
   which is most of a first `docker compose up`.
