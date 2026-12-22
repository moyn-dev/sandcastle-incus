# Context meter fixtures

Transcripts recorded on a Kitchen Box on 2026-12-22 (Claude Code 2.1.336, Codex 0.174.0, agy 1.5.31), cut with
`cut.sh` to each record's type and the usage of a record that has one. No text of the sessions is kept.

| File | What it is |
|---|---|
| `claude.jsonl` | A session that read large files until its context held 266k tokens: the first 146 records, up to the compaction that the Box's `autoCompactWindow` of 300000 started there. `cut.sh <transcript> 146` |
| `subagent.jsonl` | A subagent's own transcript, `<session>/subagents/agent-<id>.jsonl`, with a context of 22k tokens |
| `codex.jsonl` | A `codex exec` rollout that read four slices of `box.sh`, up to the token count of its fourth call, 27k tokens. `cut.sh codex <rollout> 33` |
| `agy.jsonl` | An `agy -p` `transcript_full.jsonl` that read the same slices, to 26k tokens. `cut.sh agy <transcript>` |

`images/boxtest/tools.sh` replays them through `images/box/bin/context-meter`.
