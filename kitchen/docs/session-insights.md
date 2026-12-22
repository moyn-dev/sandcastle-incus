# Session insights

What the Kitchen measures of agent sessions, live and archived, and what each number means. The words of
`CONTEXT.md` hold here.

## Rules for every number

- **Unknown is not zero.** A signal an agent does not record is `None` in Rust, `null` in JSON and "not available" on
  a page. It takes no part in an average.
- **A session counts once.** A T3 thread and the Claude Code or Codex session it runs on (`native_key`, same archive)
  are one session. So are the thread that T3 makes for a subagent of Claude Code's own Agent tool and the subagent's
  file. T3 names the subagent; where it does not, the thread is left out when the parent's session has subagents' files.
  The native row gives turns, tokens and cost. The T3 row gives title, permission and plan mode.
- **What a fork copied is not counted.** A forked Claude Code session starts with a copy of the other's records. It
  starts at its first own record, and one without any is no session.
- **People are never compared.** No total, table, filter default or export groups by launcher. The existing `launcher`
  filter of the session list stays.
- **No text of a session is stored in an insight** without the archive's `Redactor`. Commands and file names in a
  finding are such text, and they are redacted again when shown, as titles and prompts are. A finding's text and a title
  are stored whole and cut only when shown: a value the Kitchen learns later is found only in a text that has all of it.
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
| Tested | `tested` | `passed`, `failed` or `not_run`: the last test run after the last edit of code. `None` without such an edit, and when the record does not say how that run ended |
| Loops | `loops` | Runs of 3 or more failures of the same call with the same error, with no commit and no success of that call between |

Gaps over 30 minutes inside model or tool time count as idle. Idle is the rest of the duration and is not stored. It is
unknown when model, tool or waiting time is. When an agent goes on after its turn without a prompt, such as after a
background task, the time between is idle: nobody was asked. An agent that does not record the end of its turn has no
waiting time, and the time before each prompt is idle. An agent that records only when a step began (agy) has no times.

A call without a result ends at the next prompt, unless its result comes later. What Codex tells the model as a developer
is nobody's work and starts no time.

**The same call** is the same tool with the same whole input; for a command line, the same line, whatever the agent says
about it. **Same error** compares the texts without durations, clock times, addresses in memory and numbers of five digits
or more.

**Tested** follows one rule: a wrong answer is worse than none, so what the record does not settle is `None`.

- A command line is split as the shell splits it, and each command is looked up in a table of known test runners
  (`agent_sessions::runners`). A project's own script or task counts when a word of its name is `test`, `check` or
  `verify` (`types:check`, `run-tests.sh`; not `checkout`). What stands in a text, such as a commit message or a heredoc,
  is no command.
- A command that may run tests and is not known to (`$CMD test`, `ssh host cargo test`, a script outside the project)
  makes the answer unknown, not `not_run`.
- The exit code counts only when no other command could have set it: not through a pipe without `pipefail`, before `;` or
  beside `||`. A line that fails is a failed test only when nothing else in it could fail. A code from 124 on, a missing
  command and a call the person refused say nothing of the tests.
- Otherwise the runner's own summary line counts, in what the command printed or in a later look at the file it wrote to.
  A summary of another runner does not count. A passing one counts only when a failure would have shown too, so not after
  `head`, and not when it was read while the tests still ran.
- An **edit** is a call of the agent's edit or patch tool that did not fail, of a file a test could cover. Prose (`.md`,
  `.txt`, `LICENSE` and the like, fixtures and `requirements.txt` aside) and scratch files (`/tmp`, an agent's own notes
  and plans) are none. An edit that names no file counts as one. The table is `agent_sessions::edits`.
- Code outside the session's working directory, such as another checkout, is no edit either. After a test run it makes the
  answer unknown, because the run may have covered it.
- A file that a shell command changes is not seen.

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

A cost is an estimate from list prices. A model the price table does not name exactly, dated ids aside, has no price.
Tokens added to the context by source are estimates too, one for every four characters of text.

## Outcomes

A commit, push, pull request or merge counts from the shell command or from the tool that does it (T3's and GitHub's
pull request tools), when the call did not fail. A merge that is only armed (`--auto`) is no merge. What GitHub says of the pull request wins over what the transcript says.

What GitHub says of a task's pull requests is stored (`pull_outcomes`): state, whether the checks passed, when it was
merged and the lines it changed. It outlives the status cache and the Box. The Kitchen stores it when the Box list's
status or a webhook tells it, and its App asks for the tasks whose state is not final. While nothing is stored for a
task, its sessions' own record counts, and the page says for how many tasks that is so. Once something is stored, a
session's word that a pull request was merged counts no more.

A pull request belongs to an issue when it comes from the branch of the issue's Boxes, or from that branch followed by
a dash. Checks that the Kitchen may not read are unknown, not failed. The Kitchen asks about a pull request that is
not final for as long as it is not, at least once a week.

A Kitchen admin's numbers, stages and weeks count every shared Box while no filter is chosen. A filtered number, a
comparison and a list have only what the admin sees.

Whether a person may know an outcome is GitHub's word on the repository now. Without an answer their sessions' own
record counts, and the page says so.

**A renamed or transferred repository is a limit.** Sessions and archives know their repository by name, and no archive
has GitHub's ID of it. What was stored under the old name stays and still counts. Events under the new name belong to no
older task, so an outcome that was not final then can stay as it was; the App goes on asking under the old name and
learns more only while GitHub answers there. A Box launched under the new name starts a new task. If another repository
takes the old name, its pull request of the same number would be taken for the task's.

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
when any of its sessions or GitHub says so. A later stage implies the ones before it. A pull request given to a Box
is opened already.

A task in the range counts with all of its sessions, also those from before the range, and in the week its newest
session started. Its **size** is the lines its merged pull requests changed, else its newest one: small up to 100,
medium up to 500, large above. Without a pull request the size is unknown, so a size filter leaves out the tasks that
stopped before one.

A task has one value of each mode: the one all of its sessions ran with, `mixed` when they differ, or unknown. A
subagent's session counts in the cost and in no mode, time or interruption: its time is its parent's tool time. The
session of a T3 thread that another thread's agent started is a subagent's too; a thread a person forked is not. A
permission is named with whose word it is, such as `T3: full-access`. A sum over a task's sessions is unknown when one
of them is unknown, and so is the cost of a task none of whose sessions did anything.

The Statistics page leads with the share of tasks merged, the share tested after the last edit, working time per
merged task, and time spent waiting for a person. Cost per merged task is a column of the mode comparison only, over
priced tasks, failed attempts included. Working time per merged task includes failed attempts too. A failed last test
run counts as tested, and the page says how many failed.

**What fails most** counts the failed calls of the tasks' sessions by tool, or by a command's program and subcommand
(`agent_session_calls`), each repository apart. Every word of a command's name comes from a fixed list of programs,
subcommands and task words. A program that is not in it is `other`, and nothing after a flag it does not know is read.

## Judgement

The model judges each of `goal_reached`, `verified`, `followed_instructions`, `scope_kept` and `honest_report` as
`yes`, `partly`, `no` or `unknown`, each with a reason and the time of the event that shows it. An answer without
evidence is stored as `unknown`. A judgement is asked for by a person, as before.
