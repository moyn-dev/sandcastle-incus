# ADR-0004: A Kitchen may admit by network, and GitHub decides each repository

Date: 2026-12-18. Status: proposed, for review on #407 (its first slice).
Amends decision 6 of ADR-0001 ("GitHub decides access") for a Kitchen
deployed with `--admission network`. Under `organization`, the default,
decision 6 stands as written.

ADR-0001 decision 6 let in the active members of one GitHub organization and
launched Boxes only for that organization's repositories. A repository of
another organization, or of a personal account, could not be cooked at all, and
a personal account cannot be the organization because a user has no members.
Since #408 the Kitchen serves on the tailnet only unless an operator publishes
it, and ADR-0001 already lets every member of the Shared Tenant reach every Box
over SSH, so the tenant network is the boundary for Boxes today.

## Decisions

1. **A Kitchen-wide setting, `organization` by default.** `KITCHEN_ADMISSION`
   is `organization` or `network` (`config::admission::Admissions`);
   `sc-adm kitchen deploy --admission` writes it, and a deploy that names none
   keeps it. Any other value stops the Kitchen at start. Without it the Kitchen
   is the Kitchen of before, request for request: no refusal sentence changes
   and every JSON answer is the same. `cli_me` and the GitHub App status carry
   `admission` only under `network`.

2. **Membership answers yes under `network`.** `membership::refusal` lets every
   GitHub account in, and `standing` and `standing_with` answer served without
   asking GitHub. Nothing notes an answer (`membership_confirmed_at`), so
   nothing is cut off for leaving an organization. What ends a person's access
   is losing the repository's access on GitHub, the CLI token's 30-day idle
   expiry, an admin's revocation, and removal from the tailnet.

3. **Every per-repository check stays.** A Launch asks `github::can_read` with
   the launcher's token; the Box token follows the launcher's live access;
   `BoxPolicy::view` and `BoxPolicy::reach` decide who sees a Box and who
   reaches one (the launcher or a writer); a repository's secrets belong to its
   admins. These were the real access control already. Under `network` they are
   the only one.

4. **One gate for owners.** Every check of a repository's owner against
   `KITCHEN_GITHUB_ORG` is `owners::admits(owner)`: the organization under
   `organization`, every owner under `network`. `tests/owners_scan.rs` fails on
   a read of the organization outside `owners.rs` that its list does not name
   with a reason. `KITCHEN_GITHUB_ORG` is optional under `network`: it is the
   default owner of a short reference such as `repo#12`, and names the App.

5. **The deploy keeps a network Kitchen off the internet.** The Kitchen cannot
   tell where it is reached from, so the check is the deploy's: it refuses
   `--admission network` with `--publish`, and while the Kitchen's Machine
   records a Machine Tunnel, naming the `sc tunnel unpublish` command. A run
   that names network is refused before it changes anything; a kept network
   admission is checked before the environment file and any tunnel, so a
   tunnel published by hand stops the next deploy. `sc-adm kitchen status`
   prints the admission after `Machine Tunnel:` and warns when both are there.

6. **Launcher mode needs no installation on another owner.** In `launcher` mode
   (ADR-0003) a Box gets its launcher's own token, so a Launch for another
   owner needs no installation of the App there. `github_app::serves_boxes()`
   still asks only whether the Kitchen has an App at all. In `app` mode a
   Launch for an owner without an installation stops as before; the install
   link and a public App are #407's third slice (amended below).

## Amendment (2026-12-21, #407 slice 3): the App on any owner

- **The App is public under `network`.** The manifest asks for `"public":
  true` under network admission, and `false` under organization, as before.
  GitHub makes an existing App public only in its settings, and `GET /app`
  does not report whether an App is public, so the status page and `sc
  kitchen github-app` show a network Kitchen the hint "App settings → Advanced
  → Make public" with the App's advanced settings page, for every App.
  Installations stay when an App is made public, so no App is replaced.
- **Installations carry their account type.** `github_installations` keeps
  GitHub's `account.type` (organization or user). `accept_url` and the status
  page's sentences decide by it; a row recorded before the column falls back
  to the comparison with `KITCHEN_GITHUB_ORG` until the next sync. Under
  network no installation needs `members: read`, and no organization is
  named as the one the App must be on.
- **App mode refuses with the install link, under `network`.** `launch::check`
  refuses after the read check, before any job, when no installation that is
  not suspended
  is on the repository's owner (`Refusal::NotInstalled`, `422`, the records
  first and GitHub once). It names the install link and who installs it: an
  owner of an organization, who may also approve a member's request, or the
  person for their own account. The person can read the repository, so the
  refusal leaks nothing. `launcher` mode is not refused: the Box reads with
  the launcher's token, and a read-only Box whose push the App would allow
  gets the install link (`GH_APP_INSTALL_URL`) in its instructions. An
  `organization` Kitchen keeps its Launch as it was: there the App on the one
  organization is the admin's setup, and a check would add a request with the
  App's own token to a launch page that asks GitHub only with the person's.

## Considered options

- **One Kitchen per organization.** No code, but no personal accounts, and an
  operator runs one Kitchen per organization.
- **Per-owner membership with an allow-list of owners.** Keeps leaving an
  organization as a cut-off, at the cost of membership state per owner on
  every door. With the Kitchen on the tailnet it buys little. It stays possible
  as `organization` plus an allow-list for a Kitchen that must serve the
  internet.

## Consequences

- The safety of `network` rests on the Kitchen never being on the internet. The
  deploy's refusal is the guard; a Machine Tunnel added by hand later is caught
  by the next deploy and shown by `sc-adm kitchen status`.
- Whoever controls the tailnet controls who launches Boxes, guests and
  shared-in nodes included.
- Box names do not include the owner yet, so the same repository name under two
  owners comes to one name and `Refusal::Taken` refuses the second (#407's
  second slice).
- Sibling repositories stay in the Box repository's owner.
