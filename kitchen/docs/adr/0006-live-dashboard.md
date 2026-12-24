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
   and samplers, the jobs. A stream keeps the samples of the last hour that it
   read, and reads them again only when the table's newest sample id changed
   (`box_usage::History`); which samples count, and what they show, is decided
   by each frame's time. The attention panel reuses that activity read, and a
   page load keeps what it read for the person's next one in the process
   (`Samples::of_page`), so a load reads only what was sampled since.
   Writers signal nothing, and deadlines (a stale read, an expired pairing, a
   count older than five minutes) enter through `now`. A stream causes no `sc`
   and asks GitHub no data. It asks GitHub about access (item 5); only a page
   load starts the count of others' Boxes and the pull request statuses'
   refresh behind it, as step 1 does. One thing is new, and jobs write it, not
   streams: a stop, a start or a delete that succeeded notes the Machine's new
   state beside the kept listing (`sc::note`, under the listing's lock), and
   `sc::kept()` applies a note newer than the listing, so the card changes
   within the next frame instead of the next `sc ls`. A listing asked for after
   the note replaces it; an older one never writes back the old state.
4. **A stream serves the person's own Boxes alone.** Only the views `active`
   and `mine` have one. The Others and Deleted views, with their rows and
   counts, load and refresh with the page, with its access checks, as before
   step 2; the stream answers them 404. A frame carries no number of others:
   the page keeps the counts of others' Boxes and archives, their age and
   others' share of the running jobs from its last load. Nobody sees more of
   others than a page load shows them. Live Others and Deleted views are a
   follow-up.
5. **A stream is a page that asks again** (`http::handlers::dashboard_streams`).
   At open and every 30 s, the fastest of the polls it replaced, it reads the
   stored session row (with the `database` driver) and the person again, and
   asks GitHub what the person may do with the repository of each of their own
   Boxes, whose GitHub fields follow the answer, and the membership
   (`reach::membership`). With no token in the session it asks with the MCP
   tools' token, as `pull_status` does. A refusal is stored
   (`visibility::store`), so it hides the repository's Boxes everywhere at
   once; an allow is never stored. A refusal that cannot be stored still
   applies on the stream at once, to the launcher's card too.
   Each repository's ask, and the membership's, is a task of its own with its
   own 10 s deadline and number, so a late answer never replaces a newer one,
   and an ask that hangs delays no other: a refusal for one repository applies
   while another's ask still waits. Each frame is decided from the answers that
   count at that moment (`Viewer::answered`), with `Viewer::lists` and the rest
   of a page's functions: a refusal counts at once, and a live answer counts for
   the web terminal's 5 minutes, then what it allowed is hidden. Just before a frame or a ping is sent, the stream checks
   again that no newer answer came in and that no answer it used stopped
   counting, and builds the frame again if one did. GitHub saying that the
   person left the organization, or a session row that is gone, ends the stream
   at once with `end {reason}`; a frame that cannot be built while a refusal
   waits to be sent ends it with `error`, so a refusal is never held back. A
   person's streams share their asks: the streams of several tabs ask GitHub
   about one repository once an interval, in this process. One budget holds
   every ask they make, on one schedule: at most 600 in any hour, an ask past
   it is not made, and the interval stretches past 30 s when the own
   repositories and the membership need more. The stretch never lengthens an allow:
   it shows a launcher's cached GitHub fields for 40 s, then the card comes
   without them until the next allow. GitHub's rate limit pauses the person's
   asks until the latest reset it gave, and the live answers hold
   for their 5 minutes meanwhile.
6. **The stream is `EventStream::new` over a response-owned `stream::unfold`**,
   not a channel. Dropping the response (the browser left, the server stops)
   drops the loop with whatever it waited on. The framework ends the stream on
   shutdown without the end event, so the page reconnects to the new server,
   and a different `version` makes it reload.
7. **A connection lasts 15 minutes at most**, then ends with
   `end {reason:"reauth"}` and the page opens a new one. The new request passes
   the auth middleware, whatever the session driver: with a driver other than
   `database` the stream cannot read the session again, so this bounds how long
   a signed-out or expired session keeps a stream. A long response also never
   renews the session cookie, and the new request's response does.
8. **The first event of every connection is a complete frame.** There is no
   resume token: the page replaces its cards, order and panels with it in one
   state update, so lost events, a new order and cards that changed back all
   converge. Later events are `update` (changed cards, `order` when it changed,
   changed panels), `ping {version, authorized_at}` every 15 s and
   `end {reason}`. The panels are the counts and `counts_as_of`, the running
   jobs (the navigation's badge), attention, the warnings count, the archives
   and the banners.
9. **The page reconnects itself** (`useDashboardStream`), with a backoff of 1,
   2, 5, 10 and 30 s and a number per connection, and drops events of an older
   one and a reload that answers after a newer event or ping. A timer opens a new
   connection when a visible tab heard nothing for 40 s. A hidden tab closes
   its stream after a minute, with any retry it had queued, and opens it again
   when it is visible; a tab opened in the background does the same. Without
   a stream (the 30 s retry failed too, or no `EventSource`) it reloads the
   frame every minute and tries the stream again. One reload runs at a time.
   An end other than `reauth`, or a `reauth` whose new connection fails before
   its frame, first hides every GitHub field and the T3 parts, so nothing
   decided before the end stays visible past it.
   Then the page reloads, once a minute per reason (session storage, or the
   page's memory where the browser refuses it); the same end again within the
   minute is retried like a failed connection, so a page that meets it again
   never reloads in a loop. A `reauth` alone hides nothing: its new connection
   sends a complete frame at once.
10. **The page keeps an authorization deadline**: `authorized_at`, which every
   frame, update and ping carries, plus 45 s (the 30 s recheck and its 10 s
   asks). The server sets it when its newest recheck settled, so a late event,
   a ping too, never moves it past that. The page reads it by its own clock,
   offset from the Kitchen's at the connection's first frame. Past it, the
   cards, the open T3 sheet and the Deleted view's titles hide what GitHub says
   and the T3 parts until a new frame; after 5 minutes the page reloads its
   frame through Inertia first, which decides access again.
11. **A launcher's own card has the same gate on the page, the stream and the
    fallback** (`pull_status::of` and `pull_status::kept`, step 1's rule): its
    cached GitHub fields show while the status is younger than 20 s, and no
    stored answer stands in for the launcher's own ask. The stream's recheck,
    which asks GitHub live with the launcher's token every 30 s, is their own
    ask: on that stream alone, its allow shows their cached fields for the
    fastest recheck plus the ask's deadline (40 s; an open card on main asked
    every 45 s), even when the budget stretched the interval. The allow is held in the stream's memory, never stored; its
    refusals are stored. A stored refusal hides them with the recorded title and issue state
    (`visibility::denied`, in the row too). The gate applies before the card is
    hashed and serialized.
12. **Unchanged cards keep their object** in the page's state and the card is
    `memo`ized, so an update redraws only the cards it carries.
13. **Stop, relaunch and delete name their job.** A list's button gets the
    started job's id in the flash (`started_job`); the card is busy from the
    click and follows that job through `/jobs/{id}/state`, which now carries
    the job's redacted failure, so a newer job of the Box cannot hide how it
    ended. A refusal, a failed job and a request that did not arrive each leave
    a line on the card; a request another visit cancelled clears the busy state,
    and the next frame shows the job if one started. A dismissal on the Warnings
    page, one warning or all, takes them away at once and puts them back with an
    error line when it fails.

## What went away on the Dashboard

The per-card polls of `/status` and `/t3`, the `attention` partial reload, the
3 s reload while a job runs, the 3 s follow-up after `sc ls` was asked, and the
layout's `/warnings/count` poll. The endpoints stay for `sc`, MCP and the other
pages. The T3 sheet still reads the Box with `?fresh=1` while it is open.

## Consequences

- An open stream reads the database every second. The cost of one pass with
  20 Boxes is in `implementation-notes.md` (`tests/dashboard_stream.rs`, the
  ignored `projection_cost`). Each tab costs the same again.
- An open stream asks GitHub about the repositories of the person's own Boxes
  every 30 s, shared by the person's tabs and at most 600
  asks an hour per person. These asks are about access, not data: they
  are the defined exception to "an idle page asks GitHub nothing".
- Pull request statuses no longer refresh while a page stays open: only a page
  load asks behind them, and they show their age. Step 3 (#554) refreshes them
  in the background.
- A Kitchen without the `t3-attention` tick shows no T3 part on the cards, since
  a stream never reads a Box; its T3 sheet still does.
- The Others and Deleted views, and the numbers of others on every view, are
  as fresh as the page's last load: the stream refreshes none of them.
