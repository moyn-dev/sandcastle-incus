# ADR-0001: The Kitchen is a Rust service on laravel-rust that drives Sandcastle through `sc`

Date: 2026-12-04. Status: accepted (2026-12-04). Amended 2026-12-05 (decision 5,
decisions 9 to 11, a known consequence).

The Kitchen brings what `moyn-dev/kitchen-setup` does into Sandcastle as an
optional feature. It is written in Rust on the `laravel-rust` framework, by that
framework's own conventions, in a repository that is otherwise Go. It does not
replace or change the Go Auth App (ADR-0002 stands). It reaches Sandcastle only
by running the `sc` CLI, and it takes its access decisions from GitHub.

## Decisions

1. **A separate service, not a part of the Auth App.** The Kitchen is an opt-in
   appliance that `sc-adm` deploys. An install without one is unchanged.
2. **Rust on `laravel-rust`, by the book.** The starter skeleton, the model
   layer, plain functions under `src/actions/`, the framework's session, guards,
   policies, queue, scheduler and encryption, and Inertia with React for pages.
   No ports-and-adapters layer. The starter's `AGENTS.md` and agent skills live
   in `kitchen/` and apply only there.
3. **One named exception:** the web terminal is a raw WebSocket on a pty, built
   on axum directly, because the framework has neither. The framework's guard
   and policy still decide who may open it.
4. **The Kitchen drives Sandcastle by running `sc`.** It holds no Incus client
   and calls no privileged Auth App API. What `sc` lacks for this (create flags
   for devices and nesting, named fields in `sc list --json`) is added to `sc`.
5. **The Kitchen's credential is minted at deploy.** `sc-adm` gives the
   appliance an Incus certificate restricted to the Launch Projects, and an
   SSH key. General service accounts stay out of scope. Amended 2026-12-05 to
   say what the deploy does today: the certificate is scoped to the Launch
   Projects, the SSH key is not. It is a key of the whole tenant, and tenant
   members can reach the Kitchen's Machine and read it, its environment file
   with the Kitchen's settings included. A project only operators can reach
   and a project-scoped key are tracked in #278.
6. **GitHub decides access.** A person signs in through the install's own
   GitHub App, which the Kitchen sets up itself (decision 8). Organization
   membership and repository read access decide who may launch and who may see
   a Box. Sandcastle's allowlist is not consulted. ADR-0004 (#407) amends this
   for a Kitchen deployed with `--admission network`: the network admits, and
   repository access alone decides.
7. **Boxes use standard Machine features.** A Launch Project claims a Project
   Domain, so a Box gets its Machine Public Hostname and Machine Certificate.
   There is no separate proxy machine.
8. **The Kitchen owns its GitHub App.** Added 2026-12-04 (#277); it changes
   decision 6, which had the operator register the App. The Kitchen creates
   the App through GitHub's App manifest flow, started from a one-time setup
   link that the deploy prints. It keeps the App's ID, client ID, client
   secret, webhook secret and private key in its own database, encrypted with
   the framework's encryption. It holds the private key so that it can mint
   short-lived installation tokens for reads that have no person behind them.
   Everything done for a person still uses that person's token. A client ID
   and secret given at deploy stay as an override for an App registered by
   hand.

9. **One access rule, two questions.** Added 2026-12-05, narrowed the same
   day by the owner's decision on #296. The launcher always sees and reaches
   their own Box, also after they lose read access to its repository. To see
   a Box (the lists, its jobs and log, its sessions and archive pages,
   redacted) everyone else needs read access to the repository on GitHub. To
   reach a Box (the web terminal and a new pairing link, which are a shell on
   it) everyone else needs write access: GitHub's `permissions.push`, which
   `maintain` and `admin` imply. Both are asked live with the person's own
   token. An error from GitHub is never an allow: a single Box's page fails,
   and a list leaves the row out and says so. Every page, list, terminal and
   archive asks the same function, which answers with one level: launcher,
   writer, reader or none. Stop and delete stay the launcher's.
10. **Redaction covers what is shown and what leaves, not the archive.** Added
    2026-12-05. Token shapes, private addresses and stored secret values are
    removed from what pages show of a session and from what goes to the summary
    model and the brain. The Kitchen remembers what each Box was given at
    its Launches until its summary is done, so a value that was replaced or
    removed after the Launch is still removed. The archive download is the
    Box's files unchanged, so it follows the rule for reaching a Box (decision
    9): the launcher, and everyone who can write to the repository.
11. **Cleanup is conservative and starts off.** Added 2026-12-05. A fresh
    Kitchen cleans up nothing until an operator or a Kitchen admin turns it
    on. Cleanup never deletes a Box with unpushed work, and never one whose
    activity it could not read.
12. **A Box holds no person's token.** Added 2026-12-07 by the owner's decision
    on #296. A Box gets an installation token of the Kitchen's own GitHub App
    for its one repository, living an hour: contents, issues and pull requests
    write and metadata read when the launcher can write to the repository, the
    same at read when the launcher can only read. One constant holds that set,
    and the manifest asks for it. The Kitchen asks GitHub what the launcher may
    do at the Launch, with the launcher's token, and again at every renewal,
    with the App's own token, and never mints from an earlier answer (the
    review of pull request 331). The Box renews the token from the Kitchen with
    a renewal secret the Kitchen made at the Launch and keeps as a hash on the
    Box's record; GitHub does not know it, and it yields nothing once the
    launcher is no member of the organization or cannot read the repository.
    The Kitchen accepts the secret the Box holds and at most one other, the one
    a Launch sent, and that only until it takes the Box to hold the new one. A
    renewal that arrives with the new secret is proof of that. The line
    `== 4. box` in the launch log, which the Launch's command prints after
    `box.sh secrets` ended well, is a signal and no proof, because it travels
    in the Box's own output (the third review of pull request 331; "Known and
    accepted" says what a forged one does). The old secret ends at
    either. So a secret ends with the Box's next successful Launch, with
    the Box's first renewal after a Launch that broke off, with the Box, and
    when a Launch finds the repository under another id. A Launch never puts a
    third secret beside two: when one is still pending it sends that one
    again, and keeps a pending secret encrypted for that until it is promoted
    (the second review of pull request 331; the states are in
    `src/actions/box_github/handover.rs`). The record keeps GitHub's id of
    the repository: the token is minted for that id and handed out only when
    GitHub says it is for that one repository, so a repository created again
    under an old name gets nothing from an old secret, and a renamed one keeps
    working. Commits stay the launcher's; pushes are the App's. A Kitchen
    without its own App launches no Box and refuses at the request, also when
    it signs people in with a client given at deploy (this replaces what #277
    said of such a Kitchen); one whose installation lacks a permission stops
    the Launch and says what to accept. It never falls back to a person's
    token. Boxes launched before keep
    the launcher's token they hold until GitHub ends it, at most eight hours,
    and get no renewal: launching again repairs them.

## Considered options

- **Rewrite the whole Auth App in Rust.** Rejected. The Auth App is the
  install's control plane (about 18k lines, coupled to about 11.7k lines of
  Incus code shared with the CLI). A rewrite duplicates that logic and buys
  nothing a user sees.
- **Add launching to the Go Auth App.** Rejected. It puts a privileged path for
  creating Machines on a person's behalf into the Auth App, which ADR-0016
  deliberately does not have, and ties a web product to the control plane's
  release.
- **A Rust Incus client inside the Kitchen.** Rejected. It would be a second
  implementation of naming, profile and instance rules that `sc` already owns.
- **Keep kitchen-setup's ports-and-adapters layout.** Rejected in favour of the
  framework's conventions, so its documentation and agent skills apply as
  written.

## Consequences

- The repository builds two binaries. The Kitchen's is built for Linux only and
  shipped to the appliance; its page assets are built at release time.
- `laravel-rust` is in beta and may break its API in any 0.x release. The
  version is pinned exactly, and an upgrade is a deliberate change.
- The Kitchen and `sc` are released together, so a gap in `sc` is fixed in `sc`
  and not worked around in the Kitchen.
- A person who launches from the web needs no Sandcastle account. A person who
  launches with `sc connect <target>` does, because the command ends in an
  ordinary connect.
- Known and accepted, added 2026-12-05 and narrowed by the decisions on #296:
  everyone who can write to a repository can open a terminal on another
  person's Box for it, and so can read what the Box holds: its Box token
  (decision 12), its renewal secret and the repository's secrets. The Box token
  acts on that one repository only, with contents, issues and pull requests at
  write. That is not the same as "no more than a writer can do there already",
  which an earlier version of this record said: the token acts as the App, a
  second identity beside every person. A pull request opened from a Box is
  authored by the App, not by its launcher. So where a branch requires one
  approving review, the launcher can approve and merge that pull request
  alone, and a Box can approve a pull request its launcher opened under their
  own name. The owner accepted this on #296 and it is not hidden: opening a
  pull request from a Box is the main flow, so `pull_requests: write` stays.
  An organization that needs a second person requires two approvals, or a
  review from a code owner, on the branch. GitHub's documentation names no
  setting that leaves an App's approval out of the count. Whoever copied the
  renewal secret renews the token until that secret ends, or the launcher
  leaves the organization or loses access to the repository. A secret ends
  when a newer one takes its place, which a successful Launch does at once
  and a Launch that broke off after the Box wrote its secrets does at the
  Box's next renewal (the next `gh` or `git` call within ten minutes of
  the token's end); when the Box is deleted; and when a Launch finds the
  repository under another id. A secret is pending when the last Launch that
  sent the Box its secrets (phase 3) did not reach phase 4, and no renewal has
  arrived with that secret since. With none pending, one successful Launch
  ends a secret that may have been copied. While one is pending, it takes two
  successful Launches: the first makes the pending secret the Box's only one,
  and the second replaces it. Deleting the Box always ends it, once the delete
  job has finished. The line `== 4. box` is a signal that can be forged:
  whoever can write to the Box's output, with a shell on the Box or through a
  file that an earlier setup task left and that prints at login, can print it
  before the Box wrote its secrets. The Kitchen then ends the secret the Box
  still holds, and the Box's renewals get `403` until the next Launch, which
  sends a new secret. A forged signal gives nobody a secret or a token, and
  the same person can delete the Box's secret file. Taking the exit status of
  `box.sh secrets`, run as a step of its own, in place of the line was
  considered and not built (`implementation-notes.md`, the third review of
  pull request 331). The secret is not bound to the Box's
  address. Each renewal is logged with its Box, its outcome, the caller's
  address and whether the secret was the Box's current one or the one a
  Launch just sent. The address is the one the tunnel connector on loopback
  reports, or the peer's when the caller is not that connector. A copy used
  from another network shows as an address that is not the Box's host. A copy
  used behind the same gateway as the Box, such as another machine on its
  Incus host, shows the Box's address, and the log cannot tell the two apart. No person's GitHub token is on a Box, so nobody
  acts on GitHub as a launcher whose rights are higher than their own. A person who can only read the repository cannot open the terminal.
  Repository admins set
  the secret values, and they are not private to admins: everyone with write
  access reads them from any Box. A person with read access does not get them,
  also not on a Box they launch themselves: a Launch asks for read access
  only, and since 2026-12-07 it hands the repository's secret values over only
  when GitHub says, at launch time, that the launcher can write (#296). Their
  Box works without them. A terminal that is open ends within a minute after its person loses
  write access, and within six minutes after they leave the organization: the
  Kitchen asks again every 60 seconds (#324). While GitHub cannot be asked about
  the repository, the terminal stays open for at most five minutes after the
  last yes. While it cannot be asked about the membership, the last yes counts
  for 24 hours, for an open terminal, a new one, a pairing link and `sc` alike.
  A failure of the person's own token is not such a case: they sign in again.
  Only a no that the Kitchen's own App confirmed ends a person's sign-ins; a no
  to the person's own token refuses the Box and revokes nothing. A T3 client
  that is paired stays paired after its person loses write access, because
  T3 Code holds its own session on the Box. Members of the Shared Tenant reach
  every Box over SSH whatever GitHub says. A Box's token follows its launcher's access
  with a delay of one token's life: a launcher who loses write access leaves a
  Box that can still push for at most an hour, until the token it holds ends.
  On a Kitchen whose App cannot read the organization's members, a launcher
  who left the organization is noticed only when their last confirmed
  membership is 24 hours old; a renewal is refused from then on.
  kitchen-setup shared a Box with every reader; the Kitchen shares it with
  writers (decision 9). What stays open is tracked in #296.
