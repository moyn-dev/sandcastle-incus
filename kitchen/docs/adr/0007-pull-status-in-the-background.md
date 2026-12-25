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
   as it was, so a card and the tick write the same status, and the one read
   later wins, whichever writes last (decision 5).
2. **Only the launcher's own token, as it is now.** `github::own_token_now`
   gives the token `GitHubSource::Mcp` would, without renewing it: the newest
   sign-in's in app mode (and with simulated GitHub), the grant's access token
   while it lasts another minute in launcher mode. A grant due for renewal is
   renewed by its own path. Never the App's installation token, never another
   person's. A launcher without one is skipped and their statuses keep their
   age; after a deploy in app mode that is everyone until they sign in.
3. **Only a complete read is published.** The tick reads a Box's status
   exactly as the card's ask does (`pull_status::asked`, over the `Asks`
   trait): every pull request the status names, ten at most and the Box's own
   always, each open one with its checks and review, through the same
   `pull-checks:` cache, where a source of the checks GitHub refuses (`403`
   or `404`) counts as no check. Anything less publishes nothing: a failure,
   the Box's deadline, or the budget running out mid-read. The Box keeps its
   status with its age and is asked again in a later pass. So a status always
   means one whole read at its `checked_at`, whoever wrote it, and the
   Warnings open and close on statuses by the rules of before #554.
   Review 2 of PR #600 found that partial reads (sources carried forward with
   their old read times, four pull requests a pass in rotation) broke those
   rules in new ways each round; this premise replaces them.
   **A status is as old as its oldest answer.** A read may reuse a pass kept
   in `pull-checks:` up to ten minutes earlier, so its `read_since` is when
   GitHub gave its oldest answer, each pull request's `read_at` is that of its
   own, and `checked_at` is when the read started (the card's age and the
   20 s and 2 min freshness keep reading it). Review 3 found two ways an older
   read replaced a newer one, both because a status was stamped when it was
   written, not when its answers were read: a pass reused just before it
   expired and written after a card's newer failure, and a pass's answer
   shared with a second Box after a push. Ordering every write by
   `read_since` removes both; `checked_at` was not made the oldest answer's
   time, since a card would then show `as of 9 minutes ago` right after it
   asked, and ask on every poll.
4. **What it asks about, and how much.** Running Boxes of the kept listing
   (`sc::kept()`, never a new `sc ls`) whose status is older than 2 minutes
   and that it did not ask about in 2 minutes, oldest first; 8 a pass, 2 of
   one launcher, 4 launchers at once (each asks one request at a time, so 4
   in flight). No Box starts once the pass is 8 s old. Each launcher has a
   budget in the database cache (`pull-refresh:<user id>`): 600 requests in
   a fixed hourly window and 100 in any 5 minutes, each reserved before it is
   sent. **A read is admitted against its exact requests, in two steps**:
   the repository and the lists (2 to 4 requests by the Box's kind), then,
   from what they name and which passes are kept, each pull request's
   details (`Listing::requests`: its own answer unless the Box is that pull
   request's, and 3 for its checks and review unless a pass is kept). A step
   starts only when the budget has room for all of it, and has 2 s for each
   of its requests (`REQUEST_SECONDS`), four times what GitHub usually
   takes. The busiest read, an issue's Box with ten follow-ups and its own
   older pull request, is 48 requests (`MOST_REQUESTS`) and has 96 s at most;
   it fits a fresh budget (100), so every Box completes in some pass. A Box
   whose details do not fit what is left spends only its lists, and is asked
   again 2 minutes later; a read whose pull request changes between its list
   and its own answer asks those checks again, and may then run out of budget
   and publish nothing. Not a skip: skipping busy Boxes would leave exactly
   the issue Boxes with many pull requests, the ones most likely to fail,
   without warnings. Each answer's `x-ratelimit-remaining` is read before the
   next request: at a fifth of `x-ratelimit-limit` or less (1,000 of a
   person's 5,000) the launcher is not asked for until `x-ratelimit-reset`,
   so the tick never sends one of the person's own 1,000, and an answer
   without it stops the launcher for the pass (simulated GitHub sends none and
   is exempt). A rate limit (`RateLimited::of`) waits for its reset, or 60 s;
   a server error or a timeout doubles a wait from 1 to 30 minutes; no wait
   shortens a longer one already known; a `401` keeps the token's fingerprint,
   that token is not used again, and every answer the launcher's pass read
   with it is discarded, so an allow read before the rejection never replaces
   a refusal. **Each Box asks its own questions**: no answer is shared between
   Boxes in a pass (review 3 removed that dedupe), nor between launchers,
   beyond the `pull-checks:` cache, which the cards shared before #554 and
   whose reused pass keeps the time GitHub gave it.
5. **Typed outcomes, then a fence.** A Box's asks give `Found`, `NoPull` or
   `Refused` (the repository check said no) and write nothing but the
   `pull-checks:` cache. `Asked::publish` takes the card's lock
   (`<key>:refreshing`) and checks the fence first: the record still has the
   Launch it asked for (`launched_at`), the launcher still has the token it
   asked with (its fingerprint), and no `401` to that token is stored. Only
   then it keeps the launcher's answer for the repository
   (`visibility::store`) with the time it was asked, never over an answer
   asked later, so a refusal a card stored while the tick asked stands, and
   the status only while that newest answer allows. **Every status write is
   conditional** (`pull_status::keep`), the card's and the tick's alike,
   under the Box's lock: it replaces the kept status only when that one was
   read earlier, by `read_since` first and `checked_at` next, so an older
   read never replaces a newer one, whichever ends last. Nothing is written before the fence
   or undone after it: a relaunch after the check leaves the status under the
   old Launch's key (`box-status:<machine>:<launched_at ms>:<target>`, so a
   relaunch starts from none), and a refusal stored after it hides the status
   wherever it is read: the card, the Warnings page's details and the
   session page (`visibility::stored`). A refusal is established by the
   repository check alone, never by a pull request's `404`.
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
  GitHub App's user token can do no more than the App, so on a private
  repository both sources answer `403`/`404`, and the tick publishes the
  status with `checks: none`, exactly as the card's ask shows it today: state,
  review and mergeability refresh, failing-check warnings do not open, and a
  warning a readable failure opened closes at the next whole read that cannot
  read it, as it would after a card's ask. With only one source granted, a
  failure in the other is not seen, by the card or the tick. Whether an
  install's App grants them is to be verified on gutemine; adding them to the
  manifest is the operator's decision under #554.
- The default is on: it is the feature, and it uses only a launcher's own token
  within a budget. Off is safer for a launcher's rate limit alone.
- A status from before this deploy is under the old key
  (`box-status:<machine>:<target>`). `pull_status::cached` and the card read it
  when the new key has none and the Box was launched before this Kitchen
  first booted with the new key (`box-status:keyed-since`, added once, at
  boot, by `pull_status::mark_keyed`, and kept 8 days). The argument: only a
  Kitchen of before #554 writes the old key, and a deploy stops it before
  this one boots, so every status under the old key was written before that
  boot. A Box launched since has none of its own there; one kept there is an
  earlier Launch's, however late its ask ended, and is not read. For a Box
  launched before, it is exactly what the Kitchen of before #554 showed, the
  race it had between a relaunch and an ask that ended after it included, so
  the deploy shows no more and no less. A time bound after `launched_at` (60 s
  in review 2) was not sound: an ask of before #554 took its record before
  it waited for the Box's lock and started its 60 s only then. The fallback
  can go a week after the deploy, when every status under the old key has
  expired (7 days); a later boot after the mark expires notes a later time,
  when no such status is left.
- The card reuses a pull request's passing checks for up to ten minutes
  (`pull-checks:`, as before #554), and so does the tick: a check run again
  on the same commit that fails shows once the pass expires and the Box is
  next due, within ten minutes, then up to two more until its status is
  older than 2 minutes and a pass picks it, plus that pass's wait for its
  turn: about 12 minutes, not two. Both read through one cache, and a reused
  pass keeps its read time, so neither keeps a status that holds an older
  pass over one that read the failure.

## Known limits

- **No dedupe.** Two Boxes of one repository each ask GitHub the same
  questions, in one pass or two, a few requests more for the launcher.
  Sharing answers between Boxes made a status hold an answer older than its
  read; sharing them across launchers would show one person what another's
  token read.
- **The budget assumes one server.** The tick runs in the server alone, and
  two Kitchen servers on one database would each run it: the stored budget is
  read, reserved and saved without a lock between them, so they could spend up
  to twice the budget. GitHub's own `x-ratelimit-remaining`, read on each
  answer, still stops both at the reserve.
- **One status's age is its oldest answer's.** A status that reused a pass
  read nine minutes ago counts as read then, so a card's newer read of
  another pull request of the Box, which reused no pass, replaces it, and
  the Warnings decide each pull request by its own `read_at`.
