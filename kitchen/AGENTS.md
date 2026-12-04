# The Kitchen: a Laravel for Rust Application

The Kitchen is the Sandcastle feature that launches a Box for a GitHub repository, issue or pull request. It is a full-stack Laravel for Rust application with an Inertia + React + TypeScript + Tailwind frontend, made from the framework's starter. Read [The Kitchen](#the-kitchen) below before changing anything; the rest of this file is the starter's guidance and applies as written.

## Project Layout

- `src/app.rs` — Application configuration (`Application::configure()`), migrations, auth, routing, and middleware.
- `src/routes/` — Route definitions (`web.rs`, `api.rs`, `channels.rs`).
- `src/http/handlers/` — Request handlers organized by resource.
- `src/http/middleware/` — Application middleware (including `HandleInertiaRequests`).
- `src/models/` — Database models and factories.
- `src/config/` — Application configuration structs.
- `src/console/` — Console commands.
- `src/events/` & `src/listeners/` — Application events and listeners (create them with the first event).
- `src/actions/` — Plain functions for domain operations, such as a Launch.
- `src/build.rs` & `src/assets.rs` — The built version and commit, and the page assets a release binary carries.
- `database/migrations/` — SQL migrations.
- `resources/js/pages/` — Inertia React page components.
- `tests/` — Feature and direct component tests (`#[laravel::test]`).

## Commands

- Run tests: `cargo test` (filter by name, e.g. `cargo test posts`)
- Run app commands: `laravel <command>` (e.g. `laravel route:list`, `laravel list`, `laravel migrate`), or `cargo run -- <command>` if the `laravel` CLI is not installed
- Lint Rust: `cargo clippy --all-targets`
- Format Rust: `cargo fmt`
- Typecheck frontend: `npm run types:check`
- Lint/format frontend: `npm run check` / `npm run check:fix`
- Build frontend assets: `npm run build` (no SSR: the appliance runs no Node)
- From the repository root: `mise run kitchen:test`, `mise run kitchen:check`, `mise run kitchen:build`, `mise run kitchen:dev`

## Conventions

- Check the installed framework docs first. Never guess Laravel for Rust APIs from Laravel PHP or other Rust frameworks—use the `writing-laravel-rust-apps` skill to locate and read the exact Markdown docs for the installed `laravel-rust` version.
- Check sibling files before adding new code and match the application's existing patterns. Be disciplined about creating new folders—organize cleanly by domain, keep a model's factory and policy in the same file as the model, and group small sets of events or listeners together rather than splitting every type into its own file.
- Keep handlers lean and resource-oriented, using standard CRUD actions (`index`, `show`, `create`, `store`, `edit`, `update`, `destroy`). When an operation doesn't fit those verbs, create a focused sub-resource handler module rather than adding custom verb functions to an existing resource.
- Write expressive, direct, idiomatic Rust. Favor clear domain names, short cohesive functions, and shallow structure over layers of indirection (no speculative repositories or abstract wrappers). Use comments sparingly—only for a non-obvious *why*, never to narrate what the code does.
- Keep tests straightforward and focused on app behavior. Write HTTP feature tests (`app.get`, `app.post`, etc.) with subsystem fakes (`queue::fake`, `mail::fake`, etc.), and test jobs, listeners, and scheduled logic directly in their own test files. Verify changes with real tests rather than throwaway scripts, and do not test framework behavior itself.

## Skills

Load the relevant skill under `.agents/skills/` when working on these areas:

- `writing-laravel-rust-apps` — Locating version-matched framework docs, application structure, resource handlers, action functions, and Rust style.
- `database-and-models` — Models, typed queries, relationships, forward-only migrations, schema builder, and factories.
- `validation-and-input` — Typed request bodies (`Valid<T>`), query structs (`Query<T>`), authorization hooks, and custom rules.
- `auth-and-authorization` — Session/request authentication, auth pages, `#[policy]` structs, and permission checks.
- `queues-and-workflows` — Queued jobs, durable workflows, events, listeners, and scheduled tasks.
- `testing-laravel-rust-apps` — Writing feature tests, database/factory/seeder setup, faking subsystems, and testing jobs and scheduled code directly.
- `inertia-frontend` — Building Inertia v3 + React + TypeScript pages, forms, shared props, and Vite Plus assets.
- `upgrading-laravel-rust` — Upgrading `laravel-rust` to the latest release and applying applicable changes from the bundled `docs/upgrade.md`.

## The Kitchen

What is specific to this application. The starter's rules above still hold.

- **Vocabulary.** `CONTEXT.md` defines Kitchen, Box, Launch, Launch Target, Launch Project, Repository secret and Kitchen admin. Use these words in code, pages and prose. A Box is not "a machine" and the Kitchen is not "the service".
- **Architecture.** `docs/adr/0001-rust-on-laravel-rust-driving-sc.md` is the decision record. Follow the framework's conventions: models, policies, plain functions in `src/actions/`, the framework's session, guards, queue, scheduler, encryption, process and HTTP clients. No ports-and-adapters layer, no repository traits.
- **Sandcastle is reached only by running `sc`** through the framework's process API (`laravel::process`, `<docs>/processes.md`). The Kitchen has no Incus client and calls no privileged Auth App API. If `sc` lacks something, add it to `sc` (Go, in this repository), not a workaround here.
- **The terminal exception.** The web terminal is a raw WebSocket on a pty, built on axum directly, in one module. It is the only code that may step outside the framework. The framework's guard and policy still decide who may open it.
- **No Node at run time.** Pages are client-rendered Inertia. Do not turn on SSR.

### Framework facts (laravel-rust 0.2.0, pinned exactly in `Cargo.toml`)

Checked against the bundled docs. Re-check them after an upgrade.

- **Fakes.** `process::fake()`, `queue::fake()`, `client::fake()` (HTTP), `event::fake()`, `mail::fake()`. Bind the handle to a named variable: dropping it restores the real subsystem. `process::fake().with("sc list*", "…")` fakes matching commands and `processes.assert_ran("…")` asserts them. Every test that reaches `sc` or GitHub uses a fake.
- **Tests** build the application through `src/testing.rs`: memory session and cache, `QUEUE_CONNECTION=sync`, and an isolated SQLite database per test, migrated from `database/migrations/` (`storage/app/testing*.sqlite`, gitignored, never the development database). They need no `.env` and no built assets. Run a job attempt with `app.job(..)`.
- **Config sections.** A struct that derives `laravel::config::Section` with `#[env("NAME", required | default = .. | seconds | separator = ",")]` on each field. No registration. Read it in a handler as a `Section<T>` argument, elsewhere as `laravel::config().section::<T>()`. Put the Kitchen's sections in `src/config/`.
- **Migrations** are Rust files directly in `database/migrations/` with one `pub async fn migrate`. `laravel::db::migrations!` in `src/app.rs` compiles every file in; nothing else registers them. They are forward-only. Generate one with `cargo run -- make:migration <name>`. The server does not migrate on start: run `kitchen migrate --force`.
- **Request limits.** A request may take 30 seconds, then it gets a `503`. Set `Timeout::after(..)` or `Timeout::none()` on a route that needs more, such as a long poll. A body read into memory may be 2 MB, a multipart form 16 MB.
- **Process limits.** `process::run` stops a command after 60 seconds. Use `Process::new(..).timeout(..)` for a long `sc` call. A queued job attempt also stops after 60 seconds and is tried once, unless `#[job(timeout = .., tries = ..)]` says otherwise.
- **Default middleware.** Global: trusted proxies, `SecurityHeaders`, `TrustHosts`, `HandleCors`, `SpoofMethods`, `TrimStrings`, `ConvertEmptyStringsToNull`. The `web` group adds `EncryptCookies`, `StartSession`, `PreventRequestForgery` and our `HandleInertiaRequests`. Routes for a Box (no browser, no CSRF token) go in `src/routes/api.rs` under `/api`.
- **Hosts.** With `APP_ENV=production` the Kitchen answers only the host in `APP_URL` and its subdomains. Any other `Host` header gets a `400`, on every route but `/up`. A probe of `/healthz` by IP address must send the Kitchen's host.
- **`APP_KEY`.** The server starts without it and answers the probes, but every page is a `500`. `kitchen key:generate --show` prints a new key.
- **Trusted proxies.** None are configured, so behind Caddy or cloudflared the Kitchen sees the proxy's address and `http`: `request.ip()`, `is_secure()` and generated URLs describe the proxy's request. The deploy slice must call `middleware.trust_proxies([..])` in `src/app.rs` `with_middleware` with the proxy's address (`<docs>/middleware.md#trusting-proxies`).
- **Routes without a group** go in `src/routes/probes.rs`. `/healthz` is there so a probe starts no session. `/up` is the framework's own health route.

### Build, version and assets

- `KITCHEN_VERSION` and `KITCHEN_COMMIT` are read at compile time (`src/build.rs`). `scripts/kitchen-build.sh` sets them from git. A plain `cargo build` reports `dev` and `unknown`. `/healthz` answers both.
- The framework reads `public/` and `resources/views/` from disk. A release build (`--features embed-assets`) carries both in the binary (`src/assets.rs`). The server, `queue:work`, `schedule:work` and `schedule:run` write them into the working directory before they start; other commands only create `storage/app` and `storage/logs`, and help, `list` and `key:generate` write nothing. So a release ships as one file, and the directory the server starts in must be writable. `APP_BASE_PATH` moves that directory. A new command that renders views must be added to `assets::needs`.
- The unpack converges on the embedded set: `storage/embedded-assets` lists what it wrote, and a listed file that is no longer embedded is removed after an upgrade. A file it did not write is never removed. Unpacks hold `storage/embedded-assets.lock`, so the server and the queue worker may start together.
- A new file under `public/` or `resources/views/` is embedded automatically. A file the binary must read from anywhere else at run time is not: embed it or generate it.
- `scripts/kitchen-smoke.sh bin/kitchen` proves the built binary runs alone.

