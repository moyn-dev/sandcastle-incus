# ADR-0007: Pull request status is refreshed in the background with each launcher's own token

Date: 2026-12-24. Status: accepted, for #554 (step 3 of #567).

Before this, a Box's pull request status was asked of GitHub only behind a
card's `/boxes/{m}/status`, with the viewer's token. The Warnings page and its
count read those cached statuses (#551), so a pull request that started to fail
while no page with Box cards was open did not show until a card asked again.
PR #553 tried a background refresh with the Kitchen App's installation token;
review removed it: it showed fresh private data to a launcher whose access was
gone, the App could not read checks, and it had no budget.

## Decisions

1. **One background writer.** The server tick `pull-refresh`
   (`actions::pull_refresh`, every 10 s) is the only code that asks GitHub for
   pull request status in the background. The card's ask behind `/status` stays
   as it was, so a card and the tick write the same status, and the newer one
   wins (the tick never writes over a status checked after its own).
2. **Only the launcher's own token, as it is now.** `github::own_token_now`
   gives the token `GitHubSource::Mcp` would, without renewing it: the newest
   sign-in's in app mode (and with simulated GitHub), the grant's access token
   while it lasts another minute in launcher mode. A grant due for renewal is
   renewed by its own path. Never the App's installation token, never another
   person's. A launcher without one is skipped and their statuses keep their
   age; after a deploy in app mode that is everyone until they sign in.
3. **What it asks about, and how much.** Running Boxes of the kept listing
   (`sc::kept()`, never a new `sc ls`) whose status is older than 2 minutes and
   that it did not ask about in 2 minutes, oldest first; 8 a pass, 2 of one
   launcher, 4 launchers at once, 10 s for one Box's asks. No Box starts once
   the pass is 8 s old. Each launcher has a budget in the database cache
   (`pull-refresh:<user id>`): 600 requests in a fixed hourly window and 50 in
   any 5 minutes, each reserved before it is sent. A rate limit
   (`RateLimited::of`) waits for its reset, or 60 s; a server error or a
   timeout doubles a wait from 1 to 30 minutes; a `401` keeps the token's
   fingerprint and that token is not used again. In one pass a launcher asks
   each question once, so their Boxes of one repository or pull request share
   the answers. Answers are never shared between launchers: each was given to
   one person's token.
4. **Typed outcomes, then a fence.** A Box's asks give `Found`, `NoPull`,
   `Refused` (the repository check said no) or `ChecksUnreadable`, and write
   nothing. `Asked::publish` keeps the status, and the launcher's answer for the
   repository (`visibility::store`), only when the record still has the Launch
   it asked for (`launched_at`) and the launcher still has the token it asked
   with (its fingerprint). The status key carries the Launch:
   `box-status:<machine>:<launched_at ms>:<target>`, so a relaunch starts from
   none. A refusal is established by the repository check alone, never by a
   pull request's `404`, and hides the launcher's own GitHub fields as before
   (`visibility::stored`).
5. **Two sources of checks.** The commit statuses and the check runs are read
   apart (`CheckAnswer` holds each as read or refused; `PullStatus::sources`).
   One that fails fails the checks even when the other is refused. A refused
   source keeps what it read last of the same pull request and commit, with
   that read's time (`pull_status::carried`), so a failing source that becomes
   unreadable keeps its warning open. A pull request no source could be read
   of is no observation: `warnings::write` neither opens nor closes on it
   (`PullStatus::checks_read_at`).
6. **A switch.** `KITCHEN_PULL_REFRESH` (default on) turns the tick off; the
   pass reads it too, so a restart is enough. Off, nothing in the background
   asks GitHub for pull requests and the statuses are as fresh as the last
   card's ask, as before.

## Consequences

- The Warnings page and its count show a failing pull request of a running Box
  within about 2 minutes, with no page open, as long as its launcher signed in
  since the last restart (app mode) or holds a grant (launcher mode).
- An idle Kitchen asks GitHub in the background: at most 600 requests an hour
  per launcher, far below GitHub's 5,000 an hour for a user token.
- The stock Kitchen App manifest grants neither `checks` nor `statuses`. A
  GitHub App's user token can do no more than the App, so with the stock
  manifest both sources are refused and every checked pull request is
  `ChecksUnreadable`: state, review and mergeability refresh, failing-check
  warnings do not. The card's ask has the same limit (it shows `checks: none`).
  Whether an install's App grants them is to be verified on gutemine; adding
  them to the manifest is the operator's decision under #554.
- The default is on: it is the feature, and it uses only a launcher's own token
  within a budget. Off is safer for a launcher's rate limit alone.
- A status from before this deploy is under the old key and is not read: every
  card asks once, and the tick asks for every running Box in its first passes.
