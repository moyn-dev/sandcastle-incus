mod support;

use std::sync::{Arc, Mutex};

use app::actions::launch::{BoxName, LaunchTarget};
use app::jobs::LaunchBox;
use app::models::{
    BoxRecord, Job, JobKind, JobLine, JobState, RepositoryNames, RepositorySecret, RepositorySelection, User,
};
use laravel::auth::social::Token;
use laravel::crypt;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::github_app::{BOX_TOKEN, MINT_PATH, box_write, granted, installed, minted_as};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const PAGE: &str = "/moyn-dev/kitchen/secrets";
const VALUE: &str = "sk-live-RepositorySecret-0123456789";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";

const ASKS: &str = r#"
[features]
nesting = "optional"
[secrets.API_KEY]
description = "the key of the test API"
required = true
[secrets.MIRROR_TOKEN]
description = "a token for the mirror"
required = false
"#;

fn kitchen() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure().with_envs([
        ("APP_URL", "https://kitchen.example.dev"),
        ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ("KITCHEN_SC_BIN", "sc"),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT),
    ])
}

fn simulated_app() -> Application {
    kitchen()
        .with_env("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN)
        .create()
}

fn live_app() -> Application {
    kitchen()
        .with_envs([
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
        ])
        .create()
}

/// Signs `login` in through simulated GitHub. `access` is `admin`, `write` or `read` on moyn-dev/kitchen,
/// or anything else for none; issue 7 exists, and `kitchen_setup` is the repository's file.
async fn sign_in(app: &Application, login: &str, access: &str, kitchen_setup: &str) -> TestResponse {
    let mut form = vec![
        ("token", SIMULATE_TOKEN),
        ("login", login),
        ("issues", "moyn-dev/kitchen#7"),
        ("kitchen_setup", kitchen_setup),
    ];
    if ["admin", "write", "read"].contains(&access) {
        form.push((access, "moyn-dev/kitchen"));
    }

    app.post("/auth/simulate").form(form).await
}

/// Signs `login` in with `access` to the repository that has this name and this GitHub id now.
/// Issue 7 exists in it, and its file is `ASKS`.
async fn sign_in_to(app: &Application, login: &str, access: &str, repository: &str, id: u64) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN.to_owned()),
            ("login", login.to_owned()),
            ("issues", format!("{repository}#7")),
            ("kitchen_setup", ASKS.to_owned()),
            (access, repository.to_owned()),
            ("ids", format!("{repository}={id}")),
        ])
        .await
}

async fn set(app: &Application, signed_in: &TestResponse, name: &str, value: &str) -> TestResponse {
    app.post(PAGE)
        .with_cookies_from(signed_in)
        .form([("name", name), ("value", value)])
        .await
}

type Machines = Arc<Mutex<Vec<&'static str>>>;

fn listing(machines: &Machines) -> String {
    let entries: Vec<Value> = machines
        .lock()
        .unwrap()
        .iter()
        .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
        .collect();

    json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
}

/// A Box that goes well, and whose tools print every secret they were handed, as a careless
/// setup script would.
fn box_output() -> String {
    format!(
        "API_KEY is {VALUE}\n== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\nsetup: using {VALUE}\n\
         Thread path: /threads/abc\n== 5. pairing\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\n\
         App link: t3code://pair?token={PAIRING_TOKEN}\n"
    )
}

fn sc(machines: &Machines) -> ProcessFake {
    sc_of(machines, BOX)
}

fn sc_of(machines: &Machines, name: &'static str) -> ProcessFake {
    let listed = machines.clone();
    let created = machines.clone();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            process::result().output(listing(&listed))
        })
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push(name);
            process::result()
        })
        .with("sc connect -q *box.sh secrets*", box_output())
        .with("sc connect *", "")
        .prevent_stray_processes()
}

fn box_stdin(processes: &ProcessFake) -> String {
    processes
        .ran()
        .iter()
        .find(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())
        .unwrap_or_default()
}

fn ran(processes: &ProcessFake, part: &str) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains(part))
        .count()
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

async fn the_job() -> laravel::Result<Job> {
    Ok(Job::query().first().await?.expect("a job"))
}

#[laravel::test(app = simulated_app)]
async fn a_repository_admin_sets_and_removes_a_value_and_never_sees_it_again(app: Application) -> laravel::Result<()> {
    let alice = sign_in(&app, "alice", "admin", ASKS).await;

    app.get(PAGE)
        .with_cookies_from(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .component("RepositorySecrets/Index")
        .equals("repository.label", "moyn-dev/kitchen")
        .equals("file.state", "read")
        .equals("asked.0.name", "API_KEY")
        .equals("asked.0.description", "the key of the test API")
        .equals("asked.0.required", true)
        .equals("asked.0.value", Value::Null)
        .equals("asked.1.name", "MIRROR_TOKEN")
        .equals("asked.1.required", false)
        .etc();

    set(&app, &alice, "API_KEY", VALUE)
        .await
        .assert_redirect_to(PAGE)
        .assert_session_has("status", "API_KEY is set.");
    app.assert_database_has(
        "repository_secrets",
        json!({ "owner": "moyn-dev", "repo": "kitchen", "name": "API_KEY" }),
    )
    .await;
    app.assert_database_missing("repository_secrets", json!({ "value": VALUE }))
        .await;

    let page = app.get(PAGE).with_cookies_from(&alice).await;
    page.assert_ok().assert_dont_see(VALUE);
    page.assert_inertia()
        .equals("asked.0.value.set_by", "alice")
        .equals("asked.1.value", Value::Null)
        .etc();

    set(&app, &alice, "API_KEY", "a-second-value-123")
        .await
        .assert_redirect_to(PAGE);
    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].value.as_str(), "a-second-value-123");

    app.delete(format!("{PAGE}/API_KEY"))
        .with_cookies_from(&alice)
        .await
        .assert_redirect_to(PAGE)
        .assert_session_has("status", "API_KEY has no value now.");
    app.assert_database_count("repository_secrets", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_an_admin_of_the_repository_reads_or_changes_its_secrets(app: Application) -> laravel::Result<()> {
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);

    let bob = sign_in(&app, "bob", "read", ASKS).await;
    app.get(PAGE).with_cookies_from(&bob).await.assert_forbidden();
    set(&app, &bob, "API_KEY", "bobs-own-value-123")
        .await
        .assert_forbidden();
    app.delete(format!("{PAGE}/API_KEY"))
        .with_cookies_from(&bob)
        .await
        .assert_forbidden();

    let carol = sign_in(&app, "carol", "none", ASKS).await;
    app.get(PAGE).with_cookies_from(&carol).await.assert_not_found();
    set(&app, &carol, "API_KEY", "carols-own-value-1")
        .await
        .assert_not_found();
    app.delete(format!("{PAGE}/API_KEY"))
        .with_cookies_from(&carol)
        .await
        .assert_not_found();

    // Another organization's repository is not the Kitchen's, admin or not.
    app.get("/elsewhere/kitchen/secrets")
        .with_cookies_from(&alice)
        .await
        .assert_not_found();

    app.get(PAGE).await.assert_redirect_to("/");

    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].value.as_str(), VALUE);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refused_value_does_not_come_back_as_old_input(app: Application) {
    let alice = sign_in(&app, "alice", "admin", ASKS).await;

    set(&app, &alice, "GH_TOKEN", VALUE)
        .await
        .assert_invalid(&["name"])
        .assert_session_missing_input("value");
    set(&app, &alice, "lower case", VALUE)
        .await
        .assert_invalid(&["name"])
        .assert_session_missing_input("value");
    app.assert_database_count("repository_secrets", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_set_value_reaches_the_box_and_no_log_line_page_or_response(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);

    let bob = sign_in(&app, "bob", "write", ASKS).await;
    let launched = app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    launched.assert_dont_see(VALUE);
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);

    let stdin = box_stdin(&processes);
    assert!(stdin.contains(&format!("API_KEY={VALUE}\n")), "{stdin}");
    assert!(!stdin.lines().any(|line| line.starts_with("MIRROR_TOKEN=")), "{stdin}");

    let log = stored_log().await?;
    assert!(!log.contains(VALUE), "{log}");
    assert!(log.contains("secret API_KEY: set"), "{log}");
    assert!(
        log.contains("secret MIRROR_TOKEN: optional, and it has no value, so the Box goes without it"),
        "{log}"
    );
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_dont_see(VALUE);

    Ok(())
}

/// #296: a Launch needs read access only, and a repository's secrets are for those who can write
/// to it.
#[laravel::test(app = simulated_app)]
async fn a_reader_launches_a_working_box_without_the_repositorys_secrets(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);
    set(&app, &alice, "MIRROR_TOKEN", "mirror-value-0123456789")
        .await
        .assert_redirect_to(PAGE);

    let bob = sign_in(&app, "bob", "read", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);

    let stdin = box_stdin(&processes);
    assert!(stdin.lines().any(|line| line.starts_with("GH_TOKEN=")), "{stdin}");
    assert!(!stdin.contains("API_KEY="), "{stdin}");
    assert!(!stdin.contains("MIRROR_TOKEN="), "{stdin}");
    assert!(!stdin.contains(VALUE), "{stdin}");
    assert!(!stdin.contains("mirror-value-0123456789"), "{stdin}");

    let log = stored_log().await?;
    assert!(
        log.contains(
            "secrets API_KEY, MIRROR_TOKEN: not handed to the Box. That takes write access to moyn-dev/kitchen, \
             which the launcher does not have."
        ),
        "{log}"
    );
    assert!(!log.contains("secret API_KEY: set"), "{log}");
    // The Box's tools print the value all the same, from a file an earlier Launch wrote. Every
    // reader sees the job's page.
    assert!(log.contains("setup: using [redacted]"), "{log}");
    assert!(!log.contains(VALUE), "{log}");
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// #296: the launcher could write when the Box was first launched and reads now, and the value
/// was replaced since. The Box still prints the value it was given, and the log does not show it.
#[laravel::test(app = simulated_app)]
async fn a_relaunch_by_a_reader_logs_no_value_the_box_was_given_before(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let _processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);
    let bob = sign_in(&app, "bob", "write", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    app.assert_database_count("given_secrets", 1).await;

    set(&app, &alice, "API_KEY", "a-second-value-123")
        .await
        .assert_redirect_to(PAGE);
    let bob = sign_in(&app, "bob", "read", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    let jobs = Job::query().get().await?;
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.state == JobState::Done), "{jobs:?}");
    let log = stored_log().await?;
    assert_eq!(log.matches("setup: using [redacted]").count(), 2, "{log}");
    assert!(!log.contains(VALUE), "{log}");

    Ok(())
}

/// A GitHub error is never an allow. Without GitHub's answer the Kitchen does not know which
/// repository the name means, so it cannot tell whether a required secret has a value. The Launch
/// stops where a required secret without a value stops it: before the Machine.
#[laravel::test(app = live_app)]
async fn a_launch_that_github_does_not_answer_stops_when_its_file_requires_a_secret(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_answering(
        answered_once(),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
    let processes = process::fake().prevent_stray_processes();

    let job = launch(&app).await?;

    processes.assert_nothing_ran();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            "GitHub did not answer, so the Kitchen could not check the required secret GIT_MOYN_TOKEN of \
             moyn-dev/kitchen. Launch again in a moment. Nothing was created or changed."
        )
    );
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// The same with a value stored: the Kitchen cannot tell that it is this repository's.
#[laravel::test(app = live_app)]
async fn a_launch_that_github_does_not_answer_hands_over_no_required_secret_and_stops(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_answering(
        answered_once(),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
    let processes = process::fake().prevent_stray_processes();
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/Kitchen"),
        &app::actions::launch::SecretName::parse("GIT_MOYN_TOKEN")?,
        VALUE,
        &admin,
    )
    .await?;

    let job = launch(&app).await?;

    processes.assert_nothing_ran();
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure
            .as_deref()
            .is_some_and(|failure| failure.starts_with("GitHub did not answer")),
        "{:?}",
        job.failure
    );

    Ok(())
}

const OPTIONAL_ASK: &str = r#"
[secrets.MIRROR_TOKEN]
description = "a token for the mirror"
required = false
"#;

/// A file that asks only for optional secrets launches without them when GitHub does not answer.
#[laravel::test(app = live_app)]
async fn a_launch_that_github_does_not_answer_goes_on_without_its_optional_secrets(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_answering(answered_once(), OPTIONAL_ASK);
    let machines = Machines::default();
    let processes = sc(&machines);
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/Kitchen"),
        &app::actions::launch::SecretName::parse("MIRROR_TOKEN")?,
        VALUE,
        &admin,
    )
    .await?;

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let stdin = box_stdin(&processes);
    assert!(stdin.lines().any(|line| line.starts_with("GH_TOKEN=")), "{stdin}");
    assert!(!stdin.contains("MIRROR_TOKEN="), "{stdin}");
    assert!(!stdin.contains(VALUE), "{stdin}");
    let log = stored_log().await?;
    assert!(
        log.contains(
            "secret MIRROR_TOKEN: not handed to the Box. GitHub did not say whether the launcher can write to \
             moyn-dev/kitchen."
        ),
        "{log}"
    );

    Ok(())
}

/// #325: a secret belongs to the repository GitHub numbers, not to the name it has.
#[laravel::test(app = simulated_app)]
async fn a_renamed_repository_keeps_its_secrets(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc_of(&machines, "bob-galley-7");
    let alice = sign_in_to(&app, "alice", "admin", "moyn-dev/kitchen", 41).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);

    let bob = sign_in_to(&app, "bob", "write", "moyn-dev/galley", 41).await;
    app.post("/moyn-dev/galley/issues/7").with_cookies_from(&bob).await;

    let job = the_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let stdin = box_stdin(&processes);
    assert!(stdin.contains(&format!("API_KEY={VALUE}\n")), "{stdin}");

    let alice = sign_in_to(&app, "alice", "admin", "moyn-dev/galley", 41).await;
    app.get("/moyn-dev/galley/secrets")
        .with_cookies_from(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("repository.label", "moyn-dev/galley")
        .equals("asked.0.name", "API_KEY")
        .equals("asked.0.value.set_by", "alice")
        .etc();
    app.assert_database_has(
        "repository_secrets",
        json!({ "repository_id": 41, "owner": "moyn-dev", "repo": "galley", "name": "API_KEY" }),
    )
    .await;

    Ok(())
}

/// #325: a repository that takes a deleted repository's name is another repository.
#[laravel::test(app = simulated_app)]
async fn a_new_repository_under_an_old_name_gets_none_of_the_old_values(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let alice = sign_in_to(&app, "alice", "admin", "moyn-dev/kitchen", 41).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);
    set(&app, &alice, "LEFT_OVER", "a-value-nobody-asks-for")
        .await
        .assert_redirect_to(PAGE);

    let carol = sign_in_to(&app, "carol", "admin", "moyn-dev/kitchen", 42).await;
    let page = app.get(PAGE).with_cookies_from(&carol).await;
    page.assert_ok()
        .assert_inertia()
        .equals("asked.0.name", "API_KEY")
        .equals("asked.0.value", Value::Null)
        .equals("others", json!([]))
        .etc();

    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&carol).await;

    processes.assert_nothing_ran();
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure.as_deref().is_some_and(
            |failure| failure.starts_with("moyn-dev/kitchen needs the secret API_KEY, which has no value.")
        ),
        "{:?}",
        job.failure
    );

    // The first repository's values stay until an admin of it removes them.
    let carol = sign_in_to(&app, "carol", "admin", "moyn-dev/kitchen", 42).await;
    app.delete(format!("{PAGE}/API_KEY"))
        .with_cookies_from(&carol)
        .await
        .assert_session_has("status", "API_KEY had no value.");
    app.assert_database_count("repository_secrets", 2).await;

    Ok(())
}

/// A row as the Kitchen wrote it before it stored GitHub's id.
async fn row_without_an_id(repo: &str, name: &str, value: &str) -> laravel::Result<RepositorySecret> {
    let admin = User::factory().create().await?;

    create!(RepositorySecret {
        repository_id: None::<u64>,
        owner: "moyn-dev",
        repo: repo,
        name: name,
        value: value,
        set_by: admin.id,
        set_at: laravel::now(),
    })
    .await
}

async fn owners() -> laravel::Result<Vec<(String, Option<u64>, String)>> {
    let rows = RepositorySecret::query()
        .order_by(RepositorySecret::id.asc())
        .get()
        .await?;

    Ok(rows
        .into_iter()
        .map(|row| (row.name, row.repository_id, row.repo))
        .collect())
}

/// #338: repository A set values before the Kitchen stored ids and was renamed away, and an older
/// repository B was renamed into its name. B existed when the values were set, so its age does not
/// tell it from A. No request gives a row an id: B's page shows none of A's values, B's Launch
/// gets none, and the rows stay as they were for `kitchen secrets:backfill`.
#[laravel::test(app = simulated_app)]
async fn an_older_repository_renamed_into_a_vacated_name_gets_no_row_from_before_the_id(
    app: Application,
) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    row_without_an_id("kitchen", "API_KEY", VALUE).await?;
    row_without_an_id("kitchen", "LEFT_OVER", "a-value-nobody-asks-for").await?;
    let untouched = || {
        [
            ("API_KEY".to_owned(), None, "kitchen".to_owned()),
            ("LEFT_OVER".to_owned(), None, "kitchen".to_owned()),
        ]
    };

    let bob = sign_in_to_one_created(&app, "bob", "moyn-dev/kitchen", 42, "2019-01-01T00:00:00Z").await;
    app.get(PAGE)
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("asked.0.name", "API_KEY")
        .equals("asked.0.value", Value::Null)
        .equals("others", json!([]))
        .etc();
    assert_eq!(owners().await?, untouched());

    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    processes.assert_nothing_ran();
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure.as_deref().is_some_and(
            |failure| failure.starts_with("moyn-dev/kitchen needs the secret API_KEY, which has no value.")
        ),
        "{:?}",
        job.failure
    );
    assert_eq!(owners().await?, untouched());

    Ok(())
}

/// The Kitchen's database, for comparing it before and after: every column of every secret.
async fn every_row() -> laravel::Result<Vec<String>> {
    let rows = RepositorySecret::query()
        .order_by(RepositorySecret::id.asc())
        .get()
        .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            format!(
                "{} {:?} {:?} {:?} {}/{} {} {} {}",
                row.id,
                row.repository_id,
                row.newer_repository_id,
                row.orphaned_at,
                row.owner,
                row.repo,
                row.name,
                row.value.as_str(),
                row.set_at
            )
        })
        .collect())
}

/// A row without an id whose value was set at `set_at`.
async fn row_from(repo: &str, name: &str, value: &str, set_at: &str) -> laravel::Result<RepositorySecret> {
    let admin = User::factory().create().await?;

    create!(RepositorySecret {
        repository_id: None::<u64>,
        owner: "moyn-dev",
        repo: repo,
        name: name,
        value: value,
        set_by: admin.id,
        set_at: set_at.parse::<laravel::time::Timestamp>()?,
    })
    .await
}

/// Signs `login` in as an admin of the repository that has this name and id now and that GitHub
/// says was created at `created`.
async fn sign_in_to_one_created(
    app: &Application,
    login: &str,
    repository: &str,
    id: u64,
    created: &str,
) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN.to_owned()),
            ("login", login.to_owned()),
            ("issues", format!("{repository}#7")),
            ("kitchen_setup", ASKS.to_owned()),
            ("admin", repository.to_owned()),
            ("ids", format!("{repository}={id}")),
            ("created", format!("{repository}={created}")),
        ])
        .await
}

/// What GitHub answers the Kitchen's App about a repository.
fn a_repository(id: u64, full_name: &str, created_at: &str) -> client::FakeHandler {
    json!({ "id": id, "full_name": full_name, "created_at": created_at }).into()
}

/// The token GitHub gives the App's installation to ask about repositories with.
fn the_apps_token() -> client::FakeResponse {
    client::response().status(201).json(json!({
        "token": BOX_TOKEN,
        "expires_at": "2099-01-01T00:00:00Z",
        "permissions": { "metadata": "read" },
        "repository_selection": "all",
    }))
}

/// GitHub for `kitchen secrets:backfill`: it gives the App a token, and has an answer about each
/// of `names` in moyn-dev. A question about any other name fails.
fn github_knowing(names: impl IntoIterator<Item = (&'static str, client::FakeHandler)>) -> client::HttpFake {
    names
        .into_iter()
        .fold(
            client::fake().with(MINT_PATH, the_apps_token()),
            |github, (name, answer)| github.with(&format!("api.github.com/repos/moyn-dev/{name}"), answer),
        )
        .prevent_stray_requests()
}

const NOTHING_WAITS: &str = "No repository secret waits for its repository's id.";

/// #338: the backfill gives a row from before the id to the repository GitHub has under its name,
/// and a Launch of that repository then hands the value over.
#[laravel::test(app = live_app)]
async fn the_backfill_gives_a_row_its_repositorys_id_and_a_launch_hands_the_value_over(
    app: Application,
) -> laravel::Result<()> {
    let id = app::testing::repository("moyn-dev/kitchen").id();
    installed(granted()).await?;
    row_from("kitchen", "GIT_MOYN_TOKEN", VALUE, "2026-06-01T10:00:00Z").await?;
    let _http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", the_repository())
        .with(MINT_PATH, move |request: &client::Request| {
            let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
            if body.get("repository_ids").is_some() {
                minted_as(BOX_TOKEN, box_write(), id, "moyn-dev/kitchen")
            } else {
                the_apps_token()
            }
        })
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            client::response().body(fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml")),
        )
        .prevent_stray_requests();
    let machines = Machines::default();
    let processes = sc(&machines);

    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains(&format!(
            "moyn-dev/kitchen: 1 secret is now with moyn-dev/kitchen, GitHub's repository {id}."
        ))
        .assert_output_missing(VALUE);
    assert_eq!(
        owners().await?,
        [("GIT_MOYN_TOKEN".to_owned(), Some(id), "kitchen".to_owned())]
    );

    let job = launch(&app).await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(box_stdin(&processes).contains(&format!("GIT_MOYN_TOKEN={VALUE}\n")));

    Ok(())
}

/// #338: a repository that was renamed before the Kitchen stored ids has its rows under the old
/// name. GitHub follows the old name to the repository, so the backfill gives it the rows, under
/// the name it has now.
#[laravel::test(app = live_app)]
async fn a_row_under_a_name_its_repository_had_before_goes_to_that_repository(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    let _http = github_knowing([("kitchen", a_repository(41, "moyn-dev/Galley", "2020-01-01T00:00:00Z"))]);

    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: 1 secret is now with moyn-dev/Galley, GitHub's repository 41.");

    assert_eq!(owners().await?, [("API_KEY".to_owned(), Some(41), "galley".to_owned())]);
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_missing("API_KEY");

    Ok(())
}

/// A repository that was renamed twice before the Kitchen stored ids has a value under each old
/// name, and GitHub follows both names to it. The value that was set last stays.
async fn the_newer_of_two_values_stays(app: &Application, newer_under: &str) -> laravel::Result<()> {
    installed(granted()).await?;
    let older_under = if newer_under == "kitchen" { "galley" } else { "kitchen" };
    row_from(older_under, "API_KEY", "the-value-set-first", "2026-06-01T10:00:00Z").await?;
    row_from(newer_under, "API_KEY", VALUE, "2026-07-01T10:00:00Z").await?;
    let pantry = || a_repository(41, "moyn-dev/pantry", "2020-01-01T00:00:00Z");
    let _http = github_knowing([("kitchen", pantry()), ("galley", pantry())]);

    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains(&format!(
            "moyn-dev/{newer_under}: 1 secret is now with moyn-dev/pantry, GitHub's repository 41."
        ));

    let secrets = RepositorySecret::query().get().await?;
    let values: Vec<&str> = secrets.iter().map(|secret| secret.value.as_str()).collect();
    assert_eq!(values, [VALUE]);
    assert_eq!(owners().await?, [("API_KEY".to_owned(), Some(41), "pantry".to_owned())]);

    Ok(())
}

/// #338: the backfill asks about `galley` first, which has the older value, and then finds the
/// newer one under `kitchen`.
#[laravel::test(app = live_app)]
async fn of_two_values_from_before_the_id_the_newer_one_stays_when_it_is_found_last(
    app: Application,
) -> laravel::Result<()> {
    the_newer_of_two_values_stays(&app, "kitchen").await
}

/// #338: and the other way round.
#[laravel::test(app = live_app)]
async fn of_two_values_from_before_the_id_the_newer_one_stays_when_it_is_found_first(
    app: Application,
) -> laravel::Result<()> {
    the_newer_of_two_values_stays(&app, "galley").await
}

/// A repository whose admin set a secret after the Kitchen stored ids holds that value by id. A
/// row of the same secret from before is the older one, and goes.
#[laravel::test(app = live_app)]
async fn a_row_without_an_id_does_not_outlive_the_value_its_repository_set_since(
    app: Application,
) -> laravel::Result<()> {
    installed(granted()).await?;
    let kitchen = app::testing::repository("moyn-dev/kitchen");
    row_from("kitchen", "API_KEY", "the-value-from-before", "2026-06-01T10:00:00Z").await?;
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &kitchen,
        &app::actions::launch::SecretName::parse("API_KEY")?,
        VALUE,
        &admin,
    )
    .await?;
    let _http = github_knowing([("kitchen", the_repository().into())]);

    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains(
            "moyn-dev/kitchen: 1 secret was removed, because moyn-dev/kitchen holds a later value of it.",
        );

    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].value.as_str(), VALUE);
    assert_eq!(
        owners().await?,
        [("API_KEY".to_owned(), Some(kitchen.id()), "kitchen".to_owned())]
    );

    Ok(())
}

/// #325: a repository that took a deleted repository's name did not exist when the value was
/// set, so the row is not its own. It is a leftover from then on, and no later run asks GitHub
/// about it again.
#[laravel::test(app = live_app)]
async fn a_row_set_before_the_repository_was_created_is_left_over(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    row_from(
        "kitchen",
        "LEFT_OVER",
        "a-value-nobody-asks-for",
        "2026-06-01T10:00:00Z",
    )
    .await?;
    let left_over = || {
        [
            ("API_KEY".to_owned(), None, "kitchen".to_owned()),
            ("LEFT_OVER".to_owned(), None, "kitchen".to_owned()),
        ]
    };

    {
        let _http = github_knowing([("kitchen", a_repository(42, "moyn-dev/kitchen", "2026-09-01T00:00:00Z"))]);
        app.command("secrets:backfill")
            .await
            .assert_successful()
            .assert_output_contains(
                "moyn-dev/kitchen: 2 secrets are left over. moyn-dev/kitchen, GitHub's repository 42, was created \
                 after they were set. See `kitchen secrets:leftovers`.",
            );
    }
    assert_eq!(owners().await?, left_over());
    app.assert_database_has(
        "repository_secrets",
        json!({ "name": "API_KEY", "newer_repository_id": 42 }),
    )
    .await;

    // The repository that had the name then has it again. Nobody asks GitHub, so it gets nothing.
    let _http = github_knowing([]);
    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains(NOTHING_WAITS);
    assert_eq!(owners().await?, left_over());

    Ok(())
}

/// The other side of the guard: a value set at the moment the repository was created, or later,
/// is the repository's, and one set a second before is not.
#[laravel::test(app = live_app)]
async fn a_row_set_when_the_repository_existed_is_adopted(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-09-01T00:00:00Z").await?;
    row_from(
        "kitchen",
        "MIRROR_TOKEN",
        "mirror-value-0123456789",
        "2026-09-01T00:00:00.5Z",
    )
    .await?;
    row_from("kitchen", "TOO_EARLY", "a-value-from-before", "2026-08-31T23:59:59Z").await?;
    let _http = github_knowing([("kitchen", a_repository(42, "moyn-dev/kitchen", "2026-09-01T00:00:00Z"))]);

    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: 2 secrets are now with moyn-dev/kitchen, GitHub's repository 42.")
        .assert_output_contains("moyn-dev/kitchen: 1 secret is left over.");

    assert_eq!(
        owners().await?,
        [
            ("API_KEY".to_owned(), Some(42), "kitchen".to_owned()),
            ("MIRROR_TOKEN".to_owned(), Some(42), "kitchen".to_owned()),
            ("TOO_EARLY".to_owned(), None, "kitchen".to_owned()),
        ]
    );

    Ok(())
}

/// #338: GitHub has no repository under a row's name: it was deleted, or moved out of the
/// organization. The row is a leftover from then on. An older repository that is renamed into the
/// name later gets nothing, because no later run asks about the name again.
#[laravel::test(app = live_app)]
async fn a_row_whose_name_has_no_repository_is_left_over_for_good(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;

    {
        let _http = github_knowing([("kitchen", 404.into())]);
        app.command("secrets:backfill")
            .await
            .assert_successful()
            .assert_output_contains(
                "moyn-dev/kitchen: 1 secret is left over. GitHub has no repository of that name. See `kitchen \
                 secrets:leftovers`.",
            );
    }
    assert_eq!(owners().await?, [("API_KEY".to_owned(), None, "kitchen".to_owned())]);

    {
        let _http = github_knowing([("kitchen", a_repository(42, "moyn-dev/kitchen", "2019-01-01T00:00:00Z"))]);
        app.command("secrets:backfill")
            .await
            .assert_successful()
            .assert_output_contains(NOTHING_WAITS);
    }
    assert_eq!(owners().await?, [("API_KEY".to_owned(), None, "kitchen".to_owned())]);

    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen API_KEY, set 2026-06-01T10:00:00Z by ")
        .assert_output_contains("GitHub had no repository of that name on ")
        .assert_output_missing(VALUE);
    app.command("secrets:remove-leftovers moyn-dev/kitchen --yes")
        .await
        .assert_successful()
        .assert_output_contains("Removed 1");
    app.assert_database_count("repository_secrets", 0).await;

    Ok(())
}

/// #338: a second run changes nothing, and asks GitHub nothing: every row got its answer.
#[laravel::test(app = live_app)]
async fn the_backfill_run_twice_changes_nothing_the_second_time(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    row_from(
        "kitchen",
        "MIRROR_TOKEN",
        "mirror-value-0123456789",
        "2026-06-02T10:00:00Z",
    )
    .await?;
    row_from("galley", "API_KEY", "the-value-set-first", "2026-05-01T10:00:00Z").await?;
    row_from(
        "reused",
        "API_KEY",
        "an-earlier-repositorys-value",
        "2026-06-01T10:00:00Z",
    )
    .await?;
    row_from(
        "deleted",
        "API_KEY",
        "a-deleted-repositorys-value",
        "2026-06-01T10:00:00Z",
    )
    .await?;

    {
        let kitchen = || a_repository(41, "moyn-dev/kitchen", "2020-01-01T00:00:00Z");
        let _http = github_knowing([
            ("kitchen", kitchen()),
            ("galley", kitchen()),
            ("reused", a_repository(42, "moyn-dev/reused", "2026-09-01T00:00:00Z")),
            ("deleted", 404.into()),
        ]);
        app.command("secrets:backfill").await.assert_successful();
    }
    assert_eq!(
        owners().await?,
        [
            ("API_KEY".to_owned(), Some(41), "kitchen".to_owned()),
            ("MIRROR_TOKEN".to_owned(), Some(41), "kitchen".to_owned()),
            ("API_KEY".to_owned(), None, "reused".to_owned()),
            ("API_KEY".to_owned(), None, "deleted".to_owned()),
        ]
    );
    let after_the_first = every_row().await?;

    let _http = github_knowing([]);
    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains(NOTHING_WAITS);
    assert_eq!(every_row().await?, after_the_first);

    Ok(())
}

/// A row waits when GitHub could not be asked about its name, and only then: the next run asks
/// again. Here the Kitchen has no App yet, then GitHub fails, then it answers.
#[laravel::test(app = live_app)]
async fn a_row_waits_while_github_cannot_be_asked_and_the_next_run_asks_again(app: Application) -> laravel::Result<()> {
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    let waiting = || [("API_KEY".to_owned(), None, "kitchen".to_owned())];
    let before = every_row().await?;

    {
        let _http = client::fake().prevent_stray_requests();
        app.command("secrets:backfill")
            .await
            .assert_successful()
            .assert_output_contains(
                "moyn-dev/kitchen: 1 secret waits. The Kitchen has no GitHub App that is installed on the owner and \
                 gives it a token. Run `kitchen secrets:backfill` again when that has changed.",
            );
    }
    assert_eq!(every_row().await?, before);

    installed(granted()).await?;
    {
        let _http = github_knowing([("kitchen", 502.into())]);
        app.command("secrets:backfill")
            .await
            .assert_successful()
            .assert_output_contains(
                "moyn-dev/kitchen: 1 secret waits. GitHub did not say which repository has the name",
            );
    }
    assert_eq!(every_row().await?, before);
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen API_KEY")
        .assert_output_contains("It waits for `kitchen secrets:backfill`.");
    app.command("secrets:remove-leftovers moyn-dev/kitchen --yes")
        .await
        .assert_successful()
        .assert_output_contains("Removed 0");
    assert_eq!(owners().await?, waiting());

    let _http = github_knowing([("kitchen", a_repository(41, "moyn-dev/kitchen", "2020-01-01T00:00:00Z"))]);
    app.command("secrets:backfill").await.assert_successful();
    assert_eq!(
        owners().await?,
        [("API_KEY".to_owned(), Some(41), "kitchen".to_owned())]
    );

    Ok(())
}

/// An installation on selected repositories does not see the others, so GitHub's `404` to it does
/// not say that the name has no repository. The row waits.
#[laravel::test(app = live_app)]
async fn a_row_waits_when_the_app_is_installed_on_selected_repositories_and_sees_none_of_its_name(
    app: Application,
) -> laravel::Result<()> {
    let mut installation = installed(granted()).await?;
    update!(installation {
        repository_selection: RepositorySelection::Selected,
        repositories: Some(RepositoryNames(vec!["moyn-dev/other".to_owned()])),
    })
    .await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    let before = every_row().await?;
    let _http = github_knowing([("kitchen", 404.into())]);

    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains(
            "moyn-dev/kitchen: 1 secret waits. The Kitchen's GitHub App is installed on selected repositories and \
             sees none of this name.",
        );
    assert_eq!(every_row().await?, before);

    Ok(())
}

/// Simulated GitHub has no App to ask, so the backfill changes nothing there.
#[laravel::test(app = simulated_app)]
async fn the_backfill_changes_nothing_under_simulated_github(app: Application) -> laravel::Result<()> {
    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains(NOTHING_WAITS);

    row_without_an_id("kitchen", "API_KEY", VALUE).await?;
    let before = every_row().await?;
    app.command("secrets:backfill")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: 1 secret waits. GitHub is simulated here");
    assert_eq!(every_row().await?, before);

    Ok(())
}

/// A row no repository has is not on any page. An operator lists the rows on the Kitchen's
/// Machine, and removes the ones the backfill gave to nobody. A row that waits for the backfill
/// may be somebody's, and stays.
#[laravel::test(app = live_app)]
async fn an_operator_lists_and_removes_the_rows_of_an_earlier_repository(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    row_from(
        "elsewhere",
        "API_KEY",
        "another-repositorys-value",
        "2026-06-01T10:00:00Z",
    )
    .await?;
    let _http = github_knowing([
        ("kitchen", a_repository(42, "moyn-dev/kitchen", "2026-09-01T00:00:00Z")),
        ("elsewhere", 502.into()),
    ]);
    app.command("secrets:backfill").await.assert_successful();

    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen API_KEY, set 2026-06-01T10:00:00Z by ")
        .assert_output_contains("The repository of that name on GitHub, id 42, is newer.")
        .assert_output_contains("moyn-dev/elsewhere API_KEY")
        .assert_output_missing(VALUE)
        .assert_output_missing("another-repositorys-value");
    app.command("secrets:remove-leftovers moyn-dev/elsewhere --yes")
        .await
        .assert_successful()
        .assert_output_contains("Removed 0");
    app.assert_database_count("repository_secrets", 2).await;

    // #338: the command deletes values for good, so it does nothing until it is told `--yes`.
    app.command("secrets:remove-leftovers moyn-dev/Kitchen")
        .await
        .assert_failed()
        .assert_error_output_contains("refusing to remove the leftover secrets under moyn-dev/Kitchen without --yes")
        .assert_output_missing("Removed");
    app.assert_database_count("repository_secrets", 2).await;

    app.command("secrets:remove-leftovers moyn-dev/Kitchen --yes")
        .await
        .assert_successful()
        .assert_output_contains("Removed 1");
    assert_eq!(owners().await?, [("API_KEY".to_owned(), None, "elsewhere".to_owned())]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_required_secret_without_a_value_stops_the_launch_before_sandcastle(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let bob = sign_in(&app, "bob", "read", ASKS).await;

    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    processes.assert_nothing_ran();
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            "moyn-dev/kitchen needs the secret API_KEY, which has no value. An admin of the repository sets it at \
             https://kitchen.example.dev/moyn-dev/kitchen/secrets. Nothing was created or changed."
        )
    );
    assert!(
        stored_log()
            .await?
            .contains("secret API_KEY: required, and it has no value")
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_repository_may_not_ask_for_the_kitchens_own_names(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    for name in [
        "GH_TOKEN",
        "GH_REFRESH_TOKEN",
        "PROXY_API_KEY",
        "OP_SERVICE_ACCOUNT_TOKEN",
    ] {
        let asks = format!("[secrets.{name}]\ndescription = \"mine\"\nrequired = false\n");
        let alice = sign_in(&app, "alice", "admin", &asks).await;

        app.get(PAGE)
            .with_cookies_from(&alice)
            .await
            .assert_ok()
            .assert_inertia()
            .equals("file.state", "invalid")
            .equals(
                "file.reason",
                format!("[secrets] {name} is the Kitchen's own; a repository may not ask for it"),
            )
            .equals("asked", json!([]))
            .etc();
        set(&app, &alice, name, VALUE).await.assert_invalid(&["name"]);

        app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&alice).await;
        let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.failure
                .as_deref()
                .is_some_and(|failure| failure.contains(&format!("{name} is the Kitchen's own"))),
            "{:?}",
            job.failure
        );
    }
    processes.assert_nothing_ran();
    app.assert_database_count("repository_secrets", 0).await;

    Ok(())
}

/// A Box's record and its queued launch, as `POST` on the launch page leaves them.
async fn recorded_launch() -> laravel::Result<Job> {
    let user = User::factory().create().await?;
    let target = LaunchTarget::issue("moyn-dev/kitchen".parse()?, 7);
    let name = BoxName::of("bob", &target)?;
    create!(BoxRecord {
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await?;

    create!(Job {
        kind: JobKind::Launch,
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await
}

fn github_token() -> laravel::Result<String> {
    crypt::encrypt(Token {
        access: "ghu_LauncherToken1234567890".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    })
}

/// GitHub's answer about moyn-dev/kitchen to a launcher who can write to it.
fn the_repository() -> Value {
    json!({
        "id": app::testing::repository("moyn-dev/kitchen").id(),
        "full_name": "moyn-dev/kitchen",
        "created_at": "2020-01-01T00:00:00Z",
        "permissions": { "pull": true, "push": true },
    })
}

/// GitHub answering the Launch's first question about moyn-dev/kitchen, which the Box's token
/// needs, and not the second, which the repository's secrets need.
fn answered_once() -> client::Sequence {
    client::sequence().push(the_repository()).when_empty(500)
}

/// GitHub answering the Launch's first question about moyn-dev/kitchen, and `then` to the ones
/// after it, in order.
fn answered_then(then: impl IntoIterator<Item = client::FakeHandler>) -> client::Sequence {
    then.into_iter()
        .fold(client::sequence().push(the_repository()), client::Sequence::push)
}

/// A Launch of moyn-dev/kitchen, whose file requires `GIT_MOYN_TOKEN`, which has a value.
async fn launch_with_its_required_secret(app: &Application) -> laravel::Result<Job> {
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/Kitchen"),
        &app::actions::launch::SecretName::parse("GIT_MOYN_TOKEN")?,
        VALUE,
        &admin,
    )
    .await?;

    launch(app).await
}

/// #338: one server error of GitHub's is not an outage. The Launch asks again and goes on.
#[laravel::test(app = live_app)]
async fn a_launch_asks_github_again_after_one_server_error(app: Application) -> laravel::Result<()> {
    let _http = github_answering(
        answered_then([502.into(), the_repository().into()]),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
    let machines = Machines::default();
    let processes = sc(&machines);

    let job = launch_with_its_required_secret(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(box_stdin(&processes).contains(&format!("GIT_MOYN_TOKEN={VALUE}\n")));

    Ok(())
}

/// #338: a used-up rate limit is no outage. The Launch stops with GitHub's own words and the time
/// GitHub takes requests again, and does not say that GitHub did not answer.
#[laravel::test(app = live_app)]
async fn a_launch_that_runs_into_githubs_rate_limit_says_so_and_when_it_ends(app: Application) -> laravel::Result<()> {
    let rate_limited = client::response()
        .status(403)
        .header("x-ratelimit-remaining", "0")
        .header("x-ratelimit-reset", "1796647200")
        .json(json!({ "message": "API rate limit exceeded for user ID 6161." }));
    let _http = github_answering(
        answered_then([rate_limited.into()]),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
    let processes = process::fake().prevent_stray_processes();

    let job = launch_with_its_required_secret(&app).await?;

    processes.assert_nothing_ran();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            "GitHub's rate limit is used up, so the Kitchen could not check the required secret GIT_MOYN_TOKEN of \
             moyn-dev/kitchen. GitHub says: API rate limit exceeded for user ID 6161. Launch again after \
             2026-12-07T12:40:00Z. Nothing was created or changed."
        )
    );

    Ok(())
}

/// #338: a token GitHub no longer takes is no outage either. Launching again renews it, and the
/// failure says so.
#[laravel::test(app = live_app)]
async fn a_launch_whose_token_github_no_longer_takes_asks_to_launch_again_for_a_new_one(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_answering(
        answered_then([client::response()
            .status(401)
            .json(json!({ "message": "Bad credentials" }))
            .into()]),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
    let processes = process::fake().prevent_stray_processes();

    let job = launch_with_its_required_secret(&app).await?;

    processes.assert_nothing_ran();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            "GitHub no longer takes the launcher's token, so the Kitchen could not check the required secret \
             GIT_MOYN_TOKEN of moyn-dev/kitchen. Launch again: the Kitchen gets a new token from GitHub first. \
             Nothing was created or changed."
        )
    );

    Ok(())
}

/// GitHub for a launcher who can push to `moyn-dev/kitchen`.
fn github_with(kitchen_setup: &str) -> client::HttpFake {
    github_answering(the_repository(), kitchen_setup)
}

/// GitHub, with `repository` as its answer about `moyn-dev/kitchen`. A Launch asks that twice:
/// for the Box's token, then for the repository's secrets.
fn github_answering(repository: impl Into<client::FakeHandler>, kitchen_setup: &str) -> client::HttpFake {
    client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", repository)
        .with(
            MINT_PATH,
            minted_as(
                BOX_TOKEN,
                box_write(),
                app::testing::repository("moyn-dev/kitchen").id(),
                "moyn-dev/kitchen",
            ),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            client::response().body(kitchen_setup.to_owned()),
        )
        .prevent_stray_requests()
}

async fn launch(app: &Application) -> laravel::Result<Job> {
    installed(granted()).await?;
    let job = recorded_launch().await?;
    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
    })
    .await
    .assert_succeeded();

    Job::find_or_fail(job.id).await
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/{name}", env!("CARGO_MANIFEST_DIR"))).expect("the fixture")
}

#[laravel::test(app = live_app)]
async fn this_repositorys_own_kitchen_setup_toml_launches_unchanged(app: Application) -> laravel::Result<()> {
    let _http = github_with(&fixture("../kitchen-setup.toml"));
    let machines = Machines::default();
    let processes = sc(&machines);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert_eq!(ran(&processes, "sc create "), 1);
    assert_eq!(
        ran(
            &processes,
            &format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --nesting --kvm --vsock")
        ),
        1
    );
    let log = stored_log().await?;
    for name in [
        "TAILSCALE_AUTH_KEY",
        "SANDCASTLE_E2E_CLOUDFLARE_TOKEN",
        "SANDCASTLE_E2E_PUBLIC_DNS_ZONE",
    ] {
        assert!(
            log.contains(&format!(
                "secret {name}: optional, and it has no value, so the Box goes without it"
            )),
            "{log}"
        );
    }

    Ok(())
}

#[laravel::test(app = live_app)]
async fn kitchen_setups_demo_launches_once_its_secret_has_a_value(app: Application) -> laravel::Result<()> {
    let _http = github_with(&fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"));
    let machines = Machines::default();
    let processes = sc(&machines);
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/Kitchen"),
        &app::actions::launch::SecretName::parse("GIT_MOYN_TOKEN")?,
        VALUE,
        &admin,
    )
    .await?;

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(box_stdin(&processes).contains(&format!("GIT_MOYN_TOKEN={VALUE}\n")));
    assert!(!stored_log().await?.contains(VALUE));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_kitchen_setup_toml_with_keys_that_are_gone_is_refused_with_the_hint(
    app: Application,
) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    for (file, hint) in [
        (
            "[setup]\nrun = \"scripts/setup.sh\"\n",
            "[setup] run is gone: the box runs the repo's mise task setup after mise install, so name the script there",
        ),
        (
            "[env]\nfile = \".env.e2e\"\n",
            "[env] is gone: the box keeps the secrets in ~/.kitchen-setup/env, outside the clone; read them from there",
        ),
        (
            "[network]\n",
            "kitchen-setup.toml has network; it knows only features, setup, secrets",
        ),
    ] {
        let _http = github_with(file);
        let job = launch(&app).await?;

        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.failure.as_deref().is_some_and(|failure| failure.contains(hint)),
            "{:?}",
            job.failure
        );
        Job::query().delete().await?;
        BoxRecord::query().delete().await?;
    }
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_value_is_kept_as_typed_and_must_be_one_the_log_can_hide(app: Application) -> laravel::Result<()> {
    let long_name = "A_VERY_LONG_NAME_THAT_IS_LONGER_THAN_SIXTY_FOUR_CHARACTERS_FOR_SURE_1234";
    let alice = sign_in(&app, "alice", "admin", ASKS).await;

    // The job log leaves lines under 8 characters alone, so such a value could show there.
    for short in ["hunter2", "a-long-first-line\nshort\n"] {
        set(&app, &alice, "API_KEY", short)
            .await
            .assert_invalid(&["value"])
            .assert_session_missing_input("value");
    }
    app.assert_database_count("repository_secrets", 0).await;

    let typed = "  padded-value-1234\nsecond-line-5678\n";
    set(&app, &alice, "API_KEY", typed).await.assert_redirect_to(PAGE);
    set(&app, &alice, long_name, VALUE).await.assert_redirect_to(PAGE);
    let api_key = RepositorySecret::query()
        .filter(RepositorySecret::name.eq("API_KEY"))
        .first()
        .await?
        .expect("API_KEY is set");
    assert_eq!(api_key.value.as_str(), typed);
    app.assert_database_has("repository_secrets", json!({ "name": long_name }))
        .await;

    Ok(())
}
