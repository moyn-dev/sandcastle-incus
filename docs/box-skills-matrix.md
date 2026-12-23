# Skill packs in every agent on a Box: the result (#468)

Recorded on the Box of #468 (`thieso2-sandcastle-incus-468`) on 2026-12-19, after `box.sh plugins` from this branch
synced it as a Launch does. Rerun it with `bash images/boxtest/skills-live.sh` (`--files` for the part without a model).

## The nine cells

Each cell has every skill of the pack with the files beside its `SKILL.md`. One skill of each pack was used through
such a file: `show-me-your-work`'s `references/decision-log-template.tsv`, `tdd`'s `mocking.md`, and `babysit-pr`'s
`scripts/pr-wait --help`, which the agent ran.

| Pack (skills) | Claude Code: direct, T3 | Codex: direct, T3 | agy: direct, T3 |
|---|---|---|---|
| pstack (69) | yes, yes | yes, yes | yes, yes |
| mattpocock-skills (27) | yes, yes | yes, yes | yes, yes |
| tstack (10) | yes, yes | yes, yes | yes, yes |

Before this branch, three cells failed. agy had no tstack, directly or in T3. In T3, agy also had neither pstack nor
mattpocock-skills: T3 0.1.13 gives agy a private `GEMINI_HOME` that links `config/skills` and `config/skills.json`
but not `config/plugins`. The first T3 Antigravity thread answered that `show-me-your-work` and `tdd` were not
installed.

"Direct" is print mode: `claude -p`, `codex exec`, `agy -p`. "T3" is a new T3 thread per provider (Claude Sonnet 5.5,
Codex GPT 6.3 Astra, Antigravity Gemini 4 Neon) given the same three tasks. Each thread answered with the first line
of each file and named the skills' directories. Antigravity's thread found `babysit-pr` through T3's link to
`~/.gemini/config/skills`, the other two under `~/.gemini/config/plugins/`, and counted 24 `principle-*` skills.

## Gaps

- **Commands the user types.** 16 of mattpocock-skills' 27 skills set `disable-model-invocation: true`, such as
  `grill-me`. The agents keep them out of the model's list, so they were checked by their files only, not invoked.
- **Codex's implicit list.** pstack's 24 `principle-*` skills set `allow_implicit_invocation: false` for Codex
  (`agents/openai.yaml`), so Codex leaves them out of its own list by pstack's choice. Their files are there.
- **pstack's session hook in T3's agy.** agy runs the hook from the plugin, which T3's profile does not link. The
  skills reach agy in T3; the hook does not.
- **T3 is checked by hand.** `skills-live.sh` checks the files that T3's agy reaches (column "agy in T3"), but it
  drives no T3 thread.

## skills-live.sh, as it printed

### Skills on thieso2-sandcastle-incus-468.boxes.moyn at 2026-12-19T16:28:07Z

claude 2.1.336 (Claude Code), codex codex-cli 0.174.0, agy 1.6.1

#### Files: each skill's directory, as Claude Code has it

agy in T3 runs with a GEMINI_HOME of T3's that links `~/.gemini/config/skills` and `skills.json` but not
`plugins/`: its column counts the skills that `skills.json` reaches, through what it inherits.

| Pack | Skills | Claude Code | Codex | agy | agy in T3 |
|---|---:|---|---|---|---|
| pstack | 69 | all 69, from `~/.claude/plugins/cache/pstack-claude/pstack/1.0.0` | all 69, from `~/.codex/plugins/cache/pstack-claude/pstack/1.0.0` | all 69, from `~/.gemini/config/plugins/pstack` | all 69 |
| mattpocock-skills | 27 | all 27, from `~/.claude/plugins/cache/mattpocock/mattpocock-skills/1.3.2` | all 27, from `~/.codex/plugins/cache/mattpocock/mattpocock-skills/1.3.2` | all 27, from `~/.gemini/config/plugins/mattpocock-skills` | all 27 |
| tstack | 10 | all 10, from `~/.claude/skills` | all 10, from `~/.codex/skills` | all 10, from `~/.gemini/config/skills` | all 10 |

#### The agents' own lists

Each agent was asked for the names of every skill it can use. A skill with `disable-model-invocation: true` is
a command the user types and stays out of the model's list, as does one Codex may not pick itself
(`allow_implicit_invocation: false`). The count is of the rest, as Claude Code has them; Codex's may be fewer. A name a
long list leaves out is asked about once more, by name, before it counts as missing.

| Pack | Agent-invoked | Claude Code | Codex | agy |
|---|---:|---|---|---|
| pstack | 69 | all | all | all |
| mattpocock-skills | 11 | all | all | all |
| tstack | 10 | all | all | all |

#### One skill of each pack, through a file beside its SKILL.md

| Pack | Skill and file | Claude Code | Codex | agy |
|---|---|---|---|---|
| pstack | `show-me-your-work`, `references/decision-log-template.tsv` | yes | yes | yes |
| mattpocock-skills | `tdd`, `mocking.md` | yes | yes | yes |
| tstack | `babysit-pr`, `scripts/pr-wait` | yes | yes | yes |

failures: 0

# Box skills in every agent: the result (#522)

Recorded on the Box of #522 on 2026-12-22, with the four Box skills of `images/box/skills/` copied to
`~/.claude/skills`, `~/.codex/skills` and `~/.gemini/config/skills` as the step `skill` does. Each agent was asked
which of `github-access`, `deliver-issue`, `slice-handoff` and `quiet-wait` it can use, with no tool.

| Box skills | Claude Code: direct, T3 | Codex: direct, T3 | agy: direct, T3 |
|---|---|---|---|
| github-access, deliver-issue, slice-handoff, quiet-wait | all 4, all 4 | all 4, all 4 | all 4, all 4 |

"Direct" is `claude -p` (2.1.336), `codex exec` (0.174.0) and `agy -p`. "T3" is a new T3 thread per provider: Claude
Sonnet 5.5, Codex (Claude Sonnet 5.5 through the proxy) and Antigravity Gemini 4 Neon. Codex in T3 named
`~/.codex/skills/<name>`; Antigravity in T3 named T3's private `GEMINI_HOME`
(`~/.t3/userdata/providers/antigravity/<hash>/config/skills/<name>`), which links `~/.gemini/config/skills`.

Before this change agy had neither `github-access` nor `deliver-issue`, directly or in T3: the step installed the
Box skills for Claude Code and Codex only.

Not checked: a mixed-agent Box beyond these six cells, and Codex in T3 on an OpenAI model (the Box's Codex runs on
the proxy's Claude models).

## All four packs on one Box, with ponytail (#560)

Recorded on the Box of #560 (`thieso2-sandcastle-incus-560`) on 2026-12-23, ponytail 5.4.0 installed beside pstack
1.0.1, mattpocock-skills 1.3.2 and tstack b4260d8 by `box.sh pack ponytail` from this branch.

- **Sessions start clean.** `claude -p` ran two SessionStart hooks, pstack's and ponytail's, both `success`; ponytail's
  wrote nothing, and no `~/.claude/.ponytail-active` was left. `codex exec` and `agy -p` started without a hook error.
  Each agent, asked, found no ponytail rules in its context and listed ponytail's skills.
- **`/ponytail`** in `claude -p` turned it on (`full` in the flag); the next new session cleared the flag again.
- **No usage log.** `~/.config/ponytail/` holds only `config.json` (`{"defaultMode": "off"}`); no `band/`.
- **Codex at the tag.** Codex's cache of ponytail equals the v5.4.0 tag but for the rewritten marketplace file.
- **On and off.** `sc-skills off ponytail` removed it from all three agents and from `agy-skills.json`; `box.sh plugins`
  (a Launch's step) then said `already` and left it off; `sc-skills on ponytail` put it back. The same for tstack.
- **Picked by itself.** Task: "In cart.py, make total() also accept an optional discount percentage (0-100) and apply
  it to the sum." Codex (proxy model) opened `ponytail/SKILL.md` on its own in 3 of 3 runs. Claude Code (Opus 5.5) used
  no skill in 2 runs; agy used none in 1 run.
- **agy in T3** (an Antigravity thread, Gemini 3.8 Flash) listed ponytail's skills beside pstack's and tstack's and
  found no ponytail rules. It lists six of the seven: `ponytail-task-to-pr` sets `disable-model-invocation: true`, a
  command the user types.
