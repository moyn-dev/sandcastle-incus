# ADR-0006: The Dashboard holds every card complete and its stream pushes the cards that change

Date: 2026-12-23. Status: accepted, for #567 (step 2).

Before this, the Dashboard rendered rows, and each card then asked for its own
status (`/boxes/{m}/status`, every 45 s) and its T3 state (`/boxes/{m}/t3`,
every 30 s). The page reloaded `attention` every 15 s, the list every 3 s while
a job ran, and the layout asked `/warnings/count` every 15 s. A page with
20 Boxes made more than 60 requests a minute, and a change waited for the next
poll of its card.

## Decisions

1. **A card is built per viewer and holds everything the page shows of a Box
   but what GitHub says** (`actions::cards`): the row (`box_list::rows`), the
   samples (`CardStatus`: usage, activity, threads) and the T3 part (the list
   view of `/boxes/{m}/t3`, without links). The row and status are behind `sees`, the T3
   part behind `reach::find_box`'s rule: membership and `can_reach`. Attention
   covers the viewer's own Boxes only. The first response of `GET /` holds every
   card complete. Its T3 part is there when the membership settles from what is
   stored (`membership::served_from_store`). Otherwise the own views' cards say
   "T3: checking" until the stream's first frame, and the Others view, which has
   no stream, asks the membership in its first response, as each card's `/t3`
   did before. A Kitchen without the `t3-attention` tick has no snapshot to
   read: the T3 part is `ask` and the card asks `/boxes/{m}/t3` itself, as in
   v0.92.0.
2. **`v` is a hash of the card as serialized for its viewer**, but for the
   times of its last T3 reads. The card holds times, never ages (the page ages a
   T3 read from the frame's `now`), so equal data gives an equal `v`, and an
   unchanged card is never sent again. The `t3-attention` tick reads every Box
   every 15 s, which changed the read time, and with it the `v`, of every card
   at every tick: an idle Dashboard of 13 running Boxes was sent each card
   whole four times a minute. The read time is therefore left out of `v` and
   sent alone (`reads` in `update`), and the page ages the T3 part from it. The
   T3 part and the threads are read apart, so `reads` carries both times,
   `{t3, threads}`, and the page writes each into its own part: T3 that
   answers between the two reads must not date the threads of a failed read.
   A read that grows old still changes the card, since its `stale` is in `v`.
3. **The stream asks GitHub nothing about a Box.** What GitHub says on a card,
   the pull request status and what a relaunch changes (`changes`), comes from
   `/boxes/{m}/status` alone. Neither the page's props nor the stream's frames
   carry it. Each card asks `/status` once at mount, which answers from the
   cache with no GitHub wait, and then with main's `useBoxStatus`: every 45 s
   while the tab is visible, and every 3 s for 63 s while the answer is
   `refreshing`. `/status` follows `pull_status::of`'s gate: a launcher's
   cached status shows while it is younger than 20 s, and a stored refusal
   hides it. With one source, an Inertia reload that brings a refusal, or a
   page that browser Back restores from history, never shows an older pull
   request.
   The row's `title` and `issue_state` are the record's, which the webhook keeps
   current, unless a refusal is stored (`visibility::denied`), as before step 2.
   Server-side freshness of the statuses is step 3's (#554, ADR-0007): the
   `pull-refresh` tick asks with each launcher's own token, and `/status` finds
   its newer status.
4. **Nothing new is stored.** Each stream builds its frame every second from
   stored state: the records, the kept `sc ls` listing, the caches of the ticks
   and samplers, the jobs. A stream keeps the samples of the last hour that it
   read, and reads them again only when the table's newest sample id changed
   (`box_usage::History`); which samples count, and what they show, is decided
   by each frame's time. The attention panel reuses that activity read, and a
   page load keeps what it read for the person's next one in the process
   (`Samples::of_page`), so a load reads only what was sampled since.
   Writers signal nothing, and deadlines (a stale read, an expired pairing)
   enter through `now`. A stream causes no `sc`. Only a page load starts the
   count of others' Boxes and the pull request statuses' refresh behind it, as
   step 1 does. One thing is new, and jobs write it, not streams: a stop, a
   start or a delete that succeeded notes the Machine's new state beside the
   kept listing (`sc::note`, under the listing's lock), and `sc::kept()`
   applies a note newer than the listing, so the card changes within the next
   frame instead of the next `sc ls`. A listing asked for after the note
   replaces it; an older one never writes back the old state.
5. **A stream serves the person's own Boxes alone.** Only the views `active`
   and `mine` have one. The Others and Deleted views, with their rows and
   counts, load and refresh with the page, with its access checks, as before
   step 2; the stream answers them 404. A frame carries no number of others:
   the page keeps the counts of others' Boxes and archives, their age and
   others' share of the running jobs from its last load. Past five minutes, by
   the Kitchen's clock (each frame's `now` gives the page its offset), the page
   hides others' counts, and the badge counts the person's own jobs alone.
   Nobody sees more of others than a page load shows them. Live Others and
   Deleted views are a follow-up.
6. **A stream checks the session and the membership again**
   (`http::handlers::dashboard_streams`). At open and every 30 s, fixed, it
   reads the stored session row (with the `database` driver) and the person
   again, and asks GitHub about the membership (`reach::membership`), a task of
   its own with a 10 s deadline and a number, so a late answer never replaces a
   newer one. A yes counts for the web terminal's 5 minutes, then the T3 part is
   hidden; an unconfirmed membership hides it at once. GitHub saying that the
   person left the organization, or a session row that is gone, ends the stream
   at once with `end {reason}`; a frame that cannot be built while an
   unconfirmed membership waits to be sent ends it with `error`. Just before a
   frame or a ping is sent, the stream checks again that no newer answer came
   in and that the one it used still counts, and builds the frame again if not.
   Each build reads the membership answer again, so once it is a departure
   nothing more is sent.
7. **The stream is `EventStream::new` over a response-owned `stream::unfold`**,
   not a channel. Dropping the response (the browser left, the server stops)
   drops the loop with whatever it waited on. The framework ends the stream on
   shutdown without the end event, so the page reconnects to the new server,
   and a different `version` makes it reload.
8. **A connection lasts 15 minutes at most**, then ends with
   `end {reason:"reauth"}` and the page opens a new one. The new request passes
   the auth middleware, whatever the session driver: with a driver other than
   `database` the stream cannot read the session again, so this bounds how long
   a signed-out or expired session keeps a stream. A long response also never
   renews the session cookie, and the new request's response does.
9. **The first event of every connection is a complete frame.** There is no
   resume token: the page replaces its cards, order and panels with it in one
   state update, so lost events, a new order and cards that changed back all
   converge. Later events are `update` (changed cards, `reads` for cards that
   were only read again, `order` when it changed, changed panels),
   `ping {version, authorized_at}` once 15 s passed without another event (an
   update restarts that wait), and `end {reason}`. So a healthy stream sends an event
   at least every 15 s, and a tick can bring several updates, as its `sc ls`
   and its Box reads finish at different times. The panels are the counts and `counts_as_of`, the running
   jobs (the navigation's badge, and the person's own), attention, the warnings
   count, the archives and the banners.
10. **The page reconnects itself** (`useDashboardStream`), with a backoff of 1,
    2, 5, 10 and then every 30 s and a number per connection, and drops events of an
    older one and a reload that answers after a newer event or ping. A timer
    opens a new connection when a visible tab heard nothing for 40 s, and
    counts it as a failed connection, so a stream that a proxy holds back
    reaches the fallback. Only a frame resets the failures: a reopen on a
    resume or after `reauth` does not. A hidden
    tab closes its stream after a minute, with any retry it had queued and its
    fallback, and opens it again when it is visible; a tab opened in the
    background does the same. From a stream's first failure until its next
    frame (or without `EventSource`, from the start) the page reloads the
    frame, at once on the failure and then every 30 s, while the stream keeps
    retrying on its backoff, a quiet retry counted as failed by the same 40 s
    timer. Nothing makes that response land before the T3 parts expire (11):
    a stream that goes quiet right after a ping with an older `authorized_at`
    is found only by the 40 s timer, so its first reload can start after the
    deadline. The T3 parts are then hidden until that reload's authorized
    response brings them back. That reload sends `X-Dashboard-Fallback: 1`, and
    its response settles the membership itself, as the Others view's does, so
    no card waits at `checking` for a stream that is not there. One reload runs
    at a time. A view without a stream reloads its frame every 3 s, 12 times
    at most, while its load says `states_refreshing`, as v0.92.0 did. No
    reload of the page's own applies after a change of view: Inertia accepts
    a late answer of the same page and path, which would put the old view's
    Boxes and URL back. A navigation cancels the reload that runs and starts
    none until it finishes, and a change of view (back and forward too)
    cancels what still runs; a follow-up counts a cancelled try among its 12. An end other than `reauth`, or a `reauth` whose new connection
    fails before its frame, first hides the T3 parts; a failed renewal hides
    them once, so a later fallback reload that brings them back keeps them. Then the page reloads,
    once a minute per reason in session storage; the same end again within the
    minute is retried like a failed connection, so a page that meets it again
    never reloads in a loop. Where the browser refuses session storage, the
    page never reloads itself for an end: it retries the stream and shows a
    Reload button.
    A `reauth` alone hides nothing: its new connection sends a complete frame
    at once.
11. **The page keeps a deadline for the T3 parts**: `authorized_at`, which
    every frame, update and ping carries, plus 45 s (the 30 s recheck and its
    10 s ask). The server sets it when its newest recheck settled, so a late
    event, a ping too, never moves it past that. The page reads it by its own
    clock, offset from the Kitchen's at the connection's first frame. Past it,
    the cards and the open T3 sheet hide the T3 parts until a new frame; after
    5 minutes the page reloads its frame through Inertia first.
12. **Unchanged cards keep their object** in the page's state and the card is
    `memo`ized, so an update redraws only the cards it carries.
13. **Stop, relaunch and delete name their job.** A list's button gets the
    started job's id and Box in the flash (`started_job`, `{job, machine}`).
    Two tabs share the session, so a tab can get the other's flash: a card
    follows the job only when the Box is its own, and otherwise stops waiting
    as for a cancelled visit. The card is busy from the
    click and follows that job through `/jobs/{id}/state`, which now carries
    the job's redacted failure, so a newer job of the Box cannot hide how it
    ended. A refusal, a failed job and a request that did not arrive each leave
    a line on the card; a request another visit cancelled clears the busy state,
    and the next frame shows the job if one started. A dismissal on the Warnings
    page, one warning or all, takes them away at once and puts them back with an
    error line when it fails.
14. **The stream is gzipped for a browser that takes it** (`http::gzip_events`).
    tower-http's `CompressionLayer` leaves `text/event-stream` out, since it
    would hold events back until its buffer fills. The stream has its own
    compressor instead, one per connection, whose 32 KiB window lasts from
    event to event and which a sync flush empties after each event, so the
    browser decodes every event as it arrives. Without gzip in
    `Accept-Encoding` the stream is plain, as before; all the request's
    `Accept-Encoding` fields count, as one list. The layer leaves a
    response that has `Content-Encoding` alone, so nothing is compressed
    twice. The stream says `Cache-Control: no-cache, no-transform`, so a
    proxy does not re-encode it, and the tenant sidecar and the Machine's
    forwarder pass it as it is (`implementation-notes.md`, 2026-12-24).
    **What is compressed together (BREACH).** Compression leaks a secret
    when text an attacker controls is compressed beside it and the attacker
    sees the sizes. The events carry no Kitchen session credential, CSRF
    value, bearer token or pairing URL. Pairing appears only as metadata
    (`unused_link` and `expires_at`), and `herdr_link` holds a project and
    a Machine path. Agent texts (last prompt, last tool, thread titles and
    questions) are redacted before they are stored. One text is not: a T3
    device's custom label (`actions::t3`, `actions::attention`), which the
    person who paired the device chose. A credential pasted into a label
    would be compressed in the same window as text others can edit, such as
    issue and thread titles. We accept this: the label is the person's own
    and shown on their own cards; the stream goes only to that person, so
    an attacker would have to both put text into it and watch the sizes of
    its encrypted connection on the tailnet, one guess per change; and
    `GET /` already sends the same cards gzipped. Leaving labels out of the
    compressed bytes would need a second, plain channel for one field, for
    a risk the person creates themselves. brotli with a window of a whole
    round of cards would send about a quarter of gzip's bytes, but holds about
    4.7 MiB a connection; gzip meets the target.

## What went away on the Dashboard

On the person's own views: the per-card polls of `/t3`, the `attention` partial
reload, the 3 s reload while a job runs, the 3 s follow-up after `sc ls` was
asked, and the layout's `/warnings/count` poll, and the pull request status in
the page's props. The per-card `/status` poll stays, as step 1 had it, and is
now the only source of what GitHub says on a card. The endpoints stay for `sc`, MCP and the other pages.
The T3 sheet still reads the Box with `?fresh=1` while it is open.

## Consequences

- An open stream reads the database every second. The cost of one pass with
  20 Boxes is in `implementation-notes.md` (`tests/dashboard_stream.rs`, the
  ignored `projection_cost`). Each tab costs the same again.
- An open gzipped stream holds its compressor, about 344 KiB: 7 MiB for 20 open
  tabs, 34 MiB for 100. With 13 running Boxes of 27 KB cards it sends about
  95 KB a minute instead of about 900 KB (`tests/dashboard_stream.rs`, the
  ignored `stream_cost`).
- An open stream asks GitHub about the membership every 30 s, and nothing else.
  Each card still asks `/status` every 45 s, which asks GitHub behind an answer
  older than 20 s, as step 1 does.
- A Kitchen without the `t3-attention` tick keeps the per-card `/t3` poll, since
  a stream never reads a Box.
- A card shows no pull request until its first `/status` answers, one request
  per card at load.
- The Others and Deleted views, and the numbers of others on every view, are
  as fresh as the page's last load: the stream refreshes none of them.
