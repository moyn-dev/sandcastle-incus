# ADR-0001: The Kitchen is a Rust service on laravel-rust that drives Sandcastle through `sc`

Date: 2026-12-04. Status: accepted (2026-12-04).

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
   appliance a restricted Incus certificate and an SSH key scoped to the Launch
   Projects. General service accounts stay out of scope.
6. **GitHub decides access.** A person signs in through the install's own
   GitHub App, which the Kitchen sets up itself (decision 8). Organization
   membership and repository read access decide who may launch and who may see
   a Box. Sandcastle's allowlist is not consulted.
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
