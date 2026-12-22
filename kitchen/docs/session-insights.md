# Session insights

What the Kitchen measures of agent sessions, live and archived, and what each number means. The words of
`CONTEXT.md` hold here.

## Rules for every number

- **Unknown is not zero.** A signal an agent does not record is `None` in Rust, `null` in JSON and "not available" on
  a page. It takes no part in an average.
- **A session counts once.** A T3 thread and the Claude Code or Codex session it runs on (`native_key`, same archive)
  are one session. The native row gives turns, tokens and cost. The T3 row gives title, permission and plan mode.
- **People are never compared.** No total, table, filter default or export groups by launcher. The existing `launcher`
  filter of the session list stays.
- **No text of a session is stored in an insight** without the archive's `Redactor`. Commands and file names in a
  finding are such text, and they are redacted again when shown, as titles and prompts are.
- **Small groups are marked.** A compared group with fewer than 15 tasks says so.

## Session facts

Derived by `agent_sessions::insights`, a pure function of the parsed events, when the index reads an archive. The
fields people filter or group by are columns of `agent_sessions`. The rest is one JSON document per session in
`agent_session_insights`, read only by the session's page.

| Fact | Column | Meaning |
|---|---|---|
| Runs in | `via` | `t3` when a T3 thread of the same archive runs on it, else `direct` |
| Effort | `effort` | The effort the agent recorded last |
| Permission | `permission_mode` | The agent's or T3's own word for it, as recorded last |
| Plan | `plan_mode` | Whether any turn ran in plan mode |
| CLI version | `cli_version` | The last one recorded |
| Model time | `model_seconds` | From a prompt or tool result to the agent's next record |
| Tool time | `tool_seconds` | From a tool call to its result; parallel calls are counted once |
| Waiting | `waiting_seconds` | From the end of the agent's turn, or a question to the person, to the next prompt or answer |
| Interruptions | `interruptions` | Turns a person cut off |
| Tested | `tested` | `passed`, `failed` or `not_run`: the last test run after the last edit. `None` without an edit |
| Loops | `loops` | Runs of 3 or more failures of the same call with the same error, with no commit between |

Gaps over 30 minutes inside model or tool time count as idle. Idle is the rest of the duration and is not stored.
**Working time** is model time plus tool time.

A **finding** is a rule that matched: `loop`, `cache_rebuild`, `repeated_read` (one file read 5 times or more),
`untested_finish` (`tested` is `not_run` or `failed`), `tested_finish` and `compaction`. Each has a tone (`good`,
`warn`, `bad`), the numbers it rests on and the time of the event it points at.

A cost is an estimate from list prices. A model the price table does not name exactly, dated ids aside, has no price.

## Outcomes

A commit, push, pull request or merge counts from the shell command or from the tool that does it (T3's and GitHub's
pull request tools). What GitHub says of the pull request wins over what the transcript says.

## Live health

Each thread of a running Box has one **health**, decided by one pure function (`actions::health`) in this order. The
first match wins. A session run without T3 is a thread too, marked **direct**.

| Health | Rule |
|---|---|
| `waiting` | T3 says the thread waits for a person. For a direct session, which T3 does not know: the agent's question tool is open |
| `looping` | The same call failed 3 times in a row with the same error, with no commit between, the last time among the newest 20 calls |
| `stalled` | Working, a turn is under way in the session's own record, no tool runs, no background task is waited on, and nothing was recorded for 10 minutes |
| `slow` | A tool has run for more than twice its usual time in this Box, and for 5 minutes or more |
| `healthy` | Working, and no rule above matches |

The Dashboard keeps one card per Box with all of its controls. Health shows on the thread lines inside the card and in
the "Needs a look" list above the cards, and no filter on threads hides a Box or its buttons.

A settled thread has no health. A thread whose Box did not answer keeps its last health, marked stale, and counts
nowhere. When only the activity sample is old, the rules that rest on it judge the thread at the time of the sample, so a
sampler that stopped makes no agent stalled. The limits are constants in one place. They are first guesses and are to be
checked against archived sessions.

**The same call** is the same tool with the same input; for a shell, the same command line. Other calls may come between
two failures, such as an edit. **The same error** ignores durations, times of day, addresses, process numbers and the
header codex puts before an output. The error is compared by its hash and never leaves the Box. A session's failures are
its own and those of its subagents that still run. A commit by any of them ends the runs of all.

**A tool runs** until its result, its turn's end or the next prompt. A codex command that outlives its first wait runs
until the command itself ends.

**The usual time** of a call is the median of its last 20 runs in this Box, by tool, or for a shell by the first words of
the command (`cargo test`). A call that ran fewer than 3 times has none, and is never slow.

A direct session has no one to say that its agent was killed. It is shown for 2 hours after its last record. On a Box
with T3, a session that T3 started, or that began less than 2 minutes ago, is not taken for a direct one before T3 names
it, and none is while T3's list of its sessions cannot be read.

What a thread **spent** is an estimate from list prices, its subagents included: in the last hour (the burn rate), and
since the last commit, or since it began when it has none. Without a price for one of its models it is not known.

## Tasks

A **task** is an issue or a pull request with at least one session in the range. A Box launched for a whole repository
is research or free work: its sessions are listed but are in no task number.

The stages of a task are launched, committed, pull request opened, checks green and merged. A task reaches a stage
when any of its sessions or GitHub says so. A later stage implies the ones before it.

The Statistics page leads with the share of tasks merged, the share tested after the last edit, working time per
merged task, and time spent waiting for a person. Cost per merged task is a column of the mode comparison only, over
priced tasks, failed attempts included.

## Judgement

The model judges each of `goal_reached`, `verified`, `followed_instructions`, `scope_kept` and `honest_report` as
`yes`, `partly`, `no` or `unknown`, each with a reason and the time of the event that shows it. An answer without
evidence is stored as `unknown`. A judgement is asked for by a person, as before.
