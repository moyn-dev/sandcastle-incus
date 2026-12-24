## Design: the Tools page (#576)

A fresh subagent reviewed the first draft and found four blockers and eight should-fix items. This version answers all of them. The review notes are at the end.

### Split

- **PR A** has parts 1 to 3: tools, Boxes, and models that wait for an update. It also has the per-lookup age and failure (the 14:30 UTC case), and the Box image's versions. It gets its own release.
- **PR B** has parts 4 and 5: image history and failed updates. It closes the issue.

### One reader, three doors

`box_changes::tools::overview(viewer, scope)` is read-only. It reads only the database and the cache: no Box, no `sc`, and no GitHub (with one exception under *Who sees what*). Three doors call it and get one JSON shape:

- the page `/tools`, named **Tools** in the navigation;
- `GET /api/cli/tools`, read by `sc kitchen tools [--others] [--json]`;
- the MCP tool `tool_versions`.

### Sources (no second release lookup)

**Newest release per tool.** This is #574's `latest::newest` over `Known::of_tools()`, the same table that `latest.tsv` and the preview read. The page also shows the release date:
- GitHub: `Release.published_at`.
- Node: `date` from `index.json`. `ReadVersions` returns the dates.
- npm and 1Password: `first_seen`, carried over each time the list is merged again, and labelled "found".

**Age and failure of each lookup.**
- New `answered_at` on `Releases`, `Listed` and `Branch`, with a serde default. It is set on a 2xx or a 304.
- `checked_at` keeps its meaning: the time of the last ask.
- Each tool row says, for example, "answer from 11:00 UTC". After a failure it says "lookup failed 14:30 UTC: npm registry (npm:t3) did not answer".
- The source is named when the cache is read, from the cache key, so entries that are already cached are named too. The stored strings do not change.
- `Health` gains `failures: [{source, error, checked_at}]`. `error` now carries its source, so the relaunch preview says which lookup failed.
- The `sc` label `GitHub:` and the sheet's label become "Lookups:".
- Skill packs show their newest release or branch head from the same `Known`.

**Box versions.**
- Taken from `box_states`: `tools`, `t3_running`, `t3_agents` and the plugin records.
- T3 shows installed and running, and flags them when they differ.
- Codex, Claude Code and agy also show "T3 runs X" when the running T3 keeps an older CLI (`t3_older_agents`). A Box counts as behind on either.

**Models that wait for an update.**
- New `BoxState.waiting_models: Option<Vec<…>>`. `box_state.py` reads `~/.t3/caches/*.json` and keeps only `{provider, version, checkedAt, models: [{slug, name, minVersion}]}`. It never keeps `auth`.
- A missing key in a file means none waits.
- `None` means the state was kept before this change, and the page says "not reported".
- Limits: at most 16 providers and 64 models, each string cut to 200 characters. A bad entry is dropped alone.
- The page shows the T3 cache's `checkedAt`, because T3 writes that file only when it starts or on Refresh.

**Box image versions.**
- `scripts/box-image.sh build` runs `mise ls --current --json` on the build Machine after `box.sh tools`. It then writes the build alias's description with `sc image alias set <build> <build> --description "kitchen-box-image tools=<mise>@<v>,…"`.
- Names and versions are checked against `[A-Za-z0-9:/._@+-]`, with no spaces or commas.
- `promote` still overwrites `kitchen-box-latest`'s description, so the Kitchen finds the build alias by fingerprint.
- The Kitchen reads `sc image alias list` and `sc image list --all` in the background: every 30 minutes beside the upstream refresh, and in `kitchen images:read`. It upserts the table `image_builds`.
- "In use" is the build whose fingerprint `KITCHEN_BOX_IMAGE` names, worked out when the page is read.
- A build from before this change says "versions not recorded for this build".

### Stored

**PR A** adds the table `image_builds`:
- `kind` (`box` or `repository`), `alias`, `fingerprint` (unique together with `kind`);
- `repository_id` and `base_fingerprint`, both nullable;
- `built_at`, `tools` (JSON, nullable);
- `first_seen_at`, `last_seen_at`, `gone_at`.

A row stays for 365 days after `gone_at`, so the history outlives `remove_unlaunched` and the build cleanup.

**PR B** adds two things:
- **Repository image rows.** A bake reads the bake Machine's `mise ls --current` before `generalize`. It writes `tools=<mise>@<v>,…` into its alias description, with no spaces, so the whole description still parses in an older `RepositoryImage::parse`. A test runs today's parser over the new description.
- **Failed updates.** `box_launch_changes.failed_updates` holds JSON, default `[]`. Each entry is `{tool, wanted, why, keeps}`, parsed from the Launch's stored (already redacted) `job_lines` in these exact shapes:
  - `!! <tool>: <want> <what>; keeps <have>`, from `box.sh` lines 402 and 502. The line is split at the first `": "` and the last `"; keeps "`. "none, it is not on this Box" becomes `null`.
  - `!! <tool>: no release known (<why>); keeps <have>`, from line 497.
  - T3's failed move, `did not answer … back on T3 <old>`, from line 2327.

  The tool bundle line and the other `!!` lines are not failed updates. The history row is written for a Box's first Launch too: `ended` looks the record up by machine when `begun` is `None`. It is also written for a Launch that ended with `Failure::Error`. The row keeps the history's limits (100 per Box, 365 days) and its cascade.

### Who sees what

- **Scope `mine` (the default).** `box_list::seen(viewer, View::Mine)`, with no GitHub.
- **Scope `others`.** The page's toggle `?boxes=others`, or `--others`. It adds the Dashboard's Others view through `box_list::seen(viewer, View::Others)`: GitHub is asked live, launcher-alone Boxes are hidden through `decide`, a failed answer hides the row and shows `github_error`, and a missing token is `GitHubTokenNeeded`, as on the Dashboard (the trip through GitHub, or a `428` for `sc`). Nothing reads `all_states()` for a person.
- **Counts.** "3 of 8 Boxes behind" counts only the rows shown.
- **Tools and the Box image.** Everyone signed in sees them; they are about no one.
- **A Repository image row** (PR B) is shown when the person launched a Box of that repository, or when `visibility::stored` holds an allow for that person and repository, which asks no GitHub. Otherwise it is hidden.

### Box states

| Box | Cells | Counted |
|---|---|---|
| Current | its versions | behind when older |
| Stopped / did not answer / not read for 15 minutes | its last known versions, marked "last known 3 h ago, stopped" | behind, marked last known |
| Never reported | "unknown" | apart, as "unknown" |

Each Box has the Dashboard's `RelaunchButton`, the #552 sheet, for whoever may reach it. The page does not poll.

### Tests

- **`tests/tools_page.rs`**:
  - a current Box, an outdated Box, a stopped Box and a never-reported Box;
  - `mine` against `others`, and a launcher-alone Box;
  - counts when a Box is hidden;
  - one failed lookup, named on its own tool alone;
  - `process::fake()` with no patterns, which proves the page runs no `sc`.
- **`tests/box_state_script.rs`**: the waiting models, with the real `python3`.
- **The doors**: a parity test of the page, `/api/cli` and MCP.
- **Go**: `sc kitchen tools`.
- **PR B**: a parser test with the exact `box.sh` lines, the bake's description, and an image history with a new build.
- **Browser**: 24 seeded Boxes, at desktop and phone width, in light and dark.

### Review notes

1. `checked_at` is set before each ask, so the age of the last good answer needed `answered_at`.
2. The source is named when the cache is read, not in the stored text, because cached entries would otherwise stay unnamed. The `GitHub:` label is fixed.
3. The first Launch of a new Box had no `Begun`.
4. The Repository image rule did not depend on scope. It now uses the stored access.
5. Others follows the Dashboard, a missing token included.
6. `waiting_models` is an `Option` and reads only the fields named above.
7. T3's own Codex is shown.
8. `sc image save` has no description, so `alias set` writes it.
9. The `tools=` value has no spaces.
10. The exact `!!` shapes are listed above.
11. The dates are kept when the lists are merged.
12. Skill packs are shown.
