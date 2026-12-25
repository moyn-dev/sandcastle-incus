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

1. **The tick runs the card's ask.** `pull_status::refresh_now(token,
   launcher, record)` is the body of the card's `refresh_behind`, awaited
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
2. **Which Boxes are due.** Running Boxes of the kept listing (`sc::kept()`,
   never a new `sc ls`), whose status is older than 2 minutes and that the tick
   did not ask about within as long, the longest unread or untried first, so a
   Box whose ask keeps failing waits behind the others. 8 a pass, 2 of one launcher
   (one after another), 4 launchers at once; none starts after the pass is 8 s
   old. Ticks never overlap (`Ticks::every`).
3. **Only the launcher's own token as it is now** (`github::own_token_now`):
   the newest sign-in's in this process (app mode) or the grant's while it
   lasts another minute (launcher mode). It is never renewed by the tick and
   is never the App's or another person's. Without one, the launcher is
   skipped and their statuses age.
4. **A budget around each ask, not a second read path.** The ask runs inside
   `github::within_reserve(left, ask)`, a task-local guard. `github::hidden`,
   which every live answer passes through, notes each answer in it. After an
   answer that leaves a fifth of `x-ratelimit-limit` or less, that has no rate
   limit headers, or that uses the launcher's last request of 600 an hour, the
   ask fails with `Reserved` before its next request. The ask then keeps
   nothing, as a card's failed ask keeps nothing, and notes no `<key>:failed`,
   so the card shows no stale state for it. The repository's answer is the
   exception (`github::refused`): a refusal at the reserve is GitHub's answer,
   so it is stored as the card stores it, the ask ends there, and the pass
   stops for that launcher. Cards are never limited: outside the guard nothing
   changes.
5. **Backoff per launcher** (`pull-refresh:hold:<user>`): until the reset
   GitHub gave after the reserve or a rate limit (a minute without one), and
   from a minute doubling to 30 minutes after any other failure (`5xx`, a
   timeout, a `401`). A wait is never shortened (`Hold::wait_until`), and a
   failure after an answer at the reserve waits for that answer's reset too,
   when it is later than the backoff.
6. **Readers apply the launcher's stored refusal as the card does; the
   writer does not.** `pull_status::cached_for(viewer, record)` is the card's
   check: when the viewer launched the Box and GitHub's last answer to them
   (`visibility::stored`, under the Box's own target), of any age, refuses the
   repository, it gives no status. The count and the Warnings page leave out a
   pull request's row when a refused Box of the person lists it in its cached
   status or the row's url is of that Box's target
   (`warnings::without_refused`). The refusal is looked up under the Box's
   target, never under the pull request's url, which carries a renamed
   repository's new name. The session page (`/stats/sessions/{id}`) gives no
   `pull`, and the session judge's evidence reads the status as the Box's
   launcher would (`page::pull` with no viewer), since the launcher reads the
   judge's answer. Another viewer gets what the card gives them. The Warnings
   writer treats a refused Box as v0.96.0 does: rows and dismissals stay as
   they are, so access coming back finds them unchanged. Without the readers'
   filter, a status the tick kept before GitHub revoked access would stay
   counted and listed, which v0.96.0 never showed without a card.
7. **Switch** `KITCHEN_PULL_REFRESH`, default on, read by the tick's `when`
   and by each pass. Nothing of the tick runs at boot.

## Consequences

- The status, its key and its `checked_at` are as in v0.96.0. The Warnings and
  the session page apply the launcher's refusal (6). No migration, no new key
  for statuses, no legacy fallback.
- A tick and a card asking at once are two cards: whoever takes the lock asks,
  the other asks nothing.
- The busiest Box (its own pull request and ten follow-ups, 48 requests) has
  the card's 60 s for its whole read. If GitHub is slow enough to miss it, the
  ask fails and keeps nothing, as a card's does today; the tick asks again 2
  minutes later.

## Known limits

- The reserve is judged from the answers the tick receives. Requests the
  person's own pages or tools make between two passes are not seen, so the
  first request of a launcher's next ask can be sent when the person has
  spent into the reserve themselves; its answer stops the tick.
- An ask stopped at the reserve wastes the answers it had.
- Statuses a refusal hid stay cached as on the card (7 days); every reader that
  shows them to their launcher applies the refusal (6). Rows the refusal
  hides stay open, and **Dismiss all** dismisses them too, so they stay
  dismissed when access comes back. Anyone who may see a Box may ask for its
  session's evaluation; the judge's evidence follows the launcher's refusal
  whoever asks, so a teammate gets no pull request evidence while the
  launcher is refused.
- **The count's cost**: with no failing pull request's row it is the row
  query alone. With one, it reads the person's Boxes, one stored answer per
  repository of them and one cached status per refused Box. The Dashboard
  stream builds a frame every second, so a person with 10 warnings of Boxes of
  one repository costs 3 reads a second per stream (v0.96.0: one `COUNT(*)`).
  The frame already reads more than that per Box.
- **A rerun on the same commit**: the tick keeps its check answers under
  `pull-checks-tick:`, apart from the cards' `pull-checks:`, so a card reuses
  only a pass a card fetched, as in v0.96.0. The tick reuses its own pass for
  10 minutes, so a rerun that fails on the same SHA can reach the Warnings up
  to 10 minutes late when no card asks.
- **Timing**: a Box is due 2 minutes after its last answer. Ahead of it, each
  four Boxes of other launchers whose GitHub takes the 60 s deadline cost a
  pass of about 59 s plus the gap to the next tick (up to 12 s), since no Box
  starts after a pass is 8 s old. With eight such Boxes ahead, a failing check
  reaches the status about 2 + 2.4 + 1 minutes after it is pushed (due, two
  slow passes, its own ask), and the Warnings tick (every 15 s, up to 3 s
  jitter) adds up to 18 s: about 6 minutes at worst. Without slow Boxes ahead
  it is about 2.5 minutes.
- **Another `404` at the reserve**: only the repository's answer is kept at the
  reserve (4). A `404` or `403` of a later request at the reserve still ends
  the ask with `Reserved`.
- **A stop after partial writes**: an ask stopped at the reserve keeps no
  status, but the check, review and recent-pull caches and the task outcomes
  it wrote before the stop stay. They are GitHub's own answers; the check
  and review answers are the tick's own (`pull-checks-tick:`), and the recent
  pulls (40 s) and task outcomes are used as a card's would be.
- **Checks on private repositories**: the stock App grants neither `checks`
  nor `statuses`, so a pull request of a private repository has `checks: none`
  after the tick, as on the card. Adding those permissions to the manifest is
  an operator decision.
