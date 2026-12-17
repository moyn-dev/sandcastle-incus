# ADR-0002: The Kitchen can read Repository secrets from one 1Password vault at Launch

Date: 2026-12-14. Status: proposed, for review on #379.

The Kitchen keeps Repository secrets in its own database, encrypted with
`APP_KEY` (#264). The values of this organization live in 1Password, so today
every value is copied in by hand. A key that is rotated in 1Password stays
stale in the Kitchen, and a Box launched before the copy gets nothing. This
record adds 1Password as a second source of values that an operator turns on.
The stored values stay as they are and are still the default.

## Decisions

1. **Off unless the operator turns it on at deploy, and on until the operator
   turns it off.** `sc-adm kitchen deploy` gains `--1password-vault <name>` and
   a service account token, which it reads from `--1password-token-file` or
   `SANDCASTLE_KITCHEN_1PASSWORD_TOKEN`. It never takes the token as a flag
   value. A deploy that names the vault without a token, or a token without
   the vault, is refused, as a deploy with only some of the brain settings is
   refused. The deploy writes `KITCHEN_1PASSWORD_VAULT` and
   `KITCHEN_1PASSWORD_TOKEN` to the Kitchen's environment file. A Kitchen
   deployed without them reads no 1Password and behaves as before.

   A later deploy that names neither keeps the pair from the Machine's
   environment file, as `keepKitchenSignIn` keeps the sign-in client. Only
   `--no-1password` removes it. Otherwise a redeploy that forgot the flags
   would stop every Launch whose required names live in 1Password alone.
   `ValidateKitchenExtraEnv` reserves both names, so `--env-file` cannot set
   them and skip decision 3's check and the install of `op`.

2. **The Kitchen picks the item. Nobody names a reference.** The vault holds
   one item for each repository. Its title is the repository's name, as
   `<owner>/<repo>` and compared without case. The name and the id come from
   the `ResolvedRepository` on `ForBox`, the one answer GitHub gave the Launch,
   so the token, the stored values and the item follow one answer (#341). The
   Launch asks GitHub nothing more for 1Password. The item has a field
   `github-repository-id` whose value is GitHub's id of the repository. Each
   other field whose label is a secret name gives that secret's value. A label
   counts in any section of the item. The Kitchen ignores fields that the
   launched branch's `kitchen-setup.toml` does not ask for. An item without
   `github-repository-id`, or with an id that is not the repository's, gives
   no value. The same holds when the vault has two items with the title, and
   when the item has two `github-repository-id` fields. Two fields with the
   label of one secret give that secret no value. The id check holds the item
   to the rule of #325, where a value belongs to the repository that GitHub
   numbers, not to its name. A renamed repository needs its item renamed. A
   new repository under an old name gets nothing from the old item.

   There is no `--reference` on `sc kitchen secret set`, and nothing in
   `kitchen-setup.toml` names a vault or an item. The `reference` and `vault`
   keys under `[secrets.*]` keep their warning (fixture `secret-reference.toml`).

3. **The service account reads the Kitchen's vault and no other.** Every
   member of the Shared Tenant can read the Kitchen's environment file
   (ADR-0001 decision 5, #278), so they can read the token and do whatever
   the token may do. They can already read every stored value through
   `app.key` and the database. A token that may only read the Kitchen's vault
   keeps their reach where it is today.

   The deploy checks the vault half. It runs `op vault list` with the token
   on the Kitchen's Machine. It refuses a token that lists any vault other
   than the named one, and a token that cannot see the named vault. The
   deploy cannot check the permission half: `op vault list --permission`
   answers for a user or a group, not for the token itself. So the operator
   creates the service account with read access to the vault and nothing
   more. The deploy's output and `docs/usage.html` say so, and the deploy
   does not claim to have checked it. A token that may write lets every
   Shared Tenant member change or delete the vault's items.

4. **A stored value wins over 1Password.** For each name that the launched
   branch asks for, the Box gets the stored value when there is one. If
   there is none, it gets the item's field, and with neither the name has
   no value. So turning 1Password on never changes what a Box gets for a
   name that an admin has already set. A stored copy can hide a newer value
   in 1Password, so the secrets page and `sc kitchen secret list` show
   where each value comes from, in one of four states: set in the Kitchen,
   from 1Password, set in the Kitchen and hiding a value in 1Password, or no
   value. An admin who removes the stored copy hands the name to 1Password.

5. **The Launch reads 1Password at the existing check, at most once.** The read
   happens in phase 1, in `repository_secrets::for_launch`, before the Machine.
   It happens only for names without a stored value. A Launch that has a
   stored value for every name does not run `op`.

   The read happens for a launcher who can only read the repository too.
   Without it the Kitchen cannot tell a name that 1Password holds from a name
   that has no value. A reader's Launch must go on without the values, as it
   goes on today when the values are stored (#296). So for a reader, a name
   that 1Password holds joins `Withheld`, the log line says it was not handed
   to the Box, and the value stays inside the Kitchen's process. Only a name
   with no value anywhere is `missing`.

   For a launcher who can write, a value from 1Password then follows the path
   of a stored one. It goes into the Box's secrets on stdin, into the job
   log's redaction, and into `given_secrets` (ADR-0001 decision 10). A field
   that `redactable` refuses, shorter than 8 characters, is not handed to the
   Box. The log names the field and says why. The page refuses such a value
   when an admin sets it, and the Kitchen cannot refuse it in 1Password, so
   the Launch does.

6. **A value from 1Password stays hidden on archive pages for as long as the
   archive lasts.** `Redactor::of_archive` hides what the Box was given and
   the values stored now. A value from 1Password is never a stored row, so it
   is hidden only while its `given_secrets` row exists. Today those rows go at
   the delete, or when the summary is written. That is too early here, because
   the archive's pages are open to every reader of the repository. So a
   `given_secrets` row records its source, `stored` or `1password`. Where
   `brain` calls `forget_archive` today, after the summary or at the delete,
   it calls a new `forget_stored`, which removes only `stored` rows. A
   `1password` row goes when the archive expires (`archives::expire` keeps
   calling `forget_archive`, which removes both kinds) or when its Box goes
   without an archive (`forget_box`). Rows from stored values keep today's
   lifetime.

   Since #436 an archive is kept for good unless an operator sets a keep
   time (`KITCHEN_ARCHIVE_DAYS`, unset or `0` by default). So a `1password`
   row now lives for good too, as long as its archive does, and the value
   stays hidden on the archive's pages and in the session index for as long
   as anyone can read them. An operator who sets a keep time removes both
   together, as before. The capture of a Box lost outside the Kitchen takes
   the Box's rows the way a delete does (`archives::lose`, through
   `brain::queue`).

7. **A failure counts as a missing value, and the log says which failure.**
   The reasons are these:
   - `op` fails, after a 30 second timeout, on a refused token, on a rate
     limit, or with no network. Then 1Password did not answer.
   - The vault has no item of that title.
   - The vault has two or more items of that title.
   - The item has no `github-repository-id`, has two, or holds another id.
   - The item has no field for the name.
   - The item has two fields for the name.
   - The field holds a value that `redactable` refuses.

   A required name stops the Launch before the Machine, as a required name
   without a value stops it today. The stop message names the reason, so a
   person can tell "1Password did not answer, try again" from "set a value".
   An optional name is a warning, and the Box goes without the value. A failed
   read never falls back to another item. The log never shows a value or a
   field of the item other than its label. Before `op` runs, the Launch adds
   the token to the job log's known values (`JobLog::redact`). The log hides
   known values only and applies no shape rule, so `op`'s error text cannot
   show the token.

8. **The Kitchen runs the `op` CLI.** The deploy installs `op` at a pinned
   version and checks its SHA-256 sum. It does so only when it has a vault and
   a token. The Kitchen runs `op` as it runs `sc`, through `laravel::process`
   with the inherited environment cleared. `op` gets `OP_SERVICE_ACCOUNT_TOKEN`
   from `KITCHEN_1PASSWORD_TOKEN`, and `OP_CONFIG_DIR` set to a directory of
   the Kitchen's. Two calls make one read:
   1. `op item list --vault <vault> --format json` gives the titles. The
      Kitchen matches them itself, so case and duplicates follow its rule
      and not the CLI's.
   2. `op item get <id> --vault <vault> --reveal --format json` gives the
      fields. A service account must name the vault on every item command
      (`op item get --help`, 2.43.0).

   `KITCHEN_OP_BIN` names the binary, as `KITCHEN_SC_BIN` names `sc`, so tests
   run a fake `op`.

9. **The pages do not spend what the Launches need.** The limits of a service
   account are per account, and one account serves every repository. The
   secrets page and `sc kitchen secret list` show the sources of decision 4
   from the labels of the item. They never show its values. The Kitchen keeps
   the labels and the item's state, without values, in the cache for five
   minutes per repository. A page view reads 1Password at most once in that
   time for a repository, and a Launch never reads from that cache. The page's
   read has 10 seconds for both calls. After that, the page shows "1Password
   did not answer" for those names, and the rest of the page still renders
   inside the route's 30 seconds.

10. **The token never reaches a Box.** The Kitchen hands
    `KITCHEN_1PASSWORD_TOKEN` to the `op` process alone. `sc` and the web
    terminal get the environment that `sc::kept_environment` keeps, which has
    no such name. The token never goes into `BoxSecrets`.
    `OP_SERVICE_ACCOUNT_TOKEN` stays a reserved name that a repository cannot
    ask for.

## Considered options

- **A reference per secret, set by a repository admin**
  (`sc kitchen secret set NAME --reference op://…`). Rejected. All items share
  the vault that the token reads, so an admin of one repository could point
  a name at another repository's item and read its values from a Box. An
  allowlist of references would only move that check elsewhere. With the
  item chosen by the repository's id, a cross-repository read cannot happen.
- **A reference in `kitchen-setup.toml`.** Rejected for the same reason, and
  the file is public in a public repository. A pull request branch could ask
  for any item. kitchen-setup kept vault names out of the file on purpose.
- **One vault for each repository.** Rejected. Each new repository then
  needs a new vault and a service account change from the operator. One
  vault with one item for each repository does the same work with a title.
- **1Password wins over a stored value.** Rejected. Turning the feature on
  would replace values that admins set on purpose, which the compatibility
  rule of `CLAUDE.md` forbids. Showing the hidden value (decision 4) gets the
  same result when an admin chooses it.
- **Read 1Password only for a launcher who can write.** Rejected. A reader's
  Launch would stop on a required name that only 1Password holds, and the
  stop message would send an admin to set a value that exists (decision 5).
- **Keep every `given_secrets` row until the archive expires.** Rejected.
  It would change how long stored values are kept, which this record leaves
  alone. Only rows from 1Password need the longer life (decision 6).
- **The official 1Password Go SDK, in the `sandcastle` binary.** Rejected.
  A test build with `onepassword-sdk-go` v0.5.0 was 32.6 MB, against 2.35 MB
  for an empty program, measured on 2026-12-14. Every `sc` user would
  download that for a feature of the Kitchen appliance alone.
- **A Rust client in the Kitchen.** 1Password has no official Rust SDK. Of the
  crates on crates.io on 2026-12-14:
  - `corteq-onepassword` 0.1.9 calls the official SDK core through FFI, and it
    downloads that shared library from PyPI at build time. The Kitchen ships
    as one static binary, and its build would then need the network.
  - `onepw` 0.3.2 signs in as a person, with a password and Secret Key,
    through a server API that its author reverse-engineered. Its README says
    it can stop working at any change and may break 1Password's terms.
  - `connect-1password` 2.0.1 needs a 1Password Connect server, and it was
    last released in 2022.
- **A 1Password Connect server.** Rejected. It is one more service to deploy
  and keep running. The `op` CLI with a service account needs none.

## Consequences

- The appliance carries `op` (48.7 MB for 2.43.0 on linux/amd64), but only
  when 1Password is turned on.
- Rights over a Repository secret no longer come from GitHub alone. Whoever
  1Password lets edit the Kitchen's vault sets values for every repository's
  Boxes. The operator decides who that is. `CONTEXT.md`'s entry for
  Repository secret changes to say so.
- Whether the token may only read rests on the operator (decision 3).
- A value rotated in 1Password reaches a Box at its next Launch, which
  brings an existing Box up to date. A running Box keeps the value it got,
  as it does with a stored value today.
- `given_secrets` gains a source column and a forward-only migration. The
  rows that exist get `stored`.
- `docs/e2e-sc2.md` gains a phase for the 1Password path. It runs only with
  a test service account token and vault and is skipped without them. The
  phase never needs real GitHub OAuth. The Kitchen's tests use a fake `op`
  through `KITCHEN_OP_BIN`.
- `docs/usage.html` and the admin quickstart document the deploy flags,
  `--no-1password`, the read-only service account and the item layout.

## Not in scope

- Writing to 1Password from the Kitchen. The service account only reads.
- A Box reading 1Password itself.
- Any change to the stored values, the secrets page's forms, or
  `sc kitchen secret set`.
