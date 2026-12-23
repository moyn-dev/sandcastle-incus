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
  starts at its first own record, and one without any is no session. A forked Codex session, or a subagent that got its
  parent's history, starts at its first own turn. Its running token total goes on from the original's, so its first
  count adds only what the fork itself used. The Box's token counters follow the same rule.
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
| Tested | `tested` | `passed`, `failed`, `ran` or `not_run`: the last test run after the last edit of code. `ran`: a test runner certainly ran, and the record does not prove how it ended. `None` without such an edit, and when the record does not prove whether tests ran |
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

**Tested** follows one rule: a wrong answer is worse than none, so what the record does not prove is `None`. It answers two
questions. **Was it tested** after the last edit: `ran` says that a test runner certainly ran. **Did it pass**: `passed`
and `failed` say how that run ended, and `ran` stands when the record does not prove it. A command line is not
interpreted. It is cut into its simple commands, and an unusual construct in it (`||`, `!`, `if`, a loop, `( )`, `$( )`)
makes it doubtful: such a line proves nothing. The one substitution that does not is `"$(cat <<'EOF' … EOF)"`, which is how
an agent writes a text of several lines.

- **Runner:** a command of the table in `agent_sessions::runners`, behind nothing but the wrappers it lists (`env`,
  `timeout`, `npx`, `uv run`, `docker exec` and the like). A project's script or task (`make test`, `npm run check`) is one
  when a word of its name is `test`, `check` or `verify` and none says that it does something else (`test:watch`,
  `deploy:check`). An option the table does not know leaves it open whether the runner ran tests (`--list`, `--no-run`),
  until its own summary says so.
- **Directory:** a run counts only when it is certainly in the session's directory. Where a call is made is what its own
  record says (`cwd` of the Claude Code record, `workdir` of the Codex call), followed through the line's `cd`s. A run
  outside, or with an argument or a value that holds `..`, a variable or a path outside, proves nothing. T3 and agy do not
  record where a call is made: once a line left the directory, a run after it counts only when its line goes back by a
  whole path. The same directory decides where an edit is.
- **Ran** needs a runner that nothing could keep from starting. It is the first command of the line, or comes after `;` or a
  new line, or after `&&` with nothing before it but `cd`, `pushd`, `export`, `set`, `echo`, `printf`, `mkdir` and `true`,
  which print it when they fail. It may be the first part of a pipe, write to a file or be followed by anything. After
  `set -e` every command before it must be one of these; after `exit`, `exec`, `source`, `trap`, `eval` and the like nothing
  is known. How the call ended does not matter, but the record must show that it was carried out. When something stopped the
  line, or its end is not on record, everything before the runner must be of the same few commands, since the line may have
  stopped before the runner. When the output, or a later look at the file it went to, shows that no test ran (no
  `Cargo.toml`, a missing module, an error that is not a failed test, 0 tests), the answer is unknown.
- **Passed** needs a call that ended by itself: not interrupted, cancelled or timed out, and not in the background
  without its end on record. It needs the runner's own summary with at least one test that passed, and nothing else in the
  line that can have printed one. An exit code of 0 alone is `ran`: a runner that found no test ends well too. A summary
  that counts no test, or a word that there was nothing to do, makes the answer unknown. Beside the summary it needs one of
  two shapes. The runner is the line's last command, not piped, and its exit code is 0. Or it comes last and is piped into
  nothing but `tail`, `tee` and `cat`; then the summary does not count behind `timeout`, when the errors went elsewhere,
  beside an error line of the runner, `make` or `npm`, or when it stands in a project's script. A command before the runner
  that may have run tests spoils both unless `&&` joins them: its failure would not show. A lint or type check counts no
  test, so it is `ran` at best.
- **Failed** needs the runner's own report that tests failed, on any line where the runner certainly ran, or its own exit
  code from 1 to 123 with a sign in the output that it ran tests. The report is the run's own when nothing else in the line
  can have printed one: the other commands print nothing of the kind, or only show the file this run wrote. With two runs in
  a line, or tests that print freely (`--nocapture`), a report is nobody's for sure.
- **Not run** needs every call after the last edit to be one that certainly ran no test. The table lists the programs that
  run none. No word of the line, quoted or not, may be one that a test, a check or a runner is named by, and the line has
  no doubtful construct. So a commit whose message says "test" makes the answer unknown. A subagent, a skill or an unknown
  tool may run commands of its own, and makes it unknown too. A test that a git hook runs is not seen, unless its summary
  is in the output.
- **After a test run,** a later line that may be a test run itself (one of its words names a test, and one of its commands
  is no program that the table knows to run none) takes away how the tests ended, not that they ran.
- An exit code that is not in the record is unknown, never 0. T3 does not record one for Claude Code's commands, so there
  only a summary can prove that tests passed.
- What a later call shows of the run's output counts as the run's own, once the run has ended: a line that is only `tail`
  or `cat` of the file it wrote to, or a read of it. A read starts at the front, so it can show a failure and no success.
- An **edit** is a call of the agent's edit or patch tool that did not fail, of a file a test could cover. Prose (`.md`,
  `.txt`, `.log`, `LICENSE` and the like, fixtures and `requirements.txt` aside) and scratch files (`/tmp`, an agent's own
  notes and plans) are none. An edit that names no file counts as one. The table is `agent_sessions::edits`.
- A **likely edit** is a shell command that writes such a file: `sed -i`, `perl -i`, a redirection, `tee`, `git apply`,
  `patch`, `cp`, `mv`, or a script on stdin or after `-c` that opens a file to write. A name that is not known (`$F`,
  `open(p, 'w')`) counts as code. It ends the validity of a run before it, and a run after it can answer `passed`, `failed`
  or `ran`. It proves nothing by itself: with only likely edits and no run after them the answer is unknown.
- A script that lies elsewhere (`python3 /tmp/fix.py`), a line for another shell (`bash -c`) and a line that cannot be read
  may have changed anything, and so may a script in a line of more than 16 KB, which is not searched. They end the validity of a run before them and are no edit.
- Code outside the session's working directory, such as another checkout, is no edit either. After a test run it makes the
  answer unknown, because the run may have covered it.
- Not seen as an edit: `git checkout`, `merge` and the like, formatters (`cargo fmt`, `check:fix`), code generators, `rm`, and
  what a subagent or a build does.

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
`untested_finish` (`tested` is `not_run` or `failed`), `tested_finish` (`passed`; `ran` makes neither) and `compaction`. Each has a tone (`good`,
`warn`, `bad`), the numbers it rests on and the time of the event it points at. An insight keeps the first 20 of a kind.

A cost is an estimate from list prices. A session's cost is that of its own turns, and unknown when one of them has no
price; without turns with a price its page shows what the agent said the session cost, and says so. What its subagents
cost, theirs included, is a figure of its own beside it, with how many of them have a price.
A model the price table does not name exactly, dated ids aside, has no price.
Tokens added to the context by source are estimates too, one for every four characters of text.

## Outcomes

A commit, push, pull request or merge counts only when the end of its call proves it. T3's and GitHub's pull request tools
prove it when the call succeeded. A shell command proves it in one of three ways:

- **Its exit code.** The line ended by itself with 0, and the code is the command's own: it is the last command or only `&&`
  follows it. It is in no pipe, and the line has no unusual construct such as `||`.
- **The tool's own words** in the output, whatever the line is and however it ended: `[branch 1a2b3c4]` for a commit, `a..b
  x -> y` or `* [new branch]` without `rejected` or `error:` for a push, a line that is a `/pull/<n>` link without `already
  exists` for a pull request, `Merged`, `Squashed and merged` or `Rebased and merged pull request` for a merge. A line
  with several commits counts as many as the output names.

- **Silence**, for `git commit` and `git push` with `-q` alone. git says nothing when they worked and always why when they
  did not. It counts when the command certainly ran, nothing hides its output (no pipe, no `2>/dev/null`), and no word of a
  failure is in the output of the whole line. A hook that refuses without a word is not seen.

`Everything up-to-date` is no push. A merge that is armed (`--auto`, `--auto=true`) or joins a merge queue is none. A call
with no end on record proves nothing. The numbers of commits and pushes are lower bounds: in real sessions about one commit
in three is proved, because agents commit in the middle of long lines. What GitHub says of the pull request wins over what
the transcript says, and a pull request implies a commit.

What GitHub said is known only for the Box list's last answer on a running Box. For a deleted Box the page says that the
result comes from the transcript.

What GitHub says of a task's pull requests is stored (`pull_outcomes`): state, whether the checks passed, when it was
merged and the lines it changed. It outlives the status cache and the Box. The Kitchen stores it when the Box list's
status or a webhook tells it, and its App asks for the tasks whose state is not final. While nothing is stored for a
task, its sessions' own record counts, and the page says for how many tasks that is so. Once something is stored, a
session's word that a pull request was merged counts no more.

A pull request belongs to an issue when it comes from the branch of the issue's Boxes, or from that branch followed by
a dash. Checks that the Kitchen may not read are unknown, not failed. Its App does not ask for `checks: read` and
`statuses: read`. An operator who adds both to the App on GitHub, and whose owners accept them, gets the checks of private
repositories too: the Kitchen uses them where an installation has granted both. The Kitchen asks about a pull request that is
not final for as long as it is not, at least once a week.

A Kitchen admin's numbers, stages and weeks count every shared Box while no filter is chosen. A filtered number, a
comparison and a list have only what the admin sees.

Whether a person may know an outcome is GitHub's word on the repository now. Without an answer their sessions' own
record counts, and the page says so.

**A renamed or transferred repository is a limit, by decision (#542).** Sessions and archives know their repository by name, and no archive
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

The Dashboard keeps one card per Box with all of its controls. Health shows on the thread lines inside the card, a
waiting thread also in the "Waiting for you" list above the cards, and a looping or stalled one on the Warnings page
(#551). No filter on threads hides a Box or its buttons.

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
run counts as tested, and so does one whose end is not known (`ran`). The page says how many failed and how many are not
known.

**What fails most** counts the failed calls of the tasks' sessions by tool, or by a command's program and subcommand
(`agent_session_calls`), each repository apart. Every word of a command's name comes from a fixed list of programs,
subcommands and task words. A program that is not in it is `other`, and nothing after a flag it does not know is read.
Another tool has its own name, or its MCP server's and its own. A tool that the agent does not have, whose name the model
made up, is `unknown tool`. The share is of all calls of that name in those sessions, also in sessions where none failed.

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
