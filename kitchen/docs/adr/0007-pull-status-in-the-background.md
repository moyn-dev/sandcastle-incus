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
4. **What it asks about, and how much.** Running Boxes of the kept listing
   (`sc::kept()`, never a new `sc ls`) whose status is older than 2 minutes
   and that it did not ask about in 2 minutes, oldest first; 8 a pass, 2 of
   one launcher, 4 launchers at once (each asks one request at a time, so 4
   in flight), 25 s for one Box's asks. No Box starts once the pass is 8 s
   old. The busiest read, an issue's Box with ten open pull requests, is 44
   requests (`BOX_REQUESTS`: the repository, the branch, the 100 newest, the
   issue, and four for each pull request): one after another at about half a
   second each, it fits 25 s, which a 10 s deadline did not. A larger budget,
   not a skip: skipping busy Boxes would leave exactly the issue Boxes with
   many pull requests, the ones most likely to fail, without warnings. Each
   launcher has a budget in the database cache (`pull-refresh:<user id>`):
   600 requests in a fixed hourly window and 100 in any 5 minutes, each
   reserved before it is sent, and a Box starts only with 44 left, so a read
   is never cut short by the budget and its requests wasted. Each answer's
   `x-ratelimit-remaining` is read before the next request: below a fifth of
   `x-ratelimit-limit` (1,000 of a person's 5,000) the launcher is not asked
   for until `x-ratelimit-reset`, so their own pages keep the rest, and an
   answer without it stops the launcher for the pass (simulated GitHub sends
   none and is exempt). A rate limit (`RateLimited::of`) waits for its reset,
   or 60 s; a server error or a timeout doubles a wait from 1 to 30 minutes;
   no wait shortens a longer one already known; a `401` keeps the token's
   fingerprint and that token is not used again. In one pass a launcher asks
   each question once, so their Boxes of one repository or pull request share
   the answers. Answers are never shared between launchers beyond the
   `pull-checks:` cache, which the cards shared before #554.
5. **Typed outcomes, then a fence.** A Box's asks give `Found`, `NoPull` or
   `Refused` (the repository check said no) and write nothing but the
   `pull-checks:` cache. `Asked::publish` takes the card's lock
   (`<key>:refreshing`) and checks the fence first: the record still has the
   Launch it asked for (`launched_at`) and the launcher still has the token
   it asked with (its fingerprint). Only then it keeps the launcher's answer
   for the repository (`visibility::store`) with the time it was asked, never
   over an answer asked later, so a refusal a card stored while the tick
   asked stands, and the status only while that newest answer allows and no
   status checked after its own is kept. Nothing is written before the fence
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
  when the new key has none and it was checked at least 60 s after the
  record's `launched_at`: a card's ask behind runs within its 60 s deadline
  (`REFRESH_DEADLINE_SECONDS`, the `task::timeout` around the whole ask and
  its write) and stamps `checked_at` before it writes, so such a status was
  asked during this Launch, never by an ask that started before a relaunch.
  The rest of the statuses show at the deploy as before; one checked within a
  minute of its Launch is asked again. The fallback can go a week after the
  deploy, when every status under the old key has expired (7 days).
- The card reuses a pull request's passing checks for up to ten minutes
  (`pull-checks:`, as before #554), and so does the tick: a check run again
  on the same commit that fails shows within ten minutes, not two. The tick
  reads through the card's cache so that it never reads a failure the card's
  next ask would stamp over with an older pass.

## Known limits

- **Dedupe is per launcher and per pass.** Two launchers with Boxes of one
  repository each ask GitHub the same questions, and one launcher asks again in
  the next pass. Sharing answers across launchers would show one person what
  another's token read.
- **The budget assumes one server.** The tick runs in the server alone, and
  two Kitchen servers on one database would each run it: the stored budget is
  read, reserved and saved without a lock between them, so they could spend up
  to twice the budget. GitHub's own `x-ratelimit-remaining`, read on each
  answer, still stops both at the reserve.
- **A reused pass can still race a fresh read at the cache's expiry.** A
  card or a pass that read a passing `pull-checks:` entry just before it
  expired, while another ask read the check fail just after, can write its
  status a moment later, stamped later. Two cards could do the same before
  #554; the tick adds no new way to it.
