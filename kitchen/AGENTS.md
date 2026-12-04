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
- **Tests** build the application through `src/testing.rs`: memory session and cache, `QUEUE_CONNECTION=sync`, and an isolated SQLite database per test, migrated from `database/migrations/` (`storage/app/testing*.sqlite`, gitignored, never the development database). They need no `.env` and no built assets. Run a job attempt with `app.job(..)`; it does not call the job's `failed` hook, a dispatch on the sync queue does. Tests run one at a time (`RUST_TEST_THREADS=1` in `.cargo/config.toml`): in parallel, about one run in twenty failed at boot with "the SQLite database is locked", in a different test each time.
- **Config sections.** A struct that derives `laravel::config::Section` with `#[env("NAME", required | default = .. | seconds | separator = ",")]` on each field. No registration. Read it in a handler as a `Section<T>` argument, elsewhere as `laravel::config().section::<T>()`. Put the Kitchen's sections in `src/config/`.
- **Migrations** are Rust files directly in `database/migrations/` with one `pub async fn migrate`. `laravel::db::migrations!` in `src/app.rs` compiles every file in; nothing else registers them. They are forward-only. Generate one with `cargo run -- make:migration <name>`. The server does not migrate on start: run `kitchen migrate --force`.
- **Request limits.** A request may take 30 seconds, then it gets a `503`. Set `Timeout::after(..)` or `Timeout::none()` on a route that needs more, such as a long poll. A body read into memory may be 2 MB, a multipart form 16 MB.
- **Process limits.** `process::run` stops a command after 60 seconds. Use `Process::new(..).timeout(..)` for a long `sc` call. A queued job attempt also stops after 60 seconds and is tried once, unless `#[job(timeout = .., tries = ..)]` says otherwise.
- **Default middleware.** Global: trusted proxies, `SecurityHeaders`, `TrustHosts`, `HandleCors`, `SpoofMethods`, `TrimStrings`, `ConvertEmptyStringsToNull`. The `web` group adds `EncryptCookies`, `StartSession`, `PreventRequestForgery` and our `HandleInertiaRequests`. Routes for a Box (no browser, no CSRF token) go in `src/routes/api.rs` under `/api`.
- **Hosts.** With `APP_ENV=production` the Kitchen answers only the host in `APP_URL` and its subdomains. Any other `Host` header gets a `400`, on every route but `/up`. A probe of `/healthz` by IP address must send the Kitchen's host.
- **`APP_KEY`.** The server starts without it and answers the probes, but every page is a `500`. `kitchen key:generate --show` prints a new key.
- **Trusted proxies.** Loopback only (`middleware.trust_proxies(["127.0.0.0/8", "::1/128"])` in `src/app.rs`). The deployed Kitchen listens on `127.0.0.1` behind the tunnel connector on the same host, so `X-Forwarded-*` from loopback decides `request.ip()`, `is_secure()`, `full_url()` and the `Secure` cookie flag; from any other address the headers are ignored. A proxy on another host must be added there (`<docs>/middleware.md#trusting-proxies`). `tests/trusted_proxies.rs` holds both cases.
- **Routes without a group** go in `src/routes/probes.rs`. `/healthz` is there so a probe starts no session. `/up` is the framework's own health route.

### Build, version and assets

- `KITCHEN_VERSION` and `KITCHEN_COMMIT` are read at compile time (`src/build.rs`). `scripts/kitchen-build.sh` sets them from git. A plain `cargo build` reports `dev` and `unknown`. `/healthz` answers both.
- The framework reads `public/` and `resources/views/` from disk. A release build (`--features embed-assets`) carries both in the binary (`src/assets.rs`). The server, `queue:work`, `schedule:work` and `schedule:run` write them into the working directory before they start; other commands only create `storage/app` and `storage/logs`, and help, `list` and `key:generate` write nothing. So a release ships as one file, and the directory the server starts in must be writable. `APP_BASE_PATH` moves that directory. A new command that renders views must be added to `assets::needs`.
- The unpack converges on the embedded set: `storage/embedded-assets` lists what it wrote, and a listed file that is no longer embedded is removed after an upgrade. A file it did not write is never removed. Unpacks hold `storage/embedded-assets.lock`, so the server and the queue worker may start together.
- A new file under `public/` or `resources/views/` is embedded automatically. A file the binary must read from anywhere else at run time is not: embed it or generate it.
- `scripts/kitchen-smoke.sh bin/kitchen` proves the built binary runs alone.


### Sign-in and GitHub access

- **Sign-in** is the framework's social login with its built-in `github` driver, pointed at the install's GitHub App (`GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`; a GitHub App takes no scopes and needs no private key here). Routes: `GET /auth/github/redirect`, `GET /auth/github/callback`, `POST /sign-out`. The framework checks the OAuth state against the session, once (PKCE included). `src/actions/sign_in.rs` lets in only an active member of `KITCHEN_GITHUB_ORG` and records the `User`, found by `github_id` (a login can be renamed). The home page is the auth `login` page, so a guest sent away by `Authenticated<User>` lands there.
- **`User`** has no password and no email. It keeps the nullable `password` and `remember_token` columns only because the `Authenticatable` derive needs them; `login` is its `#[auth(username)]`.
- **The GitHub token is never stored at rest in plaintext.** After sign-in the person's token (with its refresh token) is encrypted with `APP_KEY` and kept in their session for at most an hour, or until GitHub's own expiry if sooner. `actions::github::token(&session, &user)` returns it, or forgets a stale or foreign one and fails with `GitHubTokenNeeded`. Return that error with `?`: a browser `GET` is sent through GitHub again (silent when the App is already authorized) and back to the same URL; a `POST` comes back to the home page; a JSON request gets `401`. A launch takes the token out of the session and hands it to the queued job, encrypted in the job's payload (see "Boxes, jobs and running sc").
- **Repository access** comes from GitHub with the person's token, never from a cache: `actions::github::{repository_access, can_read, is_admin, issue_exists}`, with `Repository` parsed from `owner/name` at the boundary. GitHub's `404` and `403` mean "no access", except a `403` that is a rate limit (`x-ratelimit-remaining: 0` or `retry-after`); a `401` is `GitHubTokenNeeded`; anything else is an error, not a refusal. The membership check at sign-in follows the same rule, so a GitHub outage is a `500`, never a refusal page. A refused sign-in signs out whoever the browser was signed in as: a silent re-authorization refused means the person left the organization.
- **Every GitHub call** goes through `laravel::http::client`, so `client::fake()` answers it in tests. The API address is `actions::github::api_url()` (`KITCHEN_GITHUB_API_URL`, else derived from `GITHUB_URL`).
- **Simulated GitHub** (`KITCHEN_SIMULATE_GITHUB_TOKEN`): `POST /auth/simulate` exists only then. The simulated token carries the whole `SimulatedPerson` (membership, repositories with their access, issues), so every GitHub question asked with it answers from that person, in a request or a job, and no HTTP is sent. To simulate more (a pull request's head branch, an issue's title), add a field to `SimulatedPerson` and a form field to `simulated_sign_in.rs`, and answer it in the action's `Source::Simulated` arm. `pulls` (numbers that are pull requests) was added this way. A simulated token carries the refresh token `simulated_refresh_token`, which `POST /api/github-token` renews in simulate mode. A Box launched in simulate mode gets the simulated token as its GitHub token; no repository has a `kitchen-setup.toml` or a branch there.
- **Kitchen admins** are `KITCHEN_ADMINS` (comma-separated logins, case-insensitive). A login can be renamed and then reused by someone else, so an operator removes a renamed admin's old login: `user.authorize(KitchenPolicy::administer, ()).await?`.
- **Tests**: `tests/sign_in.rs` drives the real OAuth flow with `client::fake()` (the framework's `social::fake()` skips the state check, so it cannot test a forged state). A test that needs a page of its own adds it with `.with_routing(..)` on its app factory, as `tests/github_token.rs` does.

### Boxes, jobs and running sc

- **Models** (`src/models/`, one migration `2026_12_04_000000_create_boxes_table.rs`). `BoxRecord` (table `boxes`) is what the Kitchen knows of a Box: `machine` (its Machine's name, unique), `user_id` (the launcher), `owner`, `repo`, `kind` (`repo`, `issues`, `pull`), `number`, `branch`, `title`, `launched_at`, `last_launch` (`done` or `failed`), `paired_at`. The type is not named `Box` because that would shadow `std::boxed::Box` wherever it is imported. `Job` (table `box_jobs`; the queue owns `jobs`) is one launch or delete: `kind`, `machine`, `user_id` (who started it), `owner`, `repo`, `state` (`queued`, `running`, `done`, `failed`), `exit`, `failure`, `started_at`, `ended_at`. A `Job` names its Box by `machine` and carries its own repository, so it outlives the Box's record. `JobPhase` (`job_phases`) and `JobLine` (`job_lines`) are its log. Whether a Machine exists and runs is never stored: ask `actions::sc::machines()`.
- **Launch Target and Box name** (`src/actions/launch/target.rs`). `LaunchTarget { repository, kind: Repository | Issue(n) | PullRequest(n) }` is parsed once, from a URL (`LaunchTarget::issue`, `from_words`) or a record (`BoxRecord::target()`), then trusted. `BoxName::of(login, &target)` applies kitchen-setup's rule and refuses a name that is not one DNS label of at most 63 characters starting with a letter. The rule is not one-to-one (`a` with `b-c` and `a-b` with `c` come to one name), so `launch::check` refuses a name whose record belongs to another person or target (`Refusal::Taken`), and a record's `user_id` and target never change. Every `sc` function takes a `&BoxName`, so no unchecked string reaches a command line.
- **One unfinished job per Box** is a partial unique index on `box_jobs(machine)` for `queued` and `running`. Start every job with `actions::jobs::start(kind, &name, owner, repo, &user)`: it answers `Start::Started(job)` or `Start::Busy(job)` with the job in the way. End it with `actions::jobs::end(&job, End::done())` or `End::failed(exit, message)`; a job that has ended is not ended again. A delete job (#265) uses the same two calls and gets the exclusion for free. An unfinished job older than 75 minutes was lost with its worker and is failed by the next `start`.
- **Running `sc`** (`src/actions/sc.rs`): `machines()` (`sc ls --json` of the Launch Project), `create(&name, image, HostAccess)`, `start(&name)`, `connect(&name, command)`, `path(&name)`. Each builds one `Process` with a minimal environment; the caller sets a timeout and runs or streams it. Add a new `sc` call as one more function there. Never call `ensure_successful` on a command that talks to a Box: `ProcessFailed` carries the output, and the worker reports errors to the log file. Check `result.exit_code()` and write to the job's log.
- **A job logs by phase** through `actions::job_log::JobLog`. `JobLog::open(&job)`, then `begin(n, "name")`, `say("...")` for the job's own lines, `output(Stream::Stdout | Stream::Stderr, &chunk)` for a command's output (the streams are buffered apart, so a line of `sc` on stderr cannot split a heading or a secret on stdout), `end(outcome)`. A line `== N. name` in the output opens phase N by itself, and the Box's step lines (`-- name: what`, `   done 3s`) decide an `already` outcome. `redact([..])` replaces the given secret values in every stored line, and each line of a value of several lines. `withhold_from("pairing")` stores nothing a command prints from that phase on; only `say` lines and lines the caller stores on purpose get through. Stream a command with `process.start()?` and `chunks()`, as `launch::run::stream` does, so the log grows while the command runs.
- **The Launch** is `actions::launch`: `check` (membership, read access, the issue, the Box name, all before anything exists) returns `Checked` or a `Refusal`; `start` claims the job, records the Box and dispatches `jobs::LaunchBox`; `run` does the phases of `images/box/README.md` and is safe to repeat. It reads the `Job` row again first, because the queue's copy is as old as the dispatch, and one attempt has 27 minutes (`DEADLINE`), under the queued job's 30. Expected failures end the `Job` as failed and return `Ok`, so the queue does not retry them; an unexpected error returns `Err`, the queue tries once more (`tries = 2`, `timeout = 30.minutes()`), and the `failed` hook ends the `Job`. A new target kind (#259) adds a route, a `check` arm in place of `Refusal::NotYet`, and its branch.
- **Secrets for a Box** go through `launch::BoxSecrets`: `set("NAME", value)` adds a line to what `box.sh secrets` reads on stdin and adds the value, plain and as quoted for bash, to the log's redaction list. `tell("NAME", value)` adds a line that is no secret. Repository secrets (#264) are one `set` per secret in `run.rs` where the GitHub token is set.
- **The GitHub token moves to the Box.** GitHub accepts a refresh token once, so a launch takes the token out of the launcher's session (`github::forget_token`) and the Box owns that grant from then on. The token travels in the queue payload as `crypt::encrypt` text (`Encrypted<T>` does not work in a `Queueable`), and `src/config/queue.rs` sets `FailedJobs::Discard` so a failed job leaves no payload behind. A page that needs GitHub after a launch gets `GitHubTokenNeeded` and a silent trip through GitHub. The job page therefore lets the starter see their own job without asking GitHub; anyone else needs read access, asked live.
- **Pairing links** (`actions::pairing`) are never in the log. The last link of each kind that the Box printed counts, because `box.sh pair` runs last. They are kept encrypted for 15 minutes in the `database` cache store, by name, because the worker writes them and the server reads them. The job page gives them to the starter only. `actions::boxes::t3_origin(&machine)` is where a browser reaches a Box's T3: today `http://<private IP>:3773`. The Box hostname slice (#260) changes that one function.
- **The Box's files** are embedded by `build.rs` from `../images/box` into `BOX_FILES` and tarred at launch (`launch::box_files_archive`), with the repository's `kitchen-setup.toml` beside them when GitHub has one. A change under `images/box/` rebuilds the Kitchen.
- **`POST /api/github-token`** (`src/http/handlers/box_github_token.rs`) is where a Box renews its token. The refresh token is the credential. Body limit 4096 bytes, 30 requests a minute per caller. The answer is the three lines `images/box/github-token.sh` reads. It stores nothing.
- **Adding a page.** A handler in `src/http/handlers/<name>.rs` taking `Authenticated<User>` and returning `inertia::render("Dir/Page", props! { .. })`; a route in `src/routes/web.rs` (declare it before the `/{owner}/{repo}/...` routes if its first segment is fixed); a page in `resources/js/pages/Dir/Page.tsx` with its prop types in `resources/js/types/`; a feature test that asserts `.assert_inertia().component("Dir/Page")` and the props. A page that changes while it is open polls with `usePoll(3000, { only: [..] })`, as `Jobs/Show.tsx` does, and its handler answers the partial reload.
- **Tests** for all of this are `tests/launch.rs` and `tests/box_github_token.rs`. `sc(&machines, on_box)` in `tests/launch.rs` is a fake Launch Project: `sc create` adds the Machine that `sc ls` then lists. The fake asserts exact command lines, so use the `ran(&processes, "part")` helper to count. `scripts/kitchen-smoke.sh` launches a Box with the built binary, a stand-in `sc` and a real `queue:work`.

### Deleting a Box, archives and stopping

- **Delete** is `actions::delete`: `start(&user, &record)` claims the Box with `jobs::start(JobKind::Delete, ..)` and dispatches `jobs::DeleteBox`; `run` does six phases (machine, pack, fetch, verify, keep, delete) and is safe to repeat. Who may is the caller's question: `http::handlers::boxes::launchers_box` answers 403 for a reader and 404 for anyone else. No verified archive, no `sc delete`.
- **The transfer** is `sc connect -q <box> -- cat ~/.kitchen-archive.tar`, streamed as bytes, hashed and compressed with zstd as it arrives (`storage::write_stream`), then decompressed again from storage and compared with the sha256 and size the Box printed. Box scripts that need a body go in with `bash -s` and `.input(..)`.
- **`Archive`** (`src/models/archive.rs`) keeps a copy of the Box's record, the file name under `archives/` on the default disk, its size and the tar's sha256. `deleted_at` is `None` until the Machine is deleted, and such an archive is never shown: use `actions::archives::{deleted, find}`. `actions::archives::{sessions, transcript}` read an archive; `readable_by` lists what a person may read without failing when GitHub does; `expire` removes file and record, and files nobody recorded, after `KITCHEN_ARCHIVE_DAYS` (`config::archives::Archives`) and runs hourly from `src/console/mod.rs`.
- **Transcripts** are parsed by `actions::transcript` from bytes, with no file or Box, for archives and for a running Box's sessions alike.
- **Stop** is `actions::stop::stop(&name)`, a plain function: it notes `Work::Clean` or `Work::NotPushed` on the record and runs `sc stop`. Read the note with `BoxRecord::work_since_launch()`: a note from before the last launch is no note. It takes no job, so a caller claims the Box first. The button goes through `stop::start`, a `JobKind::Stop` job (`jobs::StopBox`).
- **Who sees what**: `actions::boxes::access` returns `Launcher`, `Reader` or `None`; the launcher is known without GitHub.
- **Tests**: `tests/delete.rs`. Its fake `sc` keeps the Launch Project's Machines with their states, and `failing` patterns fail to start, as when the worker dies in that command.
