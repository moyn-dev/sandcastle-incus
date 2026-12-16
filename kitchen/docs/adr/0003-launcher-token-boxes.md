# ADR-0003: In launcher mode a Box holds its launcher's own GitHub token

Date: 2026-12-16. Status: proposed, for review on #409. Supersedes decision 12
of ADR-0001 ("A Box holds no person's token", #296) for a Kitchen deployed in
launcher mode. In app mode, the default, decision 12 stands as written.

ADR-0001 decision 12 gave every Box an installation token of the Kitchen's
GitHub App for its one repository, because a Box was shared with every writer
of its repository and a reader of the Box could take the launcher's refresh
token. A second repository then needs a sibling declaration in
`kitchen-setup.toml`, and an owner where the App is installed but that is not
the Box's owner cannot be reached at all. The Kitchen is internal tooling for
trusted people (#407, #408), so an operator may choose convenience: a Box acts
as its launcher on GitHub, as kitchen-setup's Boxes did.

## Decisions

1. **A Kitchen-wide setting, off by default.** `KITCHEN_BOX_TOKEN` is `app` or
   `launcher` (`config::box_token::BoxTokens`); `sc-adm kitchen deploy
   --box-token` writes it. Any other value stops the Kitchen at start. Without
   it the Kitchen is the Kitchen of before, request for request. The admin
   GitHub App page, `sc kitchen github-app` and `sc kitchen status` name the
   mode; the JSON answers carry `box_token` only in launcher mode, so an app
   Kitchen answers as it did.

2. **One GitHub grant per person, kept in the Kitchen.** In launcher mode a
   web sign-in and the approval of a CLI sign-in keep the person's GitHub App
   user token and its refresh token in `github_grants`, one row per person,
   both encrypted with `APP_KEY` (`actions::github_grant::keep`). The newest
   sign-in replaces the row. App mode keeps nothing there. #403 may widen who
   keeps a grant and shares the table.

3. **A Box gets the access token, never the refresh token.** A Launch hands
   `GH_TOKEN` (the grant's current access token) and `GH_TOKEN_EXPIRES_AT`,
   with the renewal URL and secret and `GH_GIT_NAME`/`GH_GIT_EMAIL` as in app
   mode. It still asks GitHub with the launcher's token which repository the
   name means and what the launcher may do there (`github::resolve`), so the
   read-access check and the repository's secrets follow that one answer as
   before. `ForBox::token` is `BoxGitHubToken::{Installation, Launcher}`. With
   no grant, or one GitHub ended, the Launch stops before the Machine and asks
   the person to sign in again.

4. **One refresh per person at a time.** GitHub ends the old access token and
   refresh token when it refreshes, and all of a person's Boxes share the one
   grant. When the access token ends within ten minutes, `github_grant::current`
   refreshes it under a lock per person in the `database` cache store, which
   the server and the queue worker share. A caller that waited for the lock
   reads the token the refresh wrote and asks GitHub nothing. The write lands
   only while the row still has the `generation` the refresh read: the
   ciphertexts cannot be compared, so the issue's
   `UPDATE … WHERE refresh_token = <read>` became a counter. A sign-in that
   wrote meanwhile wins, and the refresh reads again. `bad_refresh_token` or
   `invalid_grant` forgets the grant. No answer, a `5xx` or a lock that is not
   free in 15 seconds is a refusal for now (`503` at renewal). An ended token
   is never handed out.

5. **A renewal follows the grant.** `POST /api/github-token` for a Box whose
   record has `launcher_token` set, in a Kitchen in launcher mode, runs
   `membership::standing` as before and then answers the grant's current
   token. Without a grant it answers `403` and "… launch the Box again after
   signing in to the Kitchen." The answer's two lines are unchanged. A record
   with `launcher_token` in a Kitchen back in app mode renews the App's token.

6. **Such a Box is its launcher's alone, fixed when it is made.**
   `boxes.launcher_token` joins `personal_jot` and `github_siblings` in
   `BoxRecord::audience()`, and the Launch copies it to its job. A Box that
   exists and others could reach (it held a renewal secret, or its Machine is
   listed) never becomes its launcher's alone: its Launch keeps the App's
   token and says in the log that deleting and launching again gives it the
   launcher's. Tenant members still reach every Box over SSH (ADR-0001).

7. **What ends the grant.** Sign-out in the browser, `sc kitchen sign-out`
   (`DELETE /api/cli/token`), `membership::cut_off` (an admin revocation, and a
   person who left the organization), and a CLI token that ends after 30 days
   unused. Each Box's next renewal is then `403` until the person signs in
   again.

8. **Sibling repositories are not asked for.** The launcher's token reaches
   them where the App is installed. A Launch logs one line and mints nothing
   more.

9. **One token shape.** `InstallationToken::PATTERN` and `token_shaped` in
   `images/box/github-token.sh` take `ghu_` as well as `ghs_`, changed
   together. Redaction already removes `ghu_` and `ghr_`.

## Consequences

- Anyone who reaches a launcher-mode Box acts as its launcher on every
  repository the launcher can reach where the App is installed, for up to eight
  hours per token: Shared Tenant members over SSH, and the agents on the Box.
  Accepted for trusted people and internal tooling.
- A refresh ends the token every Box of the person holds. Each Box renews late,
  so they move together, and a process that read the old token right before a
  refresh fails once.
- The Kitchen keeps refresh tokens for up to six months. A leak of its database
  and `APP_KEY` exposes every kept grant.
- Pushes, pull requests and comments from a Box appear as the launcher.
- A Box's sessions in launcher mode may hold what the launcher's token fetched
  from any repository, so such a Box, its jobs and its archive are the
  launcher's alone.

## Considered options

- **Per-Box token pairs**, as kitchen-setup did. Rejected: GitHub ends the
  oldest of a person's live tokens for one App past its cap, and the refresh
  token would live on the Box or once per Box in the Kitchen.
- **Compare the refresh token in the conditional write**, as #409 proposed.
  Rejected: `Encrypted` values are not comparable in SQL. A counter does the
  same job.
- **The conditional write alone, without a lock.** Rejected: two renewals at
  once both send a refresh to GitHub, and the loser's refresh token is spent
  (`tests/github_grant.rs`,
  `two_renewals_at_once_cause_one_refresh_and_get_the_same_token`, fails
  without the lock).
- **Clone on demand** (`kitchen clone owner/repo`). Safer, but every new
  repository needs a command. Left for later.
