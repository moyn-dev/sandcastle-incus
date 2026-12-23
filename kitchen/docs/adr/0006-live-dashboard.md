# ADR-0006: The Dashboard holds every card complete and its stream pushes the cards that change

Date: 2026-12-23. Status: accepted, for #567 (step 2).

Before this, the Dashboard rendered rows, and each card then asked for its own
status (`/boxes/{m}/status`, every 45 s) and its T3 state (`/boxes/{m}/t3`,
every 30 s). The page reloaded `attention` every 15 s, the list every 3 s while
a job ran, and the layout asked `/warnings/count` every 15 s. A page with
20 Boxes made more than 60 requests a minute, and a change waited for the next
poll of its card.

## Decisions

1. **A card is built per viewer and holds everything the page shows of a Box**
   (`actions::cards`): the row (`box_list::rows`), the status
   (`/boxes/{m}/status`'s `RowStatus`) and the T3 part (the list view of
   `/boxes/{m}/t3`, without links). The row and status are behind `sees`, the T3
   part behind `reach::find_box`'s rule: membership and `can_reach`. Attention
   covers the viewer's own Boxes only. The first response of `GET /` holds every
   card, so the page asks nothing per card. Its T3 part is there when the
   membership settles from what is stored (`membership::served_from_store`);
   otherwise the card says "T3: checking" until the stream's first frame.
2. **`v` is a hash of the card as serialized for its viewer.** The card holds
   times, never ages (the page ages a T3 read from the frame's `now`), so equal
   data gives an equal `v`, and an unchanged card is never sent again.
3. **Nothing new is stored.** Each stream builds its frame every second from
   stored state: the records, the kept `sc ls` listing, the caches of the ticks
   and samplers, the jobs. The samples of the last hour are read for all cards
   in one query each. Writers signal nothing, and deadlines (a stale read, an
   expired pairing) enter through `now`. A stream causes no `sc` and asks
   GitHub no data: only the page load asks behind its pull request statuses,
   as step 1 does.
4. **A stream is a page that asks again** (`http::handlers::dashboard_streams`).
   At open and every 30 s, the fastest of the polls it replaced, it asks what a
   request of the page asks, with the same functions: the stored session row
   (with the `database` driver), the person, who sees each Box of someone else
   (`Viewer::lists`), the archives and the counts, and the membership
   (`reach::membership`). Each ask is a task with a 10 s deadline and a number;
   an older answer never replaces a newer one, and a frame is built again when a
   newer decision came in while it was built. GitHub not answering holds the
   last decision, and the last yes of the membership, for the web terminal's
   5 minutes from the last live one; then the stream ends. A session that is
   gone ends it with `end {reason}`. Each stream asks with its own session's
   token: nothing is shared between streams.
5. **The stream is `EventStream::new` over a response-owned `stream::unfold`**,
   not a channel. Dropping the response (the browser left, the server stops)
   drops the loop with whatever it waited on. The framework ends the stream on
   shutdown without the end event, so the page reconnects to the new server,
   and a different `version` makes it reload.
6. **The first event of every connection is a complete frame.** There is no
   resume token: the page replaces its cards, order and panels with it in one
   state update, so lost events, a new order and cards that changed back all
   converge. Later events are `update` (changed cards, `order` when it changed,
   changed panels), `ping {version}` every 15 s and `end {reason}`.
7. **The page reconnects itself** (`useDashboardStream`), with a backoff of 1,
   2, 5, 10 and 30 s and a number per connection, and drops events of an older
   one and a reload that answers after a newer event. A watchdog reopens a
   stream quiet for 40 s on `visibilitychange`, `online` and `focus`; a hidden
   tab closes its stream after a minute. Without a stream (five failed opens,
   or no `EventSource`) it reloads the frame every minute and tries the stream
   again.
8. **The page keeps an authorization deadline**: the last event plus 30 s. On a
   resume past it, the cards hide what GitHub says and the T3 parts until a new
   frame; after 5 minutes without one the page reloads its frame through Inertia
   first, which decides access again.
9. **Unchanged cards keep their object** in the page's state and the card is
   `memo`ized, so an update redraws only the cards it carries.
10. **Stop, relaunch and delete name their job.** A list's button gets the
    started job's id in the flash (`started_job`); the card is busy from the
    click and follows that job through `/jobs/{id}/state`, which now carries
    the job's redacted failure, so a newer job of the Box cannot hide how it
    ended. A refusal, a failed job and a request that did not arrive each leave
    a line on the card. A dismissal on the Warnings page takes the warning away
    at once and puts it back with an error line when it fails.

## What went away on the Dashboard

The per-card polls of `/status` and `/t3`, the `attention` partial reload, the
3 s reload while a job runs, the 3 s follow-up after `sc ls` was asked, and the
layout's `/warnings/count` poll. The endpoints stay for `sc`, MCP and the other
pages. The T3 sheet still reads the Box with `?fresh=1` while it is open.

## Consequences

- An open stream reads the database every second. One pass with 20 Boxes, an
  hour of samples each, took about 110 ms of a release build on a Box with a
  load average of 320 on 32 cores, an upper bound (`tests/dashboard_stream.rs`,
  the ignored `projection_cost`; the breakdown is in `implementation-notes.md`).
  Each tab costs the same again. If several tabs cost too much, the samples are
  read only when a sampler wrote, and the batch read is shared per process.
- Pull request statuses no longer refresh while a page stays open: only a page
  load asks behind them, and they show their age. Step 3 (#554) refreshes them
  in the background.
- A Kitchen without the `t3-attention` tick shows no T3 part on the cards, since
  a stream never reads a Box; its T3 sheet still does.
- A Box someone else launched that appears while a stream is open shows at the
  next access ask, within 30 s.
