---
name: deliver-issue
description: Deliver a GitHub issue end to end on a Kitchen Box. Implement it with poteto-mode and subagents, make the tests green, open a pull request, merge it and deploy it. Use when asked to deliver, ship or fully implement an issue, or to take an issue "all the way".
---

# Deliver an issue

**Deliver** means the issue's change is merged on the default branch and running where the repository deploys
to, with **evidence** for each of the issue's criteria. A step that needs a person is a **handoff**: post it on the
issue and keep going with everything that does not depend on it. Nobody watches the Box while you work.

Work on the Box's current branch (a Launch for an issue checks out `issues/<N>`). The repository's `AGENTS.md`,
`CLAUDE.md` and the files they point to set its test, lint, merge and deploy commands. Follow them over this skill.

## A small main thread

The main thread **orchestrates**: it keeps the checklist, briefs subagents, reads their reports and decides.

- **A fresh subagent per step.** Each step that implements, tests or watches (2, 3, 4, 5 and 7) runs in a fresh
  subagent, briefed with the issue, the checklist and the step. It reports what it did, the evidence and the
  commit; the main thread keeps the report, not the file dumps or logs.
- **Quiet waits.** Steps 4 and 7 wait by the `quiet-wait` skill: one blocking call or a waiting subagent, so the
  main thread wakes once, with the result.
- **A slice handoff after the merge.** When step 6 is done and the main thread's context is past 150k tokens,
  run the `slice-handoff` skill, so steps 7 and 8 run in a fresh thread. Its handoff file holds the checklist with
  evidence, the PR and the merge commit.

## Steps

1. **Read.** Read the issue with its comments (`gh issue view <N> --comments`), the issues and PRs it links, and
   the repository's agent instructions. Write the issue's acceptance criteria as a checklist: copy its "Done when"
   items, or write one checkable item per outcome it asks for.
   Done when every outcome of the issue maps to an item on the checklist.

2. **Implement with poteto-mode.** Invoke the poteto-mode skill (pstack). Give it the issue and the checklist as
   the task, and let it plan and hand the work to subagents. Every checklist item gets a test or a recorded run
   on the real artifact.
   Done when each item has its evidence: the test that covers it, or the command and the output that proves it.

3. **Green.** Run the repository's full test suite and its lint or check commands, for each part the change
   touches. Fix each failure at its cause until all of them pass.
   Done when every documented suite for the touched parts is green in one run on the final commit.

4. **Pull request.** Push the branch and open a PR with `Closes #<N>`, the checklist, and each item's evidence.
   Wait for CI by `quiet-wait` (`gh pr checks <PR> --watch`) and fix each failure.
   Done when every required check is green on the PR's head.

5. **Review.** Review the PR's diff with pstack's thermo-nuclear-review. Fix each confirmed finding, then repeat
   steps 3 and 4.
   Done when the review has no open confirmed finding and CI is green again.

6. **Merge.** Bring the branch up to date with the default branch, and resolve conflicts with the pstack skill
   for merge conflicts. Merge with the method that the repository's recent merged PRs used
   (`gh pr list --state merged --limit 5`). A merge that branch protection or a required review blocks is a
   handoff.
   Done when `gh pr view <PR> --json state` says `MERGED`, or the handoff is posted, and the main thread ran
   `slice-handoff` if its context is past 150k tokens.

7. **Deploy.** Deploy the merged commit through the deploy path the repository documents (its agent
   instructions, README, `docs/`, `mise` tasks or `Makefile` targets named deploy or release), exactly as written.
   Wait for the deploy by `quiet-wait`, then check that the deployed version answers with the change, using the
   documented check or the feature itself. A deploy that needs a person's login, approval or a secret the Box lacks is a handoff: post the exact
   commands that remain and what each one needs. A repository with no documented deploy is done at the merge.
   Done when the change is verified live, or the handoff is posted, or the repository has no deploy.

8. **Report.** Comment on the issue: the PR, the merge commit, the deploy and its check, the checklist with
   evidence, and every handoff still open.
   Done when the comment is posted and its link is your final answer.

## Handoffs

A handoff (to a person, not the `slice-handoff` to a thread) is one comment on the issue that names the person's action, the exact command or link, and what you
do after it. Post it once it is clear that the step needs a person. Then continue with every step that does not
depend on it, and repeat the handoff in the report.
