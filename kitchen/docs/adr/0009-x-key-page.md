# ADR-0009: The X key is set on an admin page

Date: 2026-12-25. Status: proposed, for #613. Changes ADR-0008 decision 15 on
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
   `Encrypted<String>` with `#[serde(skip)]`, `set_by` (the `users` id,
   nullable, set null when the user is deleted), `set_by_login` (the login
   at the time, kept for the page), `set_at`, and `checked_at` (when X last
   accepted it). Nothing else of the key is stored: no prefix, no suffix, no
   hash. The migration is additive.

2. **The page is a Kitchen admin's alone.** `GET /settings/x-key` (page
   `Settings/XKey`), `PUT /settings/x-key` with the form field
   `bearer_token`, `DELETE /settings/x-key`. Each asks
   `KitchenPolicy::administer`; anyone else gets `403`. Settings links to it
   for an admin only. The `PUT` and `DELETE` are throttled to 10 a minute per
   person (bucket `x-key`), and the body is limited to 4 KB.

3. **What the page shows**: whether a key is set and where it comes from
   (`page`, `deploy setting` or `none`), who set it and when, when X last
   accepted it, and whether it is unreadable (decision 7). Never the key or
   any part of it, not as a prop, a flash, old input, a log line or an
   error. The input is `type=password` with `autocomplete=off`, the field
   is in `errors.dont_flash`, and the page offers no copy or reveal.

4. **X checks the key before it is stored.** The `PUT` trims the value and
   refuses an empty one or one with whitespace or a control character
   inside, without asking X. Then it asks X with the key, `GET
   {KITCHEN_X_API_URL}/2/usage/tweets`, within 10 seconds. It is X's usage
   endpoint, which reads no post and is not billed per post (step 1 confirms
   the cost). A `200` stores the key and sets `checked_at`. A `401` or `403`
   stores nothing and says X refused the key. Anything else, a timeout
   included, stores nothing and says X did not answer, so try again. A key
   is never stored unchecked: a stored key is one X accepted.

5. **Which key the Kitchen uses**: the stored key, else
   `KITCHEN_X_BEARER_TOKEN`. The deploy setting stays for tests, e2e
   stand-ins and Kitchens already set up that way. `DELETE` removes the
   stored key; when the deploy setting is set, the page says that key now
   applies. There is one reader, `links::x_key().await`, which every caller
   uses (the preview, `kitchen-read` from #617, the redaction of decision
   6, and the page's own status). It reads the row each time, so the web
   server and the queue worker see a change at once; no process caches the
   key.

6. **Redaction knows the key.** `Redactor::of` adds the key that
   `links::x_key()` answers, stored or from the deploy setting, as it adds
   the deploy setting today. The key still goes only to X's API: no Box gets
   it, and a test asserts that the stored key's value is in no `sc` command
   line, no `box.sh secrets` input and no file sent to a Link Box.

7. **An unreadable key fails closed.** After an `APP_KEY` change without the
   old key in `APP_PREVIOUS_KEYS` the row cannot be decrypted. Then
   `links::x_key()` is an error whose sentence names `APP_PREVIOUS_KEYS`, as
   every other `Encrypted` column's is (AGENTS.md, "`APP_KEY`"): an X
   preview and `kitchen-read` refuse with it, the deploy setting is not used
   in its place, and the page says the stored key cannot be read and must be
   set again or deleted. Redaction fails closed with the same error, as it
   does for an unreadable repository secret.

8. **What is logged.** Each `PUT` and `DELETE` logs `tracing::info!` with
   the admin's login, the outcome (`stored`, `refused by X`, `X did not
   answer`, `deleted`) and nothing of the key. X's answer body is not
   logged or shown, since an error page could echo the request.

9. **No CLI or MCP path.** The key is set in the browser only. A later
   `sc kitchen` command would follow these decisions.

## Consequences

- An admin can set, replace or remove the key without a redeploy, and a
  redeploy does not touch it.
- The key is as safe as `APP_KEY` and the database, like the GitHub App's
  private key, and every Kitchen admin can replace it. An admin cannot read
  it back.
- One more table. A rollback past this release ignores the table, and an X
  preview then needs `KITCHEN_X_BEARER_TOKEN` again.
- The check spends one request of X's usage endpoint per save.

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
- **The deploy setting wins over the stored key.** Rejected: the stored key
  is the deliberate, newer choice; the deploy setting is the fallback.
