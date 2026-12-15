# ADR-0040: a git cache on the Launch Project's /workspace volume, on by default

Date: 2026-12-15. Status: accepted (2026-12-15), amended the same day by
decision 5 (a `git` wrapper takes the cache for every clone). Issue #394.
Design: `docs/spec/box-caches.md`, part A.

## Context

A new Box takes 1 to 5 minutes, and most of that time is spent cloning. The
repository's own setup can clone many more repositories, some from slow hosts:
`git.moyn.dev` serves about 1.8 MB/s, so one 311 MB clone takes 175 s. A bare
mirror that is kept up to date turns that clone into a 4 s `git clone
--reference`.

The obvious place for the mirrors is `/workspace`, the Launch Project's shared
custom volume. Every Box of the Launch Project mounts it read-write, and every
Box has the same login user. Any Box can therefore read every mirror, including
the mirror of a private repository whose launcher GitHub would not let read
it. The Kitchen's rule is that GitHub decides access (`kitchen/CONTEXT.md`,
"Access"), and a shared cache bypasses that rule.

The design draft names three options:

1. Accept the shared volume for an install whose Launch Project only one team
   uses.
2. Give each repository its own cache volume, attached only to that
   repository's Boxes. This needs `sc create --volume`, and the volume still
   holds every sibling and upstream, so it only narrows the problem.
3. Run a caching git proxy outside the Boxes, such as Google's `goblet`. It
   checks each request against origin with the requester's own token and then
   serves the pack from its cache. It is the only option that keeps GitHub's
   access rules exactly. It is a new service.

## Decision

1. **Option 1.** The mirrors are bare repositories on `/workspace`, under
   `/workspace/.kitchen/git/<host>/<path>.git`. `box/bin/kitchen-git-cache` on
   the Box creates or updates them. A clone takes one as
   `--reference-if-able <mirror> --dissociate`, so the clone keeps nothing of
   the mirror afterwards.
2. **On by default.** `sc-adm kitchen deploy` writes `KITCHEN_GIT_CACHE=true`
   unless the operator passes `--git-cache=false`. The Kitchen hands every
   Launch the setting as `KITCHEN_GIT_CACHE=1|0` in `~/.kitchen-setup/env`.
   Every `git clone` on the Box takes the cache through `box/bin/git`
   (decision 5).
3. **Why.** Every Launch Project that exists today is used by one
   organization's team, and everyone who may launch there may read every
   repository the Boxes clone. For such a Launch Project the shared cache gives
   away nothing that the team does not already share. The operator states this
   at deploy, by leaving the default or by turning it off.
4. **The path beyond option 1 is option 3.** If a Launch Project ever holds
   Boxes of people with different access, the operator turns the cache off with
   `--git-cache=false`, and the replacement is a caching proxy that checks each
   request with the requester's token. Option 2 is not that path, because it
   only narrows the leak.
5. **A `git` wrapper, not an opt-in per repository.** `box/bin/git`, first on
   the Box's `PATH`, adds `--reference-if-able <mirror> --dissociate` to a
   `git clone` of a network URL when `KITCHEN_GIT_CACHE=1`, with the mirror
   from `kitchen-git-cache`. The step `repo` runs a plain `gh repo clone`,
   whose git is the wrapper. The first design had each repository opt in:
   `box.sh` called the helper for its own clone, and a repository's setup
   (7os-home's `cmd/home`) would call it for its siblings and upstreams. That
   needs a change in every repository, and most of the clone time is in those
   setups. The design draft rejected a wrapper because it rewrites the
   arguments of every program's git. The user decided for it, and the
   wrapper limits that risk with one rule: **anything it does not fully
   understand goes to the real git with its arguments as they were.** It
   rewrites only `clone`, with no option before `clone` other than `-c` and
   `-C`, only the clone options it lists, exactly one URL that is a network
   URL, and a target that is not there or is an empty directory. A partial
   clone (`--filter`) is not rewritten: the mirror is full, so it cost more
   than it saved (2026-12-15, `docs/spec/box-caches.md`). Everything
   else, every other command included, is an `exec` of the real git before
   any other work.

## Consequences

- A private repository mirrored on `/workspace` can be read by every launcher
  in the Launch Project. This is accepted per install, as described above.
- The cache can only make a Launch faster. The helper always exits 0. With no
  mirror to offer (cache off, origin down, the lock held for too long, a URL
  it does not cache), the clone proceeds as before.
- A mirror's config holds no credential and no user info. Credentials come only
  from the caller's `-c` arguments or the caller's own git config.
- Any Box can damage a mirror. A clone takes its refs from origin and copies
  the objects it needs (`--dissociate`), so damage costs a slow Launch, not a
  broken one. The helper rebuilds a mirror that cannot be updated.
- Every program on the Box that runs `git clone` (an agent, a package
  manager, a person) gets the mirror, also for repositories that no
  repository's setup names. Those mirrors land on `/workspace` too, readable
  by every Box of the Launch Project, as decision 3 accepts.
- The wrapper can still break a clone that git alone would run: a clone with
  the mirror that fails is run once more without it, but only into a target
  that was not there before, so the wrapper never deletes what it did not
  make. Into an existing empty directory, the failure is git's.
- The wrapper must never run itself. It takes the next `git` on `PATH` after
  its own place, so two copies on `PATH` do not run each other, and it steps
  aside at once under `KITCHEN_GIT_WRAPPED=1`, which the helper and the clone
  it runs get.
- The helper removes mirrors that no Launch has used for 30 days. The Kitchen's
  Cleanup does not mount `/workspace`, so it cannot do this.
