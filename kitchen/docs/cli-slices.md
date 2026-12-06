# Building a slice of the Kitchen's `sc` commands (issue #302)

Issue #302 is the spec: the inventory, the command tree and the API contract.
This file says what slice 0 put in place and what each of slices 1 to 9 owns.
A slice edits only the files in its own row. The route, the module
declaration, the cobra wiring, the docs subsection and the parity file are
there already.

Paths are from the repository root.

## The rule

A `/api/cli` handler gets every record it acts on from the `actions::*` finder
that the page's handler uses. It passes `cli_json::source(&token)` where the
page passes `GitHubSource::Session(&session)`. A `cli_*` handler never
compares user ids, never calls `github::repository_access`, `can_read`,
`can_write` or `is_admin`, and never loads a `BoxRecord`, `Archive` or `Job`
by id or name. `kitchen/tests/cli_parity.rs` scans the handlers for that and
fails.

Where the page's rule lives in a web handler today, the slice moves it into
`actions` and both handlers call it there. The move changes no behaviour, and
the page's existing tests must pass unchanged.

## What each slice owns

"Replace" means: the function exists as a stub. Give it its real signature and
body. Do not rename it and do not edit the file that calls it.

| Slice | Rust handlers to replace (`kitchen/src/http/handlers/`) | Go constructors to replace (`internal/cli/`) |
|---|---|---|
| 1. Box list and log | `cli_boxes::index`, `cli_boxes::show` | `box_list.go`: `newBoxListCommand`, `newBoxShowCommand`, `newBoxLogCommand` |
| 2. Stop, delete, launch | `cli_box_stops::store`, `cli_box_deletes::destroy` | `box_lifecycle.go`: `newBoxLaunchCommand`, `newBoxStopCommand`, `newBoxDeleteCommand` |
| 3. Pairing | `cli_box_pairings::store` | `box_pair.go`: `newBoxPairCommand` |
| 4. Live sessions | `cli_box_sessions::index`, `cli_box_sessions::show` | `box_session.go`: `newBoxSessionCommand` (the group, with `list` and `show`) |
| 5. Archives | `cli_archives::show`, `cli_archive_sessions::show`, `cli_archive_downloads::show` | `box_archive.go`: `newBoxArchiveCommand` (the group, with `show`, `session`, `download`) |
| 6. Jobs | `cli_job_list::index` | `kitchen_job.go`: `newKitchenJobCommand` (the group, with `list` and `show`) |
| 7. Repository secrets | `cli_repository_secrets::index`, `::update`, `::destroy` | `kitchen_secret.go`: `newKitchenSecretCommand` (the group, with `list`, `set`, `unset`) |
| 8. Cleanup | `cli_cleanup::show`, `cli_cleanup_mode::update`, `cli_cleanup_runs::store`, `cli_cleanup_box_runs::store` | `kitchen_cleanup.go`: `newKitchenCleanupCommand` (the group, with `show`, `set-mode`, `run`) |
| 9. Status, sign-in, GitHub App | `cli_me::show`, `cli_github_app::show` | `kitchen_status.go`: `newKitchenStatusCommand`, `newKitchenSignInCommand`, `newKitchenGitHubAppCommand` |

Every Go constructor has the signature
`func(config commandConfig, opts *rootOptions) *cobra.Command`.

| Slice | Other files it owns |
|---|---|
| 1 | `kitchen/src/actions/box_list.rs` (declared, empty: move `listed` here as a typed `BoxRow`), `kitchen/src/http/handlers/box_list.rs`, `kitchen/tests/cli_boxes.rs`, `kitchen/tests/cli_parity/boxes.rs`, `internal/cli/box_list_test.go`, `scripts/kitchen-e2e/steps/64-cli-box-list.sh` |
| 2 | `kitchen/src/actions/boxes.rs` (move `launchers_box` here), `kitchen/src/http/handlers/boxes.rs`, `box_stops.rs`, `kitchen/tests/cli_box_lifecycle.rs`, `kitchen/tests/cli_parity/box_lifecycle.rs`, `internal/cli/box_lifecycle_test.go`, `scripts/kitchen-e2e/steps/68-cli-box-lifecycle.sh` |
| 3 | `kitchen/src/actions/pairing.rs` (new `ask`, with a typed refusal), `kitchen/src/http/handlers/box_pairings.rs`, `kitchen/tests/cli_box_pairings.rs`, `kitchen/tests/cli_parity/box_pairings.rs`, `internal/cli/box_pair_test.go`, `scripts/kitchen-e2e/steps/64-cli-box-pair.sh` |
| 4 | `kitchen/src/http/handlers/box_sessions.rs`, `kitchen/src/actions/sessions.rs`, `kitchen/tests/cli_box_sessions.rs`, `kitchen/tests/cli_parity/box_sessions.rs`, `internal/cli/box_session_test.go`, `scripts/kitchen-e2e/steps/65-cli-box-sessions.sh` |
| 5 | `kitchen/src/actions/archives.rs` (move `readable` here), `kitchen/src/http/handlers/archives.rs`, `archive_sessions.rs`, `archive_downloads.rs`, `kitchen/tests/cli_archives.rs`, `kitchen/tests/cli_parity/archives.rs`, `internal/cli/box_archive_test.go`, `scripts/kitchen-e2e/steps/65-cli-archives.sh` |
| 6 | `kitchen/src/actions/job_list.rs` (declared, empty: move the rows of `job_list::index` here), `kitchen/src/http/handlers/job_list.rs`, `kitchen/tests/cli_job_list.rs`, `kitchen/tests/cli_parity/job_list.rs`, `internal/cli/kitchen_job_test.go`, `scripts/kitchen-e2e/steps/66-cli-jobs.sh` |
| 7 | `kitchen/src/actions/repository_secrets.rs` (move `admin_of`, add `set_checked`), `kitchen/src/http/handlers/repository_secrets.rs`, `kitchen/tests/cli_repository_secrets.rs`, `kitchen/tests/cli_parity/repository_secrets.rs`, `internal/cli/kitchen_secret_test.go`, `scripts/kitchen-e2e/steps/66-cli-secrets.sh` |
| 8 | `kitchen/src/actions/cleanup/` (new `readable.rs`, declared in its `mod.rs`), `kitchen/src/http/handlers/cleanup.rs`, `cleanup_box_runs.rs`, `cleanup_mode.rs`, `cleanup_runs.rs`, `kitchen/tests/cli_cleanup.rs`, `kitchen/tests/cli_parity/cleanup.rs`, `internal/cli/kitchen_cleanup_test.go`, `scripts/kitchen-e2e/steps/67-cli-cleanup.sh` |
| 9 | `kitchen/src/actions/github_app/` (a new file for the status props, declared in its `mod.rs`), `kitchen/src/http/handlers/github_app.rs`, `kitchen/tests/cli_me.rs`, `kitchen/tests/cli_parity/me.rs`, `internal/cli/kitchen_status_test.go`, `scripts/kitchen-e2e/steps/66-cli-status.sh` |

`GET /cli/jobs/{job}` is built (slice 0): `cli_jobs::show`, over
`actions::jobs::visible` and `actions::jobs::starters_links`. Slices 1, 2 and 6
use it from Go through `follow` and need no change to it.

Do not edit: `kitchen/src/routes/api.rs`, `kitchen/src/http/handlers/mod.rs`,
`kitchen/src/actions/mod.rs`, `kitchen/src/http/cli_json.rs`, `kitchen/src/app.rs`,
`kitchen/tests/cli_parity.rs`, `kitchen/tests/support/`, `internal/cli/box.go`,
`internal/cli/kitchen_user.go`, `internal/cli/kitchen_client.go`,
`internal/cli/kitchen_fake_test.go`, `internal/cli/root.go`,
`scripts/kitchen-e2e/steps/62-connect-target.sh`, `63-cli-setup.sh`. If one of
them lacks something, say so in your report. Do not work around it in a shared
file.

## Rust: the shared helpers

The routes are registered in `kitchen/src/routes/api.rs` with their final
guard, throttle, body limit and timeout. The path parameters are named as in
the issue: `{box}`, `{session}`, `{job}`, `{archive}`, `{owner}`, `{repo}`,
`{name}`.

A handler, as slice 1's `show` would start:

```rust
use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::visibility::Viewer;
use crate::http::cli_json;
use crate::models::User;

pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let record = Viewer::new(cli_json::source(&token), &user).find_box(&machine).await?;
    // …
}
```

| Helper | Use |
|---|---|
| `cli_json::token(&request).await?` | The CLI token the request presented. Every handler that may need GitHub starts with it. |
| `cli_json::source(&token)` | The `GitHubSource` to hand to `Viewer::new`, `boxes::access`, `jobs::visible` and every finder you move into `actions`. |
| `Viewer::new(source, &user)` | `find_box`, `find_reachable_box`, `lists`, `sees`, `access`, `github_error`, `token().await`. The same type the pages use. |
| `boxes::access(source, &user, launcher, &repository).await?` | One Box's `Access` without a `Viewer`. |
| `jobs::visible(source, &user, id).await?` | A job, for the people who see its page. |
| `cli_json::error(StatusCode::CONFLICT, "Box x is not running.")` | Any refusal: `{"error": "<a sentence a person reads>"}`. |
| `cli_json::busy(&job)` | `409` with `job` and `kind`, when `Started::Busy(job)` comes back. sc follows that job. |
| `cli_json::invalid("mode", "There is no mode loud.")` | `422` with `field`. |
| `return Err(GitHubTokenNeeded.into())`, or `?` on a finder | `428 {"error":"github_token_needed"}`. `app.rs` renders it. Do not build the `428` by hand. |
| `cli_json::source(&token).token(&user).await.is_ok()` | Whether a GitHub token is at hand, for slice 9's `"github": "ready"\|"needed"`. It reads the grant and takes nothing. |
| `laravel::abort(404)`, `laravel::abort(403)`, or `?` on a finder | Rendered as `{"error": …}` under `/api/cli/`. `404` is "no such thing, or you may not see it". `403` is "you see it and may not do this". |

A finder you move takes the source as its first argument, as
`boxes::access` does:

```rust
pub async fn launchers_box(source: GitHubSource<'_>, user: &User, machine: &str) -> laravel::Result<BoxRecord>
```

The page calls it with `GitHubSource::Session(&session)`.

Rules that tests do not all catch:

- A route `sc` polls (`GET /cli/boxes/{box}/sessions/{session}`) writes no
  table. `kitchen/AGENTS.md`, "Guard", says why.
- The GitHub token never goes into a log line, an error text or an answer.
- A person's own Boxes and jobs ask GitHub nothing. Do not call
  `viewer.token()` before you know the request needs it.
- Slice 4: the page keeps GitHub's answer for 60 seconds in the session. The
  API keeps it for 60 seconds per CLI token and Box, in memory or in a cache
  store that is not `database`.

## Rust: tests

`kitchen/tests/support/cli.rs` has the helpers. A test file starts with:

```rust
mod support;

use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

#[laravel::test(app = simulated_app)]
async fn a_reader_sees_the_box(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let lena = Person::new("lena").writes("moyn-dev/kitchen");
    sign_in(&app, &lena).await;
    let (record, _job) = launched_box("lena", "kitchen", 7).await?;
    machines.lock().unwrap().push(record.machine.clone());
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;

    get(&app, &rita, "/api/cli/boxes/lena-kitchen-7").await.assert_ok();

    drop_grant(&rita).await?;
    get(&app, &rita, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));

    Ok(())
}
```

| Helper | Use |
|---|---|
| `simulated_app()`, `kitchen()` | The app factory. `kitchen().with_env("KITCHEN_ADMINS", "ada").create()` adds to it. |
| `Person::new("rita").reads(..).writes(..).administers(..).issues(..).with(field, value)` | A person of simulated GitHub. |
| `sign_in(&app, &person).await` | A browser session. Use it as `.with_cookies_from(&browser)`. |
| `cli_token(&app, &person).await` | A CLI token with a GitHub grant. |
| `cli_token_approved_by(&app, &browser).await` | The same, approved in a browser you hold. The approval takes the GitHub token out of that session. |
| `drop_grant(&token).await?` | The person "whose grant is gone": the next request that needs GitHub is a `428`. |
| `grant_kept(&token)`, `read_copy_kept(&token)` | Whether the grant, or the access-only copy, is in the cache. |
| `get`, `post`, `put`, `delete`, `call(&app, &token, "PUT", path, Some(body))` | sc's request, with the bearer and `Accept: application/json`. |
| `launch(&app, &token, "kitchen#7")` | `POST /api/cli/launches`. |
| `launched_box(launcher, repo, n).await?` | A `BoxRecord` and its finished launch job. |
| `deleted_archive(launcher, repo, n).await?` | An `Archive` row. It has no file. |
| `launch_project(&machines)` | The `sc` fake. Add what you need with `.with("sc …", "…")`, then `.prevent_stray_processes()`, and keep the handle in a named variable. |
| `user("lena").await?` | The `User` row of a person who signed in. |

Each endpoint is tested for its success shape, every error status the issue
lists for it, and `428` without a grant.

### The parity table

Add one row per endpoint in your `kitchen/tests/cli_parity/<file>.rs`:

```rust
use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![Row {
        endpoint: "GET /cli/boxes/{box}",
        web: |subject| Call::get(format!("/boxes/{}/log", subject.machine)),
        api: |subject| Call::get(format!("/api/cli/boxes/{}", subject.machine)),
        sc: None,
        fakes: None,
    }]
}
```

- `endpoint` is the method and path exactly as `CONTRACT` in
  `kitchen/tests/cli_parity.rs` writes it.
- `subject` has `machine` (a running Box of lena's for an issue of
  `moyn-dev/kitchen`), `job` (its finished launch job), `archive` (the archive
  of another deleted Box of lena's) and `repository` (`moyn-dev/kitchen`).
  Every call gets a fresh subject, so a row may stop or delete its Box.
- `Call::post(path).with(json!({..}))` carries a body: a form for the web
  call, JSON for the API call.
- `sc: Some(|project| project.with("sc connect -q * -- …", "…"))` adds what
  the row needs of `sc`. `fakes: Some(|| Box::new(laravel::queue::fake()))`
  holds any other fake while the row runs.
- The row runs as seven people: the launcher, a writer, a reader, a repository
  admin, a stranger, a Kitchen admin (`ada`), and a reader without a GitHub
  token. The page and the endpoint must both allow, or both answer `404`,
  `403`, or "needs GitHub" (the page's trip through GitHub, the API's `428`).
- A route that answers anything but `501` and has no row fails
  `every_built_endpoint_is_in_the_parity_table`.

## Go: the shared helpers

`internal/cli/kitchen_client.go`. A command, as slice 2's stop would run:

```go
RunE: func(cmd *cobra.Command, args []string) error {
	kitchen, err := kitchenFor(cmd.Context(), config)
	if err != nil {
		return err
	}
	var started kitchenJobRef
	_, err = kitchen.call(cmd.Context(), http.MethodPost, "/api/cli/boxes/"+url.PathEscape(args[0])+"/stop", nil, &started)
	var refusal *kitchenError
	if errors.As(err, &refusal) && refusal.busy != nil {
		started, err = *refusal.busy, nil
	}
	if err != nil {
		return err
	}
	if detach {
		return writeKitchenAnswer(config, opts, fmt.Sprintf("Stopping Box %s: job %d.", started.Machine, started.Job), started)
	}
	job, err := kitchen.follow(cmd.Context(), started)
	if err != nil {
		return err
	}
	return writeKitchenAnswer(config, opts, fmt.Sprintf("Box %s is stopped.", job.Machine), job)
},
```

| Helper | Use |
|---|---|
| `kitchenFor(ctx, config)` | The client. It finds the Kitchen as `sc connect <target>` does and asks for no Tenant Access. |
| `kitchen.call(ctx, method, path, body, &into)` | One request. It signs in on first use, signs in again after `401`, renews the grant after `428`, and asks again. `path` starts with `/api/cli/`. It returns the status and, for a refusal, a `*kitchenError`. A `GET`, `PUT` and `DELETE` is repeated when the Kitchen fails. A `POST` is sent once. |
| `*kitchenError` | `status`, `message` (the Kitchen's sentence), `busy` (`*kitchenJobRef`, on a `409` that names a job), `field` (on a `422`). Read it with `errors.As`. |
| `kitchen.follow(ctx, kitchenJobRef{Job, Kind, Machine})` | Prints the job's log to stderr by phase and returns the job as it ended. A failed job is an error. The words fit `Kind`: `launch`, `stop`, `delete`. |
| `kitchen.download(ctx, path, file)` | Streams a `GET` to `file`, or with `""` to the name the Kitchen gives. It returns the path written. |
| `kitchen.launch(ctx, target)` | `POST /api/cli/launches` with its follow, as `sc connect <target>` uses it. Slice 2's `sc box launch` uses this, or `call` plus `follow` for `--detach`. |
| `kitchen.signIn(ctx, "")` | The browser sign-in on its own, for slice 9's `sc kitchen sign-in`. It stores the token and returns it. |
| `cloneTarget(ctx, number)`, `githubRepositoryOf(origin)`, `gitOriginURL` | `--repo` defaults to the clone's `origin` (slice 7). |
| `writeKitchenAnswer(config, opts, text, answer)` | Prints `answer` as JSON with `--json` or `--output json`, else `text`. |
| `confirmMissingYes(config, prompt, "refusing to … without --yes")` | The prompt for `sc box delete`, `secret unset`, `cleanup set-mode act`, and `cleanup run` in mode `act`. |

A command writes its result to `config.stdout` and progress to
`config.stderr`. Make your commands visible by not setting `Hidden`.
`hideWhileUnbuilt(group)` on your own group is not needed once it has a built
command. `sc box` and the description of `sc kitchen` show themselves when
the first command under them is built.

A command named `delete` must register `--yes`
(`TestDestructiveCommandsRegisterYes`).

## Go: tests

`internal/cli/kitchen_fake_test.go` has the fake Kitchen and the run helper:

```go
func TestBoxStopFollowsTheJob(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("POST", "/cli/boxes/{box}/stop", func(call fakeKitchenCall) (int, any) {
		return 202, map[string]any{"job": 9, "kind": "stop", "machine": call.Params["box"]}
	})
	kitchen.handle("GET", "/cli/jobs/{job}", func(fakeKitchenCall) (int, any) {
		return 200, map[string]any{"id": 9, "kind": "stop", "state": "done", "machine": "alice-kitchen-12", "lines": []any{}}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, stderr, err := run.sc("box", "stop", "alice-kitchen-12", "--json")
	// …
}
```

| Helper | Use |
|---|---|
| `newFakeKitchen(t)` | The fake. It answers the sign-in, the poll, `DELETE /cli/token` and `POST /cli/launches` itself. |
| `kitchen.handle(method, path, fn)` | Adds a route. `path` is as in `routes/api.rs`, such as `/cli/boxes/{box}`. `fn` returns the status and a body: a value for JSON, a `fakeKitchenFile{Name, Data}` for a download, or `nil`. An unknown bearer gets `401` before `fn` runs. |
| `kitchen.handleNeedingGitHub(method, path, fn)` | The same, answering `428` while the token has no grant. `delete(kitchen.grants, token)` takes the grant away. |
| `fakeKitchenCall` | `Token`, `Params`, `Query`, `Body`. |
| `kitchen.calls` | The requests that reached your routes, as `"GET /api/cli/boxes?view=others"`. |
| `kitchen.signIns` | One entry per sign-in: `""` for a new one, the token for a renewal. |
| `newKitchenRun(t, kitchen)` | A person who is no member of the Shared Tenant. `run.config` is the command's config: set `stdin` and `stdinIsTerminal` for a prompt. |
| `run.sc(args...)` | Runs the command and returns stdout, stderr and the error. |
| `run.signedIn()` | sc holds a token with a grant already. Without it the command signs in first, and `run.opened` gets the URL. |

Each command is tested for its text and its `--json` output, the sign-in on
first use, the renewal on `428`, and the refusal without `--yes` and without a
terminal where the command asks. Do not edit `kitchenCommandTree` in
`kitchen_client_test.go`: its tests pass for a built command as they are.

## Docs and e2e

Fill only your own subsection, and leave the separator lines between
subsections as they are:

- `docs/usage.html`: the `<h4>` of your slice under `id="kitchen-cli"`.
  Replace its "Not built yet." paragraph.
- `docs/e2e-sc2.md`: your `### 33x` heading under Phase 33. Replace "Not built
  yet." with the steps and PASS criteria. The step ids are fixed: `cli-list-*`
  (1), `cli-life-*` (2), `cli-pair-*` (3), `cli-sess-*` (4), `cli-arch-*` (5),
  `cli-job-*` (6), `cli-secret-*` (7), `cli-cleanup-*` (8), `cli-status-*` (9).
- `docs/agents/skills/sandcastle/reference/kitchen.md`: your `##` heading.
  Then run `make skill-sync`. If `internal/agentskill/` conflicts in a merge,
  run `make skill-sync` again. Do not resolve it by hand.
- `implementation-notes.md`: one dated entry for what the issue did not
  settle. The file merges by union.

Your e2e step file runs against `kitchen-mock`, after `62-connect-target.sh`
signed sc out. `scripts/kitchen-e2e/steps/63-cli-setup.sh` has the helpers:

```bash
cli_list_mine() {
  cli_as alice
  rc_of cli_sc list alice "box list --json"
  has "$out" "rc=0" "sc box list"
  same "$(cli_stdout "$out" | jq -r '.boxes[].machine' | grep -c "^$MOCK_BOX\$")" 1 "alice's Box in the list"
  rc_of browser "page alice /boxes | jq -r '.props.boxes[].machine' | grep -c '^$MOCK_BOX\$'"
  same "$out" 1 "the same Box on the page"
}
step cli-list-a "sc box list shows what the Box list page shows" cli_list_mine
```

`cli_as <person>` signs sc out, so the next command signs in as that person.
`cli_sc <name> <person> "<sc arguments>"` runs sc to its end and has the person
type each code sc asks for. Each step file also runs one refusal as bob, who
reads `acme/widgets` and does not write to it, and checks that the page
refuses bob the same way. Slice 2 launches its own Box from a mock seed issue
no other step uses.

## Commands

```bash
# Rust, in kitchen/ (.cargo/config.toml sets the build directory and one test thread)
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --test cli_parity      # the table, the scan, the contract
cargo test --locked --test cli_boxes       # your own file

# Go, at the repository root
gofmt -l internal cmd
go vet ./...
go test ./...
go test ./internal/cli -run 'Kitchen|Box|ConnectTarget'

# Docs
make skill-sync

# The binary
make build && bin/sc box --help && bin/sc kitchen --help
```

Branch from `kitchen/cli-foundation` until it is merged, then from
`kitchen/integration`. Open the pull request against `kitchen/integration`.
