# #468 workstream B: the Dashboard per provider and through a T3 failure

Run on 2026-12-19 on a Kitchen Box with 32 cores (load average 200 to 237 throughout). Tested branch: `issues/468-dashboard-t3`.

## Why a busy Box lost T3 while its activity kept reporting

Measured with `t3.sh` run directly on this Box (no `sc connect` overhead), run 4 times each, alternating:

| Script | Wall time | Over the 15 s budget |
|---|---|---|
| main: the three `t3` calls one after another | 17.05, 9.78, 20.68, 7.84 s | 2 of 4 |
| this branch: the three calls at once | 9.48, 5.26, 7.08, 7.96 s | 0 of 4 |

One `t3` CLI call (a Node cold start) took 2.8 to 5.1 s. The activity sampler (`activity.py`) is one `python3` with a 20 s budget and does not start `t3`, so it kept answering while both T3 reads (`/boxes/{m}/t3` for the card's status, and the `t3-attention` tick) timed out. That gives the reported card: "T3 unavailable" and "threads stale", next to live tokens, tool calls, errors, a last command and a prompt.

I could not inspect the Box from the original report. The mechanism is reproduced on this Box. One other cause was checked and ruled out: `t3::parse` returns nothing when a thread lacks a string `id`, `title` or `status`, but every thread T3 0.1.13 returned here had all three.

## Results per combination (feature tests, `kitchen/tests/dashboard_attention.rs`)

Each Box's home holds the native fixtures of `kitchen/tests/fixtures/activity/` for its agents, plus `t3-providers.sql` when the agents run through T3. The real `activity.py` reads that home, and its output goes through the sampler into the row status.

| Box | T3 | Thread states (row status) | Agent per thread | Native agents in `activity.total` | Tiles: waiting / working | Main (before) | Branch |
|---|---|---|---|---|---|---|---|
| Claude Code only | healthy | waiting | `claude` | `claude` | 1 / 0 | pass | pass |
| Codex only | healthy | working | `codex` | `codex` | 0 / 1 | pass | pass |
| agy only | healthy | settled | `agy` | `agy` | 0 / 0 | **fail**: `antigravity` | pass |
| all three | healthy | waiting, working, settled | `claude`, `codex`, `agy` | all three | 1 / 1 | **fail**: `antigravity` | pass |
| all four Boxes together | healthy | | | | 2 / 2, 4 running | **fail** | pass |
| all three | read fails after a good read, 90 s | the last 3 threads, `stale: true`, `observed_at` of the good read | kept | kept, not stale | 0 / 0, 0 running | **fail**: `observed_at` null, no threads | pass |
| all three | answers again | fresh threads, new `observed_at` | kept | kept | 1 / 1 | **fail** (see above) | pass |
| all three | read 46 s old, no new tick | the 3 threads, `stale: true` | | | 0 / 0 | **fail**: no threads | pass |
| all three, direct (no T3 database) | never answered | `{observed_at: null, stale: true, threads: []}` | | all three, not stale | 0 / 0 | pass for threads and tokens | pass |
| t3.sh with stand-ins that need all three calls at once (`tests/t3_script.rs`) | | | | | | **fail**: the first stand-in gave up alone | pass |

Before, at commit 0d67bb42: `dashboard_attention` passed 3 and failed 4, and `t3_script` passed 1 and failed 1. After: `dashboard_attention` 7/7, `t3_script` 2/2, `t3_attention` 4/4, `mcp` 9/9, `box_stats` 5/5, lib 100/100.

## The live Dashboard

I ran the dev Kitchen binary from this branch on port 8468, with simulated GitHub and a stand-in `sc`. The stand-in runs the real `activity.py` against the fixture home with all three agents, and answers T3 reads from a file, or fails them while a flag file exists. The server's own `t3-attention` tick and `kitchen schedule:run` did the reads. I loaded the Dashboard in headless Chromium (Playwright 1.49) and took screenshots.

| State | Card (as rendered) | Tiles and Waiting for you |
|---|---|---|
| Healthy | `1 waiting for you`; orange dot `Fix the build`, `asks: "Push the fix to main?"`, `claude`; blue dot `Review the diff`, `command: git diff`, `codex`; grey dot `Write the docs`, `edit: /work/docs/usage.md`, `agy`; total 66k tok | 1 / 1 / 1 Box running; the entry names `claude` |
| T3 fails | `T3 unavailable`, then `T3 did not answer · threads as of just now`, with the same three threads dimmed and grey-dotted; the activity lines keep their values, and are marked stale only because the scheduler had not run again | 0 / 0 / 0, `Nothing waits for you.` |
| T3 answers again | as Healthy, fresh | 1 / 1 / 1, the entry is back |

## Remaining gaps

- **The last prompt and tool of a direct session.** `activity.py` reads prompts, tool calls, tool errors and the last prompt and tool from T3's database alone. A Box whose agents run directly, without T3, shows its tokens per agent but no `Last:` and `Prompt:` lines, and zero tool calls. Reading those from the native Claude Code, Codex and agy files is new sampler work and is not part of this change.
- **Opening native sessions without T3** (the Sessions pages, archives, agy conversations) belongs to workstream A of #468.
- **The original Box** was not available. The cause above is reproduced on this Box, not proven on that one.
