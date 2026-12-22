# Context meter fixtures

Claude Code transcripts recorded on a Kitchen Box on 2026-12-22 (Claude Code 2.1.336), cut with `cut.sh` to each
record's type and an assistant record's usage. No text of the sessions is kept.

| File | What it is |
|---|---|
| `claude.jsonl` | A session that read large files until its context held 266k tokens: the first 146 records, up to the compaction that the Box's `autoCompactWindow` of 300000 started there. `cut.sh <transcript> 146` |
| `subagent.jsonl` | A subagent's own transcript, `<session>/subagents/agent-<id>.jsonl`, with a context of 22k tokens |

`images/boxtest/tools.sh` replays them through `images/box/bin/context-meter`.
