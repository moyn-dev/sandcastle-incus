# ADR-0007: The background refresh of pull request status runs the card's own ask

Date: 2026-12-25. Status: accepted, for #554 (step 3 of #567).

The Warnings page (#551) and its count read the cached pull request status of
each Box (`pull_status::cached`). Only a Box card's ask behind
`/boxes/{m}/status` filled it, so a pull request that began failing while no
page was open stayed hidden until a card asked again.

## Why this design, and not the one before it

Four rounds of PR #600 gave the tick a read path of its own: its own read of
GitHub, its own publish, its own dating and its own concurrency beside the
card's ask. Each review found new blockers in the code the previous round had
added: separate access, status and read-time stores, fences, carry-forward,
rotation, dedupe, `read_since`/`read_at`/`keep` ordering, a legacy key cutoff,
two-step admission, and a boot hook that broke `migrate --force` on an empty
database.

They shared one premise: **the tick is a second writer**. Every guarantee the
card's ask has (refusal before status, one ask per Box at a time, stamping,
`401` and deadline handling) had to be derived again for it, and each round
missed some. The live Kitchen (v0.96.0) already supports two cards of one
launcher asking at once. A tick that is exactly one more card needs none of
those guarantees re-derived.

## Decisions

1. **The tick runs the card's ask.** `pull_status::refresh_now(launcher,
   record)` is the body of the card's `refresh_behind`, awaited
   instead of spawned. It takes the same `<key>:refreshing` lock, has the same
   60 s deadline, asks the repository first and stores the answer
   (`visibility::store`) and keeps the status under the same key only while it
   holds the lock. A background refresh is a card of the launcher that was
   open, with one difference: its failure notes no `<key>:failed`
   (`Asker::Tick`). That stamp holds every card's next ask for 30 s, so a
   transient `502` of the tick would leave a card opened right after it
   stale and unasked, where v0.96.0's card asks at once. The tick's failures
   wait in its own backoff (5). The tick writes no status and has no publish
   path.
   It also passes the card's own gates for the launcher
   (`pull_status::card_would_ask`): no ask while their answer is younger than
   20 s, within 30 s of a stored refusal, or within 30 s of a card's
   `<key>:failed`. These are `of`'s three checks, read again in the tick's own
   path: `of`, which a card waits for, is main's code unchanged in order and
   awaits. A Box the card would not ask about is not picked (2) and takes no
   place in the pass; `refresh_now` checks again before it asks
   (`Asked::Skipped`, no try noted), so the Box is asked once the gate ends.
2. **Which Boxes are due.** Running Boxes of the kept listing (`sc::kept()`,
   never a new `sc ls`), whose status is older than 2 minutes and that the tick
   did not ask about within as long, and that the launcher's card would ask
   about now (1), the longest unread or untried first, so a Box whose ask keeps
   failing waits behind the others. 8 a pass, 2 of one launcher
   (one after another), 4 launchers at once; none starts after the pass is 8 s
   old. Ticks never overlap (`Ticks::every`).
3. **Only the launcher's own token as it is now** (`github::own_token_now`):
   the newest sign-in's in this process (app mode) or the grant's while it
   lasts another minute (launcher mode), read again before each Box, so a
   token that ran out while the Box before was asked about is not sent. The
   ask itself reads it once more after it holds the Box's lock, where a card
   reads its own, so a token that ran out while the lock was awaited is never
   sent either: the ask fails without a request. It is
   never renewed by the tick and is never the App's or another person's.
   Without one, the launcher's remaining Boxes are skipped and their statuses
   age. A token that cannot be read (a grant written with another `APP_KEY`)
   skips only that launcher, logged once until it reads again; the pass goes
   on for the others.
4. **A budget between asks, never within one.** Each ask runs inside
   `github::counted(ask)`, a task-local counter that `github::hidden`, which
   every live answer passes through, updates with the answer's rate limit
   headers. It limits nothing: an ask once started runs to its end exactly as a
   card's, and only what ends a card's ask ends it: GitHub's own answers (a
   rate-limited `403`/`429`, a `401`, a server error or an answer that cannot
   be read), a transport error, or the 60 s deadline. So the tick never holds a
   Box's lock without keeping what it asked, except where a card would fail too.
   The next ask of the launcher starts only when the last answer of the ask
   before said what is left of the token's rate limit and that it is more than
   a fifth of `x-ratelimit-limit`, and while the launcher has sent fewer than
   600 requests this hour. An answer at the reserve holds the launcher until its
   reset (5); one that did not say stops only the pass. So the tick leaves the
   person **a fifth of the limit, less at most one ask (48 requests)**, and
   sends at most 600 requests an hour plus at most one ask. Cards are never
   limited: outside the counter nothing changes.
5. **Backoff per launcher** (`pull-refresh:hold:<user>`): until the reset
   GitHub gave after the reserve or a rate limit (a minute without one), and
   from a minute doubling to 30 minutes after any other failure (`5xx`, a
   timeout, a `401`). No wait is shortened by another: a failure whose ask
   ended at the reserve waits for that answer's reset when it is later than
   the backoff, and a secondary limit's `Retry-After` of 60 s in an answer at
   the reserve waits for the reserve's reset. GitHub's reset
   (`Hold::rate_until`) is the person's quota, applied whatever token they
   hold, so it outlives a new token. The backoff (`backoff_until`) and a Box's
   last try (`pull-refresh:tried:<id>`) count only with the token they were
   learned with (a SHA-256 digest, never the token): after a new sign-in or
   grant the person's card would ask at once, and so does the tick. The hour's
   budget of 600 stays.
6. **Readers are as in v0.96.0**, except for the launcher as viewer of check
   results (see "Decision: check results after lost access"). The Warnings
   writer, the session page and the session judge read the cached status
   exactly as on main. The tick adds no reader filter and no
   key of its own: its check answers share the cards' `pull-checks:` key, so
   a card that fetched a failure and the tick reuse the same answer, as two
   cards do.
7. **Switch** `KITCHEN_PULL_REFRESH`, default on, read by the tick's `when`
   and by each pass. Nothing of the tick runs at boot.

## Decision: what the background refresh may show

Decided by thieso2 on 2026-12-25: the background refresh may show and store
what an open card of the launcher would, including the known limits below and
pull request details it read before a later refusal. The baseline the tick is
measured against: **every reader is in the state v0.96.0 would be in if the launcher's
card had been open and asked at the tick's times.** Data the launcher was
allowed to fetch, shown to the readers v0.96.0 shows a card's status to, is
not a leak. Rounds 5 to 7 of PR #600 measured the tick against v0.96.0 with
no card ever open instead, and added reader filters (refusal filters in the
Warnings count, page and session page, the launcher's refusal on the judge's
input, a separate `pull-checks-tick:` key). Each filter brought new blockers
(dismissals, a renamed repository, a refused stopped Box hiding another Box's
row, a teammate's judge losing evidence, the tick reusing an obsolete pass
after a card saw the failure), and they are removed.

Known limits under this baseline, each as in v0.96.0 with a card open:

- A refusal after a tick read leaves the cached status visible to the same
  readers as after a card read: the session page and the judge show it until
  it ages out (7 days), as on main. The Warnings and the launcher's card no
  longer do (see "Decision: check results after lost access").
- A session evaluation can carry pull request evidence that only the tick
  fetched, also after a later refusal, as it carries a card's.
- A card opened within 20 s (`FRESH_SECONDS`) of the tick's read shows the
  tick's status without asking, as it shows another card's.
- A card within 10 minutes of the tick's passing checks reuses that pass, and
  the tick reuses a card's, as two cards share them. A rerun that fails on
  the same commit shows when the pass is 10 minutes old.

The things the baseline does not allow, and the tick does not do: a tick
failure holds back no card (1), the tick starts no ask once the launcher is at
their reserve, so it spends at most one ask (48 requests) of it (4), and it
starts each ask only with the launcher's own unexpired token (3).

## Decision: check results after lost access

Decided by thieso2 on 2026-12-25 for PR #611, once the App reads private
repositories' checks:

1. **Agents in Boxes may read check results.** In launcher token mode a Box's
   token is the person's App user token, so its agents read check runs and
   commit statuses of every repository the person can read. A repository's
   reviewed `[[github.grants]]` may ask for `checks: read` and
   `statuses: read`, and the grant endpoint does not refuse them. Read access
   only. No code change.
2. **A launcher who can no longer read a repository must not see its
   failing-check warning, title or link, nor a fresh shared status on their
   card.** The readers cannot ask GitHub (the Warnings count renders every
   second in a stream), so "check the launcher's access first" means: the
   launcher's **stored answer** for the Box's own repository
   (`visibility::stored`, keyed by the Box's stored target, as the card's and
   the tick's asks store it) must be **an allow given within a window**.
   Nothing stored, a refusal or an older allow hides. The filter is in the
   readers only: no row is closed and no dismissal changes, so a warning comes
   back as it was, dismissed or not, once an allow does.
   - **Warnings** (`warnings::count`, `shown`, "Dismiss all", "Show them
     again"): a failing pull
     request row is shown when a status of some Box of the launcher lists it
     and that Box's repository has an allow younger than 10 minutes
     (`warnings::ALLOWED_FOR`). Another readable Box of the launcher keeps a
     row shown that a refused one also lists, and a renamed repository is
     judged by the Box's stored name, not the pull request's URL. "Dismiss
     all" dismisses and "Show them again" undismisses only what is shown, so
     a hidden row keeps its dismissal either way. The window outlasts the
     tick's cadence (a running Box is asked every 2 minutes, about 6 in the
     documented queue), so an active launcher's warnings do not flicker. The
     tick picks Boxes as before: it skips one while the shared status is
     younger than 2 minutes and takes the oldest first. A single "Dismiss"
     judges its row like "Dismiss all": a hidden row is a `404`. A launcher
     without a token (signed out, app mode after a restart) or in a long
     backoff loses the warning until their next ask.
   - **The card** (`pull_status::of`): a fresh status (under 20 s) is given to
     its launcher without asking only on an allow younger than 80 s
     (`OWN_ALLOW_SECONDS`, the 20 s freshness plus the 60 s deadline of one
     ask, so the launcher's own asks always qualify). Otherwise the card hides
     GitHub's fields (`github_hidden`) and asks nothing beside that status, so
     another viewer's result is never overwritten. Behind an older status it
     asks as before, and a failure sets the Box-wide `<key>:failed` as before.
     `card_would_ask` is unchanged: the tick asks where the card would.
   - **Fail closed beside a teammate's fresh status** (thieso2's choice A,
     2026-12-25). Nothing asks with the launcher's token while the shared
     status is fresh, so a teammate's open card, which keeps it fresh, also
     keeps the launcher's allow from being renewed. Once that allow is older
     than 10 minutes the launcher's failing-check warning, title and link are
     hidden, until the status ages and their own full ask (card or tick)
     allows them again; the same row then returns, dismissed or not. **A
     launcher sees a failing-check warning only within 10 minutes of their
     own last full check.** An access-only ask beside a fresh status, and the
     tick judging by the launcher's own read, were built and dropped: each
     review round found a new way for them to overwrite or hold back a
     teammate's shared result.
   - **Each Warnings action is one transaction.** "Dismiss", "Dismiss all"
     and "Show them again" each run in one `db::transaction`, tried once,
     that first writes to the person's rows (`write_first`), then reads them,
     judges which are hidden, and writes. The first write takes SQLite's
     write lock and waits out the busy timeout for it once, as main's one
     `UPDATE` does; one that read first would fail at once beside another
     writer (#336). Holding the lock throughout, neither the writer nor
     another action interleaves into a state main cannot reach, and a hidden
     row keeps its dismissal. Hidden rows are judged only among the rows the
     action's update selects. Id bounds and re-checks at the write were tried
     first and each opened a new interleaving.
   - **Access answers are stored as on main.** `visibility::store` writes
     every answer over the one before, dated when it is stored. Ordering
     answers by when their request started was built and dropped: a request's
     start says nothing of when GitHub judged it, and each ordering rule
     reviewed either dropped a newer refusal or let a waiting allow win.
     Main's races remain, no wider: a slow allow stored after a newer refusal,
     or a request that read an allow just before a refusal, can show data once
     until the launcher's next ask.
   - **A hidden card hides the recorded title and issue state too.** Beside a
     fresh shared status without the launcher's own allow under 80 s, the card
     leaves out the title and issue state a webhook recorded, as well as
     GitHub's fields: a title edited after the launcher lost the repository
     never shows.
   - **Residual window**: a launcher who lost access sees a failing-check
     warning for at most 10 minutes after their last allow, and a fresh
     status on their card for at most 80 s after it. That is GitHub's last
     answer to them, never someone else's.
   - **Other viewers keep what they get today**: a teammate's card, the
     session page and the session judge's evidence are unchanged. The launcher
     viewing the session page is not covered by this decision.
3. **Admin Statistics count check results only of repositories the viewer can
   read.** An admin's unfiltered totals (`task_view`, `counted_for_an_admin`)
   still count the shared Boxes they cannot see, with their merges, but their
   pull requests' `checks_green` is dropped before counting, so such a task is
   "pull request opened, checks unknown", never "checks green". Which
   repositories the admin can read is the page's own `readable` set: the
   repositories of sessions `Visible::of` lets them see (one GitHub ask per
   repository per view, as before) and their own launches asked live. No new
   GitHub request. The outcome refresh (`task_outcomes`) still records what
   it reads; only the reader filters.

## Consequences

- The status, its key and its `checked_at` are as in v0.96.0, and so is every
  reader (6). No migration, no new key, no legacy fallback.
- A tick and a card asking at once are two cards: whoever takes the lock asks,
  the other asks nothing. The tick's ask runs to its end (4), so a card that
  met its lock finds the tick's answer on its next poll, 3 s later within its
  follow-up run of 63 s, as it finds another card's; if GitHub fails the tick,
  it leaves no gate (no `<key>:failed`), so that poll asks at once. A card
  does not wait for a tick's lock: that would change the writer for every
  card that meets another ask, for a delay of one poll.
- The busiest Box (its own pull request and ten follow-ups, 48 requests) has
  the card's 60 s for its whole read. If GitHub is slow enough to miss it, the
  ask fails and keeps nothing, as a card's does today; the tick asks again 2
  minutes later.
- The tick is checked in the journal (`journalctl -u kitchen-web`). Each pass
  that had a Box due logs one INFO line per launcher, `a launcher's
  background refresh pass`, with `user` (the id), `boxes_picked`,
  `boxes_asked`, `boxes_skipped` (gated or lock held by then), `requests`,
  `remaining` and `limit` from the last answer in the pass that said them (with `ended="missing-rate-limit-header"` that is an earlier answer's), `ended`
  (`done`, `failure`, `reserve`, `missing-rate-limit-header`, `hourly-cap`,
  `no-token`, `waiting`, `pass-too-old`) and any wait in force,
  `rate_until` (GitHub's reset) or `backoff_until`; then one line with the
  totals, `the background refresh pass` (`launchers`, `boxes_asked`,
  `requests`). A pass with nothing due logs nothing, since one comes every
  10 seconds. No line holds a token, its digest or a repository name.

## Known limits

- The reserve is judged from the answers the tick receives, before each ask.
  Requests the person's own pages or tools make between two passes are not
  seen, so a launcher's next ask can start when the person has spent into the
  reserve themselves; it runs to its end (at most 48 requests) and its last
  answer stops the tick.
- **A token that runs out during an ask** is used to the ask's end, as a
  card's is: the tick reads the token again under the lock, then only before
  the next ask (3).
- **Timing**: a Box is due 2 minutes after its last answer. Ahead of it, each
  four Boxes of other launchers whose GitHub takes the 60 s deadline cost a
  pass of about 59 s plus the gap to the next tick (up to 12 s), since no Box
  starts after a pass is 8 s old. With eight such Boxes ahead, a failing check
  reaches the status about 2 + 2.4 + 1 minutes after it is pushed (due, two
  slow passes, its own ask), and the Warnings tick (every 15 s, up to 3 s
  jitter) adds up to 18 s: about 6 minutes for that documented queue, an
  estimate. About 2.5 minutes is for a healthy Box with no queue ahead of it.
  Neither bounds the launcher's own backoff (up to 30 minutes after repeated
  failures) or a wait for the reset after the reserve or a rate limit (up to
  an hour), and a launcher whose hour's budget is spent waits for the next
  hour.
- **Checks on private repositories**: thieso2 decided on 2026-12-25 that the
  Kitchen's GitHub App asks for `checks: read` and `statuses: read`
  (read-only). The manifest asks for both (`github_app::PULL_STATUS_PERMISSIONS`),
  so an App registered from now on has them. An App registered before does
  not take over a changed manifest: its owner adds both on GitHub, and then
  an owner of each installation's account accepts them. Until then GitHub
  keeps the installation at its old permissions, its tokens cannot read a
  private repository's checks, and the card and the tick show `checks: none`
  as before. The card does not tell "not granted" from "no checks"; the
  App's page (`/admin/github-app`, `sc kitchen github-app`) does: it asks
  GitHub what the App asks for now (`GET /app`, waited for 5 s at most,
  beside the installation sync and every repository the page asks about, so
  it adds no time to them) and, once the App asks,
  names each installation that has not granted them. The card and the tick
  read with people's sign-in tokens, so on a Kitchen deployed with a
  separate sign-in App (`--github-client-id`) that App needs both
  permissions too. The Kitchen holds no credential that says what that App
  asks for or what its installations grant (an admin's token can be of an
  older sign-in App, and one person's token sees only some installations), so
  the App's page shows a note of what it needs and does not judge it. A `none` read just before the approval is cached under
  `pull-checks:` for up to 10 minutes. A Box's default App token gets neither
  permission in `app` mode; a repository's reviewed `[[github.grants]]` can
  ask for them, and a launcher token carries them (accepted by thieso2 on
  2026-12-25, see "Decision: check results after lost access"). The operator's steps are in
  `docs/admin-developer-quickstart.html`, "3c. Deploy the Kitchen".
