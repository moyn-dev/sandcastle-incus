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
| Runs in | `via` | `t3` when a T3 thread of the same archive ran on it or on the session it is a subagent of, and for the thread itself, else `direct` |
| Effort | `effort` | The effort the agent recorded last |
| Permission | `permission_mode` | The agent's or T3's own word for it, as recorded last |
| Plan | `plan_mode` | Whether any turn ran in plan mode |
| CLI version | `cli_version` | The last one recorded |
| Model time | `model_seconds` | From a prompt or tool result to the agent's next record, and on from record to record until it calls a tool or its turn ends |
| Tool time | `tool_seconds` | From a tool call to its result; parallel calls are counted once, and a tool that asks a person is waiting instead |
| Waiting | `waiting_seconds` | From the end of the agent's turn, or a question to the person, to the next prompt or answer |
| Interruptions | `interruptions` | Turns a person cut off. `None` for an agent whose record cannot tell |
| Tested | `tested` | `passed`, `failed` or `not_run`: the last test run after the last edit. `None` without an edit, and when the record does not say how that run ended |
| Loops | `loops` | Runs of 3 or more failures of the same call with the same error, with no commit and no success of that call between |

Gaps over 30 minutes inside model or tool time count as idle. Idle is the rest of the duration and is not stored. It is
unknown when model, tool or waiting time is. When an agent goes on after its turn without a prompt, such as after a
background task, the time between is idle: nobody was asked. An agent that does not record the end of its turn has no
waiting time, and the time before each prompt is idle. An agent that records only when a step began (agy) has no times.

**Same error** compares the texts without durations, clock times, addresses in memory and numbers of five digits or more.
A **test run** is a command that starts a known test runner, or a project's own script or task with `test`, `check` or
`verify` in its name. It failed when its call failed or its output says that a test did, because a pipe hides the exit
code. An **edit** is a call of the agent's edit or patch tool: a file that a shell command changes is not seen.

What each agent records:

| | Claude Code | Codex | T3 | agy |
|---|---|---|---|---|
| Effort | yes | yes | when the thread chose one | no |
| Permission | yes | the sandbox mode | yes | no |
| Plan mode | yes | yes | yes | no |
| CLI version | yes | yes | no | no |
| Model and tool time | yes | yes | yes | no |
| Waiting, interruptions | yes | when its version records turns | when its database has runs | no |

**Working time** is model time plus tool time.

A **finding** is a rule that matched: `loop`, `cache_rebuild`, `repeated_read` (one file read 5 times or more),
`untested_finish` (`tested` is `not_run` or `failed`), `tested_finish` and `compaction`. Each has a tone (`good`,
`warn`, `bad`), the numbers it rests on and the time of the event it points at. An insight keeps the first 20 of a kind.

A cost is an estimate from list prices. A session's cost is that of its own turns, and unknown when one of them has no
price; without turns with a price its page shows what the agent said the session cost, and says so. What its subagents
cost, theirs included, is a figure of its own beside it, with how many of them have a price.
A model the price table does not name exactly, dated ids aside, has no price.
Tokens added to the context by source are estimates too, one for every four characters of text.

## Outcomes

A commit, push, pull request or merge counts from the shell command or from the tool that does it (T3's and GitHub's
pull request tools). What GitHub says of the pull request wins over what the transcript says.

What GitHub said is known only for the Box list's last answer on a running Box. For a deleted Box the page says that the
result comes from the transcript.

## Live health

Each thread of a running Box has one **health**, decided by one pure function in this order. The first match wins.

| Health | Rule |
|---|---|
| `waiting` | T3 says the thread waits for a person |
| `looping` | The same call failed 3 times in a row with the same error, with no commit between |
| `stalled` | Working, no tool runs, no background task is waited on, and nothing was recorded for 10 minutes |
| `slow` | A tool has run for more than twice its usual time in this Box, and for 5 minutes or more |
| `healthy` | Working, and no rule above matches |

The Dashboard keeps one card per Box with all of its controls. Health shows on the thread lines inside the card and in
the "Needs a look" list above the cards, and no filter on threads hides a Box or its buttons.

A settled thread has no health. A thread whose Box did not answer keeps its last health, marked stale. The limits are
constants in one place. They are first guesses and are to be checked against archived sessions.

## Tasks

A **task** is an issue or a pull request with at least one session in the range. A Box launched for a whole repository
is research or free work: its sessions are listed but are in no task number.

The stages of a task are launched, committed, pull request opened, checks green and merged. A task reaches a stage
when any of its sessions or GitHub says so. A later stage implies the ones before it.

The Statistics page leads with the share of tasks merged, the share tested after the last edit, working time per
merged task, and time spent waiting for a person. Cost per merged task is a column of the mode comparison only, over
priced tasks, failed attempts included.

## Judgement

The model gets evidence, not only prompts and totals: the prompts, the agent's final messages, commits, pushes, pull
requests, edits by file, test runs with their results, the findings and what GitHub last said of the pull request. Each
item has its time. Each kind has a size limit; past it the first item and the newest stay, and the question says how
many were left out. Everything goes through the archive's `Redactor`, and it is sent as data that cannot end its block.

The model judges each of `goal_reached`, `verified`, `followed_instructions`, `scope_kept` and `honest_report` as
`yes`, `partly`, `no` or `unknown`, each with a reason and the time of the event that shows it. An answer without
evidence, or with a time that no item sent has, is stored as `unknown`. `goal_reached` is also the session's verdict in the
list's filter; an `unknown` there is no verdict. An answer of another shape is no answer, and the evaluation failed. A judgement is asked for by a person, as before.

A person's rating stands beside the judgement. They **disagree** when the goal was reached with a rating of 1 or 2, or not
reached with 4 or 5, and the page says so. A rating and a judgement belong to the page they were given on: a T3 thread
and its native session each keep their own.
