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
   (`visibility::store`), keeps the status under the same key only while it
   holds the lock, and notes `<key>:failed` as the card does. A background
   refresh is a card of the launcher that was open. The tick writes no status
   and has no publish path.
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
   so the card shows no stale state for it. Cards are never limited: outside
   the guard nothing changes.
5. **Backoff per launcher** (`pull-refresh:hold:<user>`): until the reset
   GitHub gave after the reserve or a rate limit (a minute without one), and
   from a minute doubling to 30 minutes after any other failure (`5xx`, a
   timeout, a `401`). A wait is never shortened.
6. **Switch** `KITCHEN_PULL_REFRESH`, default on, read by the tick's `when`
   and by each pass. Nothing of the tick runs at boot.

## Consequences

- The status, its key, its `checked_at`, the Warnings and the session page are
  as in v0.96.0. No migration, no new key for statuses, no legacy fallback.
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
- Statuses a refusal hid stay cached as on the card (7 days); the Warnings
  apply the stored refusal as in v0.96.0.
- **Checks on private repositories**: the stock App grants neither `checks`
  nor `statuses`, so a pull request of a private repository has `checks: none`
  after the tick, as on the card. Adding those permissions to the manifest is
  an operator decision.
