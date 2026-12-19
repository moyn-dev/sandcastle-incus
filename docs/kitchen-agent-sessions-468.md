# Agent sessions per combination (#468, workstream A)

Results of `cargo test --test native_agents` on 2026-12-19 against temporary
homes built from `kitchen/tests/fixtures/sessions` (Claude Code with one
subagent, one Codex rollout, one agy conversation of 11 steps). The live pages
run the Kitchen's own commands against the home through a stand-in `sc`; `PACK`
and `FINGERPRINT` run with bash against it; the archive rows read the tar that
`PACK` made. T3 is out of this workstream and was not exercised here.

## Before (main at 89aa16fc, from the issue)

| Home | Live sessions listed | Native files packed |
|---|---:|---|
| Claude only | 1 | Claude |
| Codex only | 0 | Codex |
| agy only | 0 | none |
| All three | 1 | Claude and Codex |

## After (this branch)

| Home | Live list (`/boxes/<box>/sessions`, `sc box session list`) | Live read and follow | `PACK` tar | `FINGERPRINT` | Archive page | Index (Statistics) |
|---|---|---|---|---|---|---|
| Claude only | `claude s-1`, `claude agent-a1` (subagent) | unchanged byte reads; old links without `?agent=` open Claude Code's session | `s-1.jsonl`, `agent-a1.jsonl` | unchanged rule | 2 sessions, agent `claude` | `s-1`, `agent-a1` |
| Codex only | `codex rollout-…-01a2805a` | `?agent=codex` read by byte, prompt shown | the rollout | covers `.codex/sessions` | 1 session, agent `codex` | `01a2805a-…` (key from the file's meta) |
| agy only | `agy 6b83cb4a-…` | `?agent=agy` read by row: 11 rows, 10 entries (prompt, 4 tool calls, 4 results with 2 failed, reply); `from=7` gives 4 entries; a written row 11 shows alone on `from=11` | the conversation, a whole SQLite backup (11 rows) | changes when agy writes a step | 1 session, agent `agy`; session page 10 entries | `6b83cb4a-…`: 1 prompt, 4 tool calls, 2 errors, title from the prompt; detail page 11 steps, 10 entries |
| All three | agy, Claude (+subagent), Codex, newest first | each as above | all four files | as above | 4 sessions | 4 sessions |

Access and redaction, agy: a person who cannot read the repository gets `404`
on the list and on `?agent=agy` and no command reaches the Box; a repository
secret value and a `ghu_` token in an agy prompt show as `[secret]`. An unknown
`?agent=` is a `404` before the Box is asked; a Claude Code id read as
`?agent=agy` is a `404`.

## Remaining gaps

- agy's thinking text was never seen in a real conversation, so it is not
  shown (field 20.3 is kept in the fixture's pruning but did not occur).
- agy subagents (`has_subtrajectory`, `parent_references`) did not occur; an
  agy subagent's conversation, if agy writes one as its own file, lists as a
  session of its own without its parent.
- Only tool step type 132 was seen (`run_command`, `read_file`, `write_file`);
  other tools' result fields are read by the same rule (a field of 100 or
  more, its `2.1`) but are unverified.
- A Codex session's Statistics page does not link its live page: its index key
  is the id inside the file, not the file name the live page finds it by.
- The brain's digest still reads Claude Code's sessions only.
- Not exercised: a real Box over `sc connect`, T3 (other workstreams), and a
  browser rendering of the pages (the props are asserted in tests and the
  pages type-check).
