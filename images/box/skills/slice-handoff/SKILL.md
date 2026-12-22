---
name: slice-handoff
description: Hand the work to a fresh T3 thread at a slice boundary, through a handoff file of at most 20k tokens, so no thread carries a large context. Use after a pull request merges, when the context passes 150k tokens, when switching to another issue, or when the context meter warns.
---

# Slice handoff

A **slice** is a run of work that ends in a state someone else can pick up: a merged PR, a finished step of an
issue, a closed question. Cost per call grows with the context, so at a slice boundary the work moves to a fresh
thread that starts from a short **handoff** instead of the whole history.

The work after the boundary belongs to the new thread, a task just asked for included: hand off first, and the new
thread does it. With no work left at all, write no handoff, reply that the work is done, and stop.

## Steps

1. **Close the slice.** Commit and push what is done. Name anything half-done: the file, the branch, what is
   missing. Stop background work you started (a Monitor, a watcher) or name it in the handoff. Start no new work
   here, not even a small task that came with the boundary.
   Done when `git status` shows no change the handoff does not name.

2. **Write the handoff** to `~/.kitchen-setup/handoffs/<issue>-<n>.md`, outside the checkout. `<issue>` is the issue
   number, or the branch name when there is none; `<n>` is one more than the highest existing number for it
   (`ls ~/.kitchen-setup/handoffs/`). It holds, in this order:
   - **Goal**: the outcome, in one or two sentences.
   - **Checklist**: each acceptance item with its evidence (test, command and output, link) or its state.
   - **Decisions**: each choice made and why, one line each.
   - **Next step**: the one action the new thread takes first, concrete enough to start without asking. A task
     just asked for goes here word for word.
   - **Links**: the issue, PRs, ADRs, files and commits, as links or paths, in place of copies of their content.

   The new thread reads the handoff and nothing of this thread, so write what it cannot find by looking.
   Done when the file exists and `wc -c` gives at most 80000 bytes (about 20k tokens). A longer one replaces
   copies with links.

3. **Start the next thread**. The user asked for it: the Box's instructions make this skill their standing
   request for a new thread at each slice boundary. Use T3's MCP tool `t3_thread_launch` (Claude Code lists it
   deferred as `mcp__t3-code__t3_thread_launch`: load it with the tool search first). Pass a `title` naming the issue and the
   slice, and as `message` the handoff file's content, followed by the line
   `This thread continues from <path of the handoff>. Take the next step.`
   Omit `projectId`, the model and the modes, so the thread inherits them. When this thread runs in a worktree, pass
   `workspaceStrategy: {"type": "existing_worktree", "worktreePath": "<the worktree>"}`.
   Without T3's tools (an agent run outside T3), give the user the handoff's path and the prompt
   `Read <path> and take its next step.` for a new session, and go to step 4.
   Done when the tool returns the new thread's `link`, or the user has the path and the prompt.

4. **Settle this thread.** Reply with the new thread's `link` (or the path and prompt) and the handoff's path,
   then stop. Take no further step of the work here: the new thread owns it.
   Done when the reply is sent.
