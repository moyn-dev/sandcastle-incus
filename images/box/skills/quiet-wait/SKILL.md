---
name: quiet-wait
description: Wait for long-running work so the thread wakes once, with the result, instead of on every progress line. Use when starting a long command, a CI run, a deploy, an e2e run or a Monitor.
---

# Quiet wait

Every wake-up re-reads the whole context, so a thread that wakes on progress lines pays for its full history each
time and learns nothing it acts on. A **quiet wait** wakes the thread once: when the result is in.

## Rules

- **One blocking call.** Wait for a known end in a single call that returns the result:
  - CI: `gh pr checks <n> --watch --fail-fast`, then read the failing check's log only when one fails. T3's
    `watch_pull_request` wakes the thread when the checks finish, and also on each new comment, review or conflict
    until it is unwatched: use it when those are results too, as while you shepherd a pull request.
  - A condition: `until <check>; do sleep 20; done; <print the result>`, with a timeout on the call.
  - A background command you started: the agent's own wait for that command. T3's `t3_background_wait` keeps the
    thread shown as working until the command ends; it does not block.
- **A Monitor passes only the end.** Its filter lets through the final success or failure line, such as
  `grep -E --line-buffered 'PASS|FAIL|exit [0-9]+'`, and never a progress line.
- **Long waits go to a subagent.** CI, e2e, a deploy and its follow-up check, anything past a few minutes: hand it
  to a subagent with the command, the success and failure conditions, and the order to report one result
  (passed, or the failure with its log lines). The subagent runs its blocking call in the foreground, with the
  longest timeout its harness allows (Claude Code: 10 minutes), again after a timeout until the end: a subagent that
  sends the call to the background stops early and wakes the main thread with a note that it is still waiting. The
  main thread waits for that one report.
- **Wake for a decision.** The main thread acts only on a result that changes its next step: green goes on, red
  gets fixed. Progress, percentages and partial logs stay in the waiter.

Done when the wait ended with one result in the main thread, and the thread woke for nothing else.
