mod support;

use std::sync::{Arc, Mutex};

use app::actions::launch::{LaunchTarget, box_name};
use app::jobs::LaunchBox;
use app::models::{BoxRecord, Job, JobKind, JobLine, JobState, RepositorySecret, RepositorySelection, User};
use laravel::auth::social::Token;
use laravel::crypt;
use laravel::http::client;
use laravel::model::create;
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

/// #337: `APP_KEY` changed without `APP_PREVIOUS_KEYS`, and one of the values the Box was given
/// before cannot be read. The Kitchen cannot hide that value, so the Launch stops before
/// Sandcastle is asked: no Box runs, so nothing a Box prints reaches the log.
#[laravel::test(app = simulated_app)]
async fn a_relaunch_stops_when_a_value_the_box_was_given_cannot_be_read(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);
    let bob = sign_in(&app, "bob", "write", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    set(&app, &alice, "API_KEY", "a-second-value-123")
        .await
        .assert_redirect_to(PAGE);
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box's record");
    app::actions::given_secrets::remember(
        BOX,
        record.created_at,
        app::models::GivenFrom::Stored,
        &["given-under-the-old-key".to_owned()],
    )
    .await?;
    app.assert_database_count("given_secrets", 2).await;
    laravel::db::query!("UPDATE given_secrets SET value = 'written with another key' WHERE id = 2")
        .update()
        .await?;
    let asked_before = processes.ran().len();

    let bob = sign_in(&app, "bob", "read", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    let jobs = Job::query().order_by(Job::id.asc()).get().await?;
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[1].state, JobState::Failed, "{:?}", jobs[1]);
    assert_eq!(
        jobs[1].failure.as_deref(),
        Some(
            "The Kitchen cannot decrypt a value this launch needs: one the launch log must hide for this Box or its \
             repository, or a secret of the Kitchen's GitHub App. That is what a changed APP_KEY leaves behind: an \
             operator must put the key the value was written with into APP_PREVIOUS_KEYS. No Machine was created or \
             changed."
        )
    );
    assert_eq!(processes.ran().len(), asked_before, "Sandcastle was asked");

    Ok(())
}

/// #337: the same for a stored value of the repository, which the log must hide as well. The
/// Launch stops once, with the same sentence, and is not tried again.
#[laravel::test(app = simulated_app)]
async fn a_launch_stops_when_a_stored_value_cannot_be_read(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);
    laravel::db::query!("UPDATE repository_secrets SET value = 'written with another key'")
        .update()
        .await?;

    let bob = sign_in(&app, "bob", "write", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    let job = the_job().await?;
    assert_eq!(job.state, JobState::Failed, "{job:?}");
    let failure = job.failure.unwrap_or_default();
    assert!(failure.contains("APP_PREVIOUS_KEYS"), "{failure}");
    processes.assert_nothing_ran();
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// #337: what a Launch is about to hand over is not kept beside rows that cannot be read, so the
/// Launch never goes on without knowing what the Box holds.
#[laravel::test(app = simulated_app)]
async fn what_a_box_is_given_is_not_kept_beside_a_value_that_cannot_be_read(app: Application) -> laravel::Result<()> {
    let since: laravel::time::Timestamp = laravel::now().into();
    app::actions::given_secrets::remember(
        BOX,
        since,
        app::models::GivenFrom::Stored,
        &["given-under-the-old-key".to_owned()],
    )
    .await?;
    laravel::db::query!("UPDATE given_secrets SET value = 'written with another key'")
        .update()
        .await?;

    let kept =
        app::actions::given_secrets::remember(BOX, since, app::models::GivenFrom::Stored, &[VALUE.to_owned()]).await;

    assert!(kept.is_err(), "the unreadable row was taken for no row");
    app.assert_database_count("given_secrets", 1).await;

    Ok(())
}

/// A GitHub error is never an allow. A Launch asks GitHub once which repository the name means
/// and what the launcher may do there. Without that answer nothing is created and no value leaves
/// the Kitchen, and the queue's next attempt asks again.
#[laravel::test(app = live_app)]
async fn a_launch_that_github_does_not_answer_hands_over_nothing_and_is_tried_again(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_answering(
        client::sequence().push(500).push(the_repository()),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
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
    installed(granted()).await?;
    let job = recorded_launch().await?;
    let attempt = || LaunchBox {
        job: job.clone(),
        token: github_token().expect("a token"),
        thread: None,
        link_to_hub: None,
        update_t3: None,
    };

    app.job(attempt()).await.assert_failed();

    processes.assert_nothing_ran();
    app.assert_database_count("given_secrets", 0).await;
    assert!(Job::find_or_fail(job.id).await?.state.is_unfinished());

    app.job(attempt()).attempt(2).await.assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert!(box_stdin(&processes).contains(&format!("GIT_MOYN_TOKEN={VALUE}\n")));

    Ok(())
}

/// What GitHub answers about moyn-dev/kitchen once that name is another repository's, with this id.
fn the_repository_numbered(id: u64) -> Value {
    json!({
        "id": id,
        "full_name": "moyn-dev/kitchen",
        "created_at": "2020-01-01T00:00:00Z",
        "permissions": { "pull": true, "push": true },
    })
}

/// The repository simulated GitHub knows as moyn-dev/kitchen with this id, to store a value for.
fn kitchen_numbered(id: u64) -> app::actions::github::ResolvedRepository {
    let repository: app::actions::github::Repository = "moyn-dev/kitchen".parse().expect("owner/name");
    let admin = app::actions::github::SimulatedPerson {
        repositories: [(repository.clone(), app::actions::github::RepositoryAccess::Admin)].into(),
        repository_ids: [(repository.clone(), id)].into(),
        ..Default::default()
    };

    admin.resolve(&repository).expect("an admin sees the repository").0
}

/// #341: moyn-dev/kitchen is renamed away during a Launch and another repository takes the name.
/// The Box is for the repository GitHub named first, so it gets that one's values and none of the
/// other's, whatever GitHub would say when asked again.
#[laravel::test(app = live_app)]
async fn a_box_gets_the_secrets_of_the_repository_its_token_is_for_and_of_no_other(
    app: Application,
) -> laravel::Result<()> {
    const REPLACEMENT: u64 = 9_999;
    const REPLACEMENTS_VALUE: &str = "sk-live-TheOtherRepositorys-9876543210";
    let _http = github_answering(
        client::sequence()
            .push(the_repository())
            .push(the_repository_numbered(REPLACEMENT)),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
    let machines = Machines::default();
    let processes = sc(&machines);
    let admin = User::factory().create().await?;
    let name = app::actions::launch::SecretName::parse("GIT_MOYN_TOKEN")?;
    let launched_for = app::testing::repository("moyn-dev/kitchen");
    app::actions::repository_secrets::set(&launched_for, &name, VALUE, &admin).await?;
    app::actions::repository_secrets::set(&kitchen_numbered(REPLACEMENT), &name, REPLACEMENTS_VALUE, &admin).await?;

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let stdin = box_stdin(&processes);
    assert!(!stdin.contains(REPLACEMENTS_VALUE), "{stdin}");
    assert!(stdin.contains(&format!("GIT_MOYN_TOKEN={VALUE}\n")), "{stdin}");
    let record = BoxRecord::query().first().await?.expect("the Box's record");
    assert_eq!(record.github_repository_id, Some(launched_for.id()));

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
/// gets none, and both say that a value waits, without the value and without who set it.
#[laravel::test(app = simulated_app)]
async fn an_older_repository_renamed_into_a_vacated_name_gets_no_row_from_before_the_id(
    app: Application,
) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let row = row_without_an_id("kitchen", "API_KEY", VALUE).await?;
    let set_by = User::find_or_fail(row.set_by).await?.login;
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
        .assert_dont_see(VALUE)
        .assert_dont_see(&set_by)
        .assert_inertia()
        .equals("asked.0.name", "API_KEY")
        .equals("asked.0.value", Value::Null)
        .equals("others", json!([]))
        .equals("waiting", true)
        .etc();
    assert_eq!(owners().await?, untouched());

    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    processes.assert_nothing_ran();
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.starts_with(
            "moyn-dev/kitchen needs the secret API_KEY, which has no value. A value from before the Kitchen's \
             update is kept under this repository's name and waits for an operator of the Kitchen to place it. An \
             admin of the repository sets it at "
        ),
        "{failure}"
    );
    assert!(!failure.contains(VALUE) && !failure.contains(&set_by), "{failure}");
    assert_eq!(owners().await?, untouched());

    Ok(())
}

/// A repository reads nothing about a waiting value that is none of its concern: its page when
/// the rows are under another name, and its Launch when the row under its name is of another
/// secret than the one that has no value.
#[laravel::test(app = simulated_app)]
async fn nothing_says_that_a_value_waits_when_none_does(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    row_without_an_id("galley", "API_KEY", VALUE).await?;

    let bob = sign_in(&app, "bob", "admin", ASKS).await;
    app.get(PAGE)
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("waiting", false)
        .etc();

    row_without_an_id("kitchen", "ANOTHER_SECRET", "a-value-nobody-asks-for").await?;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    processes.assert_nothing_ran();
    let failure = the_job().await?.failure.unwrap_or_default();
    assert!(
        failure.starts_with(
            "moyn-dev/kitchen needs the secret API_KEY, which has no value. An admin of the repository sets it at "
        ),
        "{failure}"
    );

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
                "{} {:?} {:?} {}/{} {} {} {}",
                row.id,
                row.repository_id,
                row.newer_repository_id,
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

/// The token GitHub gives the App's installation to ask about repositories with, and what GitHub
/// says there of which repositories the installation reaches.
fn the_apps_token_reaching(repository_selection: Value) -> client::FakeResponse {
    client::response().status(201).json(json!({
        "token": BOX_TOKEN,
        "expires_at": "2099-01-01T00:00:00Z",
        "permissions": { "metadata": "read" },
        "repository_selection": repository_selection,
    }))
}

fn the_apps_token() -> client::FakeResponse {
    the_apps_token_reaching(json!("all"))
}

/// GitHub for the App's questions: it gives the App a token, and has an answer about each of
/// `names` in moyn-dev. A question about any other name fails.
fn github_knowing(names: impl IntoIterator<Item = (&'static str, client::FakeHandler)>) -> client::HttpFake {
    names
        .into_iter()
        .fold(
            client::fake().with(MINT_PATH, the_apps_token()),
            |github, (name, answer)| github.with(&format!("api.github.com/repos/moyn-dev/{name}"), answer),
        )
        .prevent_stray_requests()
}

const NO_LEFTOVERS: &str = "No repository secret is left over from before the Kitchen stored GitHub's repository id.";

/// #338, the reviewer's probe: repository A set a value on 2026-06-01 under moyn-dev/kitchen and
/// left the name, and the older repository B, id 99 and created in 2019, has the name when the
/// Kitchen is updated. GitHub's answer for the name is B, and B existed when the value was set,
/// so nothing GitHub says tells B from A. Asking GitHub gives the row no id, and B's Launch gets
/// nothing. The listing shows an operator what GitHub answered and never the value.
#[laravel::test(app = live_app)]
async fn asking_github_gives_an_older_repository_that_has_the_name_now_no_row(app: Application) -> laravel::Result<()> {
    const B: u64 = 99;
    installed(granted()).await?;
    let row = row_from("kitchen", "GIT_MOYN_TOKEN", VALUE, "2026-06-01T10:00:00Z").await?;
    let set_by = User::find_or_fail(row.set_by).await?.login;
    let before = every_row().await?;
    let b = json!({
        "id": B,
        "full_name": "moyn-dev/kitchen",
        "created_at": "2019-01-01T00:00:00Z",
        "permissions": { "pull": true, "push": true },
    });
    let _http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", b)
        .with(MINT_PATH, |request: &client::Request| {
            let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
            if body.get("repository_ids").is_some() {
                minted_as(BOX_TOKEN, box_write(), B, "moyn-dev/kitchen")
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
    let processes = process::fake().prevent_stray_processes();

    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: candidate\n")
        .assert_output_contains("  GitHub now: repository 99, moyn-dev/kitchen, created 2019-01-01T00:00:00Z.\n")
        .assert_output_contains(&format!("  GIT_MOYN_TOKEN, set 2026-06-01T10:00:00Z by {set_by}\n"))
        .assert_output_contains("GitHub cannot say whether it had the name moyn-dev/kitchen then")
        .assert_output_contains("kitchen secrets:place-leftovers moyn-dev/kitchen --id 99 --yes")
        .assert_output_contains("kitchen secrets:remove-leftovers moyn-dev/kitchen --yes")
        .assert_output_missing(VALUE);

    assert_eq!(every_row().await?, before, "asking GitHub must give the row to nobody");
    assert!(
        app::actions::repository_secrets::stored(&kitchen_numbered(B))
            .await?
            .is_empty()
    );
    let job = launch(&app).await?;
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure.as_deref().is_some_and(
            |failure| failure.starts_with("moyn-dev/kitchen needs the secret GIT_MOYN_TOKEN, which has no value.")
        ),
        "{:?}",
        job.failure
    );
    processes.assert_nothing_ran();
    assert_eq!(every_row().await?, before);

    Ok(())
}

/// #338: an operator who knows that the repository is the one the values were set for places
/// them, naming the id the listing printed. A Launch of that repository then hands the value
/// over, and a second placing finds nothing to do.
#[laravel::test(app = live_app)]
async fn an_operator_places_a_row_with_its_repository_and_a_launch_hands_the_value_over(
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
    let before = every_row().await?;

    app.command(&format!("secrets:place-leftovers moyn-dev/kitchen --id {id}"))
        .await
        .assert_failed()
        .assert_error_output_contains("refusing to place the leftover secrets under moyn-dev/kitchen without --yes");
    assert_eq!(every_row().await?, before);

    let place = format!("secrets:place-leftovers moyn-dev/Kitchen --id {id} --yes");
    app.command(&place)
        .await
        .assert_successful()
        .assert_output_contains(&format!(
            "moyn-dev/Kitchen: 1 secret is now with moyn-dev/kitchen, GitHub's repository {id}."
        ))
        .assert_output_missing(VALUE);
    assert_eq!(
        owners().await?,
        [("GIT_MOYN_TOKEN".to_owned(), Some(id), "kitchen".to_owned())]
    );
    let placed = every_row().await?;

    app.command(&place)
        .await
        .assert_successful()
        .assert_output_contains("No secret is left over under moyn-dev/Kitchen.");
    assert_eq!(every_row().await?, placed);
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains(NO_LEFTOVERS);

    let job = launch(&app).await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(box_stdin(&processes).contains(&format!("GIT_MOYN_TOKEN={VALUE}\n")));

    Ok(())
}

/// #338: the operator names the id they saw. When GitHub's repository under the name is another
/// one by the time they place, or GitHub does not say, nothing is placed.
#[laravel::test(app = live_app)]
async fn placing_refuses_when_github_does_not_answer_the_id_the_operator_named(
    app: Application,
) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    let before = every_row().await?;
    let place = "secrets:place-leftovers moyn-dev/kitchen --id 41 --yes";

    for (answer, said) in [
        (
            a_repository(99, "moyn-dev/kitchen", "2019-01-01T00:00:00Z"),
            "nothing was placed: GitHub's repository under moyn-dev/kitchen is 99 now, moyn-dev/kitchen, not 41.",
        ),
        (
            404.into(),
            "nothing was placed: GitHub has no repository under moyn-dev/kitchen now.",
        ),
        (
            502.into(),
            "nothing was placed: GitHub did not say which repository has the name",
        ),
        (
            a_repository(41, "elsewhere/kitchen", "2019-01-01T00:00:00Z"),
            "nothing was placed: GitHub follows moyn-dev/kitchen to elsewhere/kitchen, which is another owner's.",
        ),
    ] {
        let _http = github_knowing([("kitchen", answer)]);
        app.command(place)
            .await
            .assert_failed()
            .assert_error_output_contains(said);
        assert_eq!(every_row().await?, before, "{said}");
    }

    let _http = github_knowing([("kitchen", a_repository(41, "elsewhere/kitchen", "2019-01-01T00:00:00Z"))]);
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: another owner\n")
        .assert_output_contains("GitHub redirects moyn-dev/kitchen to it.")
        .assert_output_missing("place-leftovers");

    Ok(())
}

/// #338: a repository that was renamed before the Kitchen stored ids has its rows under the old
/// name. GitHub follows the old name to the repository, the listing says so, and the operator
/// places the rows under the name they are stored by.
#[laravel::test(app = live_app)]
async fn a_row_under_a_name_its_repository_had_before_goes_to_that_repository(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    let _http = github_knowing([("kitchen", a_repository(41, "moyn-dev/Galley", "2020-01-01T00:00:00Z"))]);

    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: candidate\n")
        .assert_output_contains(
            "  GitHub now: repository 41, moyn-dev/Galley, created 2020-01-01T00:00:00Z. GitHub redirects \
             moyn-dev/kitchen to it.\n",
        );
    app.command("secrets:place-leftovers moyn-dev/kitchen --id 41 --yes")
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
async fn the_newer_of_two_values_stays(app: &Application, placed_first: &str) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("galley", "API_KEY", "the-value-set-first", "2026-06-01T10:00:00Z").await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-07-01T10:00:00Z").await?;
    let pantry = || a_repository(41, "moyn-dev/pantry", "2020-01-01T00:00:00Z");
    let _http = github_knowing([("kitchen", pantry()), ("galley", pantry())]);
    let placed_last = if placed_first == "kitchen" { "galley" } else { "kitchen" };

    for name in [placed_first, placed_last] {
        app.command(&format!("secrets:place-leftovers moyn-dev/{name} --id 41 --yes"))
            .await
            .assert_successful();
    }

    let secrets = RepositorySecret::query().get().await?;
    let values: Vec<&str> = secrets.iter().map(|secret| secret.value.as_str()).collect();
    assert_eq!(values, [VALUE]);
    assert_eq!(owners().await?, [("API_KEY".to_owned(), Some(41), "pantry".to_owned())]);

    Ok(())
}

/// #338: the older value is placed first, and the newer one replaces it.
#[laravel::test(app = live_app)]
async fn of_two_values_from_before_the_id_the_newer_one_stays_when_it_is_placed_last(
    app: Application,
) -> laravel::Result<()> {
    the_newer_of_two_values_stays(&app, "galley").await
}

/// #338: and the other way round.
#[laravel::test(app = live_app)]
async fn of_two_values_from_before_the_id_the_newer_one_stays_when_it_is_placed_first(
    app: Application,
) -> laravel::Result<()> {
    the_newer_of_two_values_stays(&app, "kitchen").await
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

    app.command(&format!(
        "secrets:place-leftovers moyn-dev/kitchen --id {} --yes",
        kitchen.id()
    ))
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
/// set, so the row is not its own. That much GitHub's answer proves: the listing says `newer
/// repository` and offers no placing, and a placing that names the repository leaves the row.
#[laravel::test(app = live_app)]
async fn a_row_set_before_the_repository_was_created_is_never_placed_with_it(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    row_from(
        "kitchen",
        "LEFT_OVER",
        "a-value-nobody-asks-for",
        "2026-06-01T10:00:00Z",
    )
    .await?;
    let before = every_row().await?;
    let _http = github_knowing([("kitchen", a_repository(42, "moyn-dev/kitchen", "2026-09-01T00:00:00Z"))]);

    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: newer repository\n")
        .assert_output_contains("  GitHub now: repository 42, moyn-dev/kitchen, created 2026-09-01T00:00:00Z.\n")
        .assert_output_contains("The repository was created after every value was set, so none is its own.")
        .assert_output_missing("place-leftovers");
    app.command("secrets:place-leftovers moyn-dev/kitchen --id 42 --yes")
        .await
        .assert_successful()
        .assert_output_contains(
            "moyn-dev/kitchen: 2 secrets stay without a repository. moyn-dev/kitchen was created after they were set.",
        );
    assert_eq!(every_row().await?, before);

    Ok(())
}

/// The other side of the guard: a value set at the moment the repository was created, or later,
/// may be the repository's, and one set a second before is not.
#[laravel::test(app = live_app)]
async fn a_row_set_when_the_repository_existed_can_be_placed(app: Application) -> laravel::Result<()> {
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

    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: candidate for 2 of 3 secrets, newer repository for the others\n");
    app.command("secrets:place-leftovers moyn-dev/kitchen --id 42 --yes")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: 2 secrets are now with moyn-dev/kitchen, GitHub's repository 42.")
        .assert_output_contains("moyn-dev/kitchen: 1 secret stays without a repository.");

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

/// #338: that GitHub has no repository under a row's name is what one listing found, and it is
/// stored nowhere. When the name has a repository again, the next listing says so, and the
/// operator decides then.
#[laravel::test(app = live_app)]
async fn that_a_name_has_no_repository_is_a_verdict_of_one_listing_and_not_kept(
    app: Application,
) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    let before = every_row().await?;

    {
        let _http = github_knowing([("kitchen", 404.into())]);
        app.command("secrets:leftovers")
            .await
            .assert_successful()
            .assert_output_contains("moyn-dev/kitchen: no repository\n")
            .assert_output_contains("  GitHub now: no repository of that name.\n")
            .assert_output_contains(
                "If the repository is gone for good: kitchen secrets:remove-leftovers moyn-dev/kitchen --yes",
            )
            .assert_output_missing(VALUE);
    }
    assert_eq!(every_row().await?, before);

    let _http = github_knowing([("kitchen", a_repository(41, "moyn-dev/kitchen", "2020-01-01T00:00:00Z"))]);
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: candidate\n");
    assert_eq!(every_row().await?, before);
    app.command("secrets:place-leftovers moyn-dev/kitchen --id 41 --yes")
        .await
        .assert_successful();
    assert_eq!(
        owners().await?,
        [("API_KEY".to_owned(), Some(41), "kitchen".to_owned())]
    );

    Ok(())
}

/// #338: the listing changes nothing, however often it runs and whatever GitHub answers.
#[laravel::test(app = live_app)]
async fn the_listing_changes_nothing(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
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
    row_from("failing", "API_KEY", "a-value-github-fails-on", "2026-06-01T10:00:00Z").await?;
    let before = every_row().await?;
    let kitchen = || a_repository(41, "moyn-dev/kitchen", "2020-01-01T00:00:00Z");
    let _http = github_knowing([
        ("kitchen", kitchen()),
        ("galley", kitchen()),
        ("reused", a_repository(42, "moyn-dev/reused", "2026-09-01T00:00:00Z")),
        ("deleted", 404.into()),
        ("failing", 502.into()),
    ]);

    for _ in 0..2 {
        app.command("secrets:leftovers")
            .await
            .assert_successful()
            .assert_output_contains("moyn-dev/kitchen: candidate\n")
            .assert_output_contains("moyn-dev/galley: candidate\n")
            .assert_output_contains("moyn-dev/reused: newer repository\n")
            .assert_output_contains("moyn-dev/deleted: no repository\n")
            .assert_output_contains("moyn-dev/failing: cannot ask\n");
        assert_eq!(every_row().await?, before);
    }

    Ok(())
}

/// When GitHub cannot be asked, the rows are listed all the same, with the reason. Here the
/// Kitchen has no App yet, then GitHub fails.
#[laravel::test(app = live_app)]
async fn the_listing_says_why_github_could_not_be_asked(app: Application) -> laravel::Result<()> {
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    let before = every_row().await?;

    {
        let _http = client::fake().prevent_stray_requests();
        app.command("secrets:leftovers")
            .await
            .assert_successful()
            .assert_output_contains("moyn-dev/kitchen: cannot ask\n")
            .assert_output_contains(
                "  GitHub now: not asked. The Kitchen has no GitHub App that is installed on the owner and gives \
                 it a token.\n",
            )
            .assert_output_contains("  API_KEY, set 2026-06-01T10:00:00Z by ")
            .assert_output_contains("Run `kitchen secrets:leftovers` again when that has changed.")
            .assert_output_missing("place-leftovers");
    }

    installed(granted()).await?;
    let _http = github_knowing([("kitchen", 502.into())]);
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("  GitHub now: not asked. GitHub did not say which repository has the name");
    assert_eq!(every_row().await?, before);

    Ok(())
}

/// An installation on selected repositories does not see the others, so GitHub's `404` to it does
/// not say that the name has no repository. Which kind the installation is comes from GitHub's
/// answer to the token mint, not from the Kitchen's record of it, which a missed webhook leaves
/// stale: here the record says every repository.
#[laravel::test(app = live_app)]
async fn a_404_means_no_repository_only_when_github_says_the_app_reaches_all(app: Application) -> laravel::Result<()> {
    let installation = installed(granted()).await?;
    assert_eq!(installation.repository_selection, RepositorySelection::All);
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;

    for reaching in [json!("selected"), Value::Null] {
        let _http = client::fake()
            .with(MINT_PATH, the_apps_token_reaching(reaching))
            .with("api.github.com/repos/moyn-dev/kitchen", 404)
            .prevent_stray_requests();
        app.command("secrets:leftovers")
            .await
            .assert_successful()
            .assert_output_contains("moyn-dev/kitchen: cannot ask\n")
            .assert_output_contains(
                "The Kitchen's GitHub App is installed on selected repositories and sees none of this name.",
            )
            .assert_output_missing("no repository");
    }

    Ok(())
}

/// Simulated GitHub has no App to ask, so there the rows are listed and nothing is placed.
#[laravel::test(app = simulated_app)]
async fn under_simulated_github_the_rows_are_listed_and_none_is_placed(app: Application) -> laravel::Result<()> {
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains(NO_LEFTOVERS);

    row_without_an_id("kitchen", "API_KEY", VALUE).await?;
    let before = every_row().await?;
    app.command("secrets:leftovers")
        .await
        .assert_successful()
        .assert_output_contains("moyn-dev/kitchen: cannot ask\n")
        .assert_output_contains("GitHub is simulated here");
    app.command("secrets:place-leftovers moyn-dev/kitchen --id 41 --yes")
        .await
        .assert_failed()
        .assert_error_output_contains("nothing was placed: GitHub is simulated here");
    assert_eq!(every_row().await?, before);

    Ok(())
}

/// An operator removes the rows under a name that are nobody's, and only under that name. The
/// values are gone for good, so the command does nothing until it is told `--yes` (#338).
#[laravel::test(app = live_app)]
async fn an_operator_removes_the_rows_without_a_repository_under_a_name(app: Application) -> laravel::Result<()> {
    row_from("kitchen", "API_KEY", VALUE, "2026-06-01T10:00:00Z").await?;
    row_from(
        "elsewhere",
        "API_KEY",
        "another-repositorys-value",
        "2026-06-01T10:00:00Z",
    )
    .await?;
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("HELD")?,
        "a-value-the-repository-holds",
        &admin,
    )
    .await?;

    app.command("secrets:remove-leftovers moyn-dev/Kitchen")
        .await
        .assert_failed()
        .assert_error_output_contains("refusing to remove the leftover secrets under moyn-dev/Kitchen without --yes")
        .assert_output_missing("Removed");
    app.assert_database_count("repository_secrets", 3).await;

    app.command("secrets:remove-leftovers moyn-dev/Kitchen --yes")
        .await
        .assert_successful()
        .assert_output_contains("Removed 1");
    let held = app::testing::repository("moyn-dev/kitchen").id();
    assert_eq!(
        owners().await?,
        [
            ("API_KEY".to_owned(), None, "elsewhere".to_owned()),
            ("HELD".to_owned(), Some(held), "kitchen".to_owned()),
        ]
    );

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
        "GHCR_PULL_TOKEN",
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
    let name = box_name("bob", &target)?;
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

/// GitHub for a launcher who can push to `moyn-dev/kitchen`.
fn github_with(kitchen_setup: &str) -> client::HttpFake {
    github_answering(the_repository(), kitchen_setup)
}

/// GitHub, with `repository` as its answer about `moyn-dev/kitchen`. A Launch asks that once, for
/// the Box's token and the repository's secrets alike.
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
        thread: None,
        link_to_hub: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    Job::find_or_fail(job.id).await
}

/// `text` without its `[image]` table: every line from `[image]` to the next table.
fn without_image_table(text: &str) -> String {
    let mut inside = false;
    text.lines()
        .filter(|line| {
            let table = line.trim_start().starts_with('[');
            if table {
                inside = line.trim_start().starts_with("[image]");
            }
            !inside
        })
        .map(|line| format!("{line}\n"))
        .collect()
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/{name}", env!("CARGO_MANIFEST_DIR"))).expect("the fixture")
}

#[laravel::test(app = live_app)]
async fn this_repositorys_own_kitchen_setup_toml_launches_unchanged(app: Application) -> laravel::Result<()> {
    // The file's `[image]` (#472) sends a Launch down the Dockerfile image path, which this fake
    // GitHub has no Git trees for; tests/dockerfile_image.rs covers that path. This test is about
    // the rest of the file: its secrets and features launch a stock Box unchanged.
    let _http = github_with(&without_image_table(&fixture("../kitchen-setup.toml")));
    let machines = Machines::default();
    let processes = sc(&machines);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert_eq!(ran(&processes, "sc create "), 1);
    assert_eq!(
        ran(
            &processes,
            &format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --port 3773 --nesting --kvm --vsock")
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

/// A file written for a newer Kitchen: what this one does not know is left out with a warning in
/// the log, named but never its value, and the rest launches as before.
#[laravel::test(app = live_app)]
async fn a_kitchen_setup_toml_with_tables_and_keys_this_kitchen_does_not_know_launches_with_warnings(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_with(
        "[network]\nmode = \"bridged-secretvalue\"\n[secrets.MIRROR_TOKEN]\ndescription = \"a token for the mirror\"\n\
         required = false\n[secrets.MIRROR_TOKEN.rotate]\nevery = \"30d\"\n",
    );
    let machines = Machines::default();
    let processes = sc(&machines);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert_eq!(ran(&processes, "sc create "), 1);
    let log = stored_log().await?;
    assert!(
        log.contains(
            "kitchen-setup.toml: from the default branch\n\
             kitchen-setup.toml: [network] is unknown to this version and left out\n\
             kitchen-setup.toml: [secrets.MIRROR_TOKEN] rotate is unknown to this version and left out\n"
        ),
        "{log}"
    );
    assert!(!log.contains("bridged-secretvalue"), "{log}");
    assert!(
        log.contains("secret MIRROR_TOKEN: optional, and it has no value, so the Box goes without it"),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_secrets_page_names_what_the_kitchen_leaves_out_of_the_file(app: Application) -> laravel::Result<()> {
    let alice = sign_in(&app, "alice", "admin", &format!("cache = true\n{ASKS}[network]\n")).await;

    app.get(PAGE)
        .with_cookies_from(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("file", json!({ "state": "read", "left_out": ["cache", "[network]"] }))
        .equals("asked.0.name", "API_KEY")
        .etc();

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
