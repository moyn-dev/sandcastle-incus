# ADR-0009: The X key is set on an admin page

Date: 2026-12-25. Status: accepted, for #613. Changes ADR-0008 decision 15 on
where the X key comes from. Nothing else in ADR-0008 changes.

ADR-0008 decision 15 makes X's app-only key a deploy setting,
`KITCHEN_X_BEARER_TOKEN`, passed with `sc-adm kitchen deploy --env-file`.
That does not work as a way to hand the key over: `sc-adm kitchen deploy`
rewrites `/etc/kitchen/env` and keeps only the settings it knows, so a
redeploy for the key risks the model proxy and other extra settings. thieso2
has an X app and a valid key now. A Kitchen admin pastes it into a page
instead, as the GitHub App's secrets are kept today.

## Decisions

1. **One stored key, encrypted.** Table `x_api_keys`, at most one row (a
   `singleton` column, `1`, unique): `bearer_token` as
   `Encrypted<String>` with `#[serde(skip)]`, `set_by_login` (the admin's
   login when it was saved), `set_at`, and `checked_at` (when X accepted it,
   at that save; it is not updated later). Nothing else of the key is
   stored: no prefix, no suffix, no hash. The migration is additive. A save
   is an upsert on `singleton`, so two admins who save at once both succeed
   and the last one wins.

2. **The page is a Kitchen admin's alone.** `GET /admin/x-key` (page
   `Admin/XKey`), `PUT /admin/x-key` with the form field `bearer_token`,
   `DELETE /admin/x-key`, beside `/admin/github-app` and declared before
   `/{owner}/{repo}`. Each asks `KitchenPolicy::administer`; anyone else gets
   `403`. They are web routes, so they need the session and its CSRF token: a
   Box that holds an admin's `/api/cli` token cannot reach them. Settings
   links to the page for an admin only. The `PUT` and `DELETE` are throttled
   to 10 a minute per person (bucket `x-key`), and the body is limited to
   4 KB.

3. **What the page shows**: whether a key is set and where it comes from
   (`page`, `deploy setting` or `none`), who saved it and when, when X
   accepted it, and whether it is unreadable (decision 7). Never the key or
   any part of it, not as a prop, a flash, old input, a log line or an
   error. The input is `type=password` with `autocomplete="new-password"`,
   the field is in `errors.dont_flash`, and the page offers no copy or
   reveal. The status reads the row's plain columns only and never decrypts
   the key, so it works when the key is unreadable.

4. **X checks the key before it is stored.** The `PUT` trims the value and
   refuses an empty one or one with whitespace or a control character
   inside, without asking X. Nothing else is refused, and the value is never
   URL-decoded: X's keys hold escapes such as `%3D`. The value is held in a
   type whose `Debug` prints a placeholder. Then the Kitchen asks X with the
   key, `GET {KITCHEN_X_API_URL}/2/usage/tweets`, within 10 seconds, with a
   client that follows no redirect and does not retry, so the key reaches
   only `KITCHEN_X_API_URL` (the post reads of ADR-0008 use the same client).
   It is X's usage endpoint, which takes only an app-only key and reads no
   post; step 1 confirms that the current plan does not bill it. X's answer:

   | X answers | The page says | Stored |
   |---|---|---|
   | `200` | The key is saved. | Yes |
   | `402` | Saved, but X says the app has no credit left, so previews fail until it has. | Yes |
   | `401` | X refused the key. | No |
   | `403` | X refused the key, or this X app may not use X's API v2. | No |
   | `429` | X asks to wait; try again in a few minutes. | No |
   | anything else, or no answer within 10 s | X did not answer; try again. | No |

   A `200` proves the key authenticates, not that post reads work: step 1
   checks those. Every stand-in for X (tests, e2e) answers
   `/2/usage/tweets`.

5. **Which key the Kitchen uses**: the stored key, else
   `KITCHEN_X_BEARER_TOKEN`. This is the reverse of the GitHub App's
   sign-in client (`github_app::oauth_client`), where a client given at
   deploy wins over the stored App. That rule exists because a deploy
   setting there is an operator's deliberate override of a registration.
   Here the deploy setting is the old way in and the page is the new one,
   and the page is the only one a redeploy does not undo. The deploy setting
   stays for tests, e2e stand-ins and Kitchens already set up that way.
   `DELETE` removes the row with a query that never loads the model, so it
   works when the key is unreadable; when the deploy setting is set, the
   page then says that key applies. There is one reader,
   `links::x_key().await`, which every user of the key calls: the preview,
   `kitchen-read` from #617 and the page's status. It reads the row each
   time, so the web server and the queue worker see a change at once; no
   process caches the key, and no job payload carries it.

6. **Redaction knows both keys.** `Redactor::of` adds the deploy setting
   and the stored key when it can be read, whichever is in effect: the
   deploy setting is still in `/etc/kitchen/env` when a stored key wins. The
   key still goes only to X's API: no Box gets it, and a test asserts that
   the stored key's value is in no `sc` command line, no `box.sh secrets`
   input and no file sent to a Box.

7. **An unreadable key stops X, not the rest.** After an `APP_KEY` change
   without the old key in `APP_PREVIOUS_KEYS` the row cannot be decrypted.
   Then `links::x_key()` is an error whose sentence names
   `APP_PREVIOUS_KEYS`, as every other `Encrypted` column's is (AGENTS.md,
   "`APP_KEY`"): an X preview and `kitchen-read` refuse with it, the deploy
   setting is not used in its place, and the page says the stored key cannot
   be read and must be saved again or deleted. **Redaction does not fail
   closed on it**: `Redactor::of` leaves an unreadable X key out and logs one
   `tracing::warn!` without the value. This is the one exception to "an
   unreadable row is an error" and it is deliberate. That rule exists so no
   page shows a value the Kitchen handed to a Box and can no longer name.
   No Box is ever handed the X key, so it is in no transcript, archive or
   Box's log, and nothing is left to hide. Failing closed would instead
   make every session page, archive page, Launch log and bake of every
   repository a `500` for an optional preview feature. A test pins this: an
   unreadable X row leaves a session page readable and an X preview
   refused.

8. **What is logged.** Each `PUT` and `DELETE` logs `tracing::info!` with
   the admin's login and the outcome (`stored`, `stored without credit`,
   `refused by X`, `X asks to wait`, `X did not answer`, `deleted`), and
   nothing of the key. X's answer body is neither logged nor shown, since
   an error page could echo the request. Tests read the log lines through
   `tests/support/logs.rs` for a stored, a refused and a timed-out `PUT`,
   and assert that the key is in no log line, prop or flash.

9. **No CLI or MCP path.** The key is set in the browser only. A later
   `sc kitchen` command would follow these decisions.

## Consequences

- An admin can set, replace or remove the key without a redeploy, and a
  redeploy does not touch it.
- The key is as safe as `APP_KEY` and the database, like the GitHub App's
  private key, and every Kitchen admin can replace it. An admin cannot read
  it back.
- After an `APP_KEY` change without `APP_PREVIOUS_KEYS`, X previews stop
  and the page says so; everything else works. The fix is to save the key
  again or delete it.
- One more table. A rollback past this release ignores the table, and an X
  preview then needs `KITCHEN_X_BEARER_TOKEN` again.
- A save spends one request of X's usage endpoint, whose limit is about 50
  requests in 15 minutes per app.

## Considered options

- **Keep `--env-file`.** Rejected: a redeploy rewrites the env file and drops
  settings it does not know.
- **A new `sc-adm kitchen deploy --x-key` flag.** Rejected: the key would
  pass through the operator's shell and command line, and every redeploy
  would have to repeat it.
- **Store the key without asking X.** Rejected: a mistyped key would show up
  only as a failed preview later.
- **Show the last four characters.** Rejected: it tells an admin nothing they
  need, and it is part of a secret on a page.
- **The deploy setting wins over the stored key**, as for the GitHub App's
  sign-in client. Rejected for decision 5's reason.
- **Redaction fails closed on an unreadable X key**, as for every other
  `Encrypted` value. Rejected for decision 7's reason.
