//! `POST /boxes/{machine}/keeps` (#613, ADR-0008 decision 22): every check runs before a job
//! exists, in the ADR's order, and a refusal is the sheet's error with the input kept. Simulated
//! GitHub answers; `sc` is `process::fake()`, and the queue is faked so no job runs.

use app::jobs::KeepLinkBox;
use app::models::{BoxRecord, Job, JobKind, User};
use laravel::model::create;
use laravel::process::{self, ProcessFake};
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-x-abc";
const KEEP: &str = "/boxes/bob-x-abc/keeps";

fn kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .create()
}

fn sc(state: &str) -> ProcessFake {
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [
        { "name": BOX, "kind": "machine", "state": state, "privateIP": "10.0.0.5" },
        { "name": "bob-kitchen", "kind": "machine", "state": "running", "privateIP": "10.0.0.6" },
    ] }] });

    process::fake()
        .with("* ls --json *", listing.to_string().as_str())
        .prevent_stray_processes()
}

/// Bob, signed in with what simulated GitHub says of him, beyond the defaults: admin of
/// `moyn-dev/kept`, which is private and empty.
async fn sign_in(app: &Application, login: &str, extra: &[(&str, &str)]) -> TestResponse {
    let mut form = vec![
        ("token", SIMULATE_TOKEN),
        ("login", login),
        ("admin", "moyn-dev/kept"),
        ("private", "moyn-dev/kept"),
        ("empty", "moyn-dev/kept"),
    ];
    for (name, value) in extra {
        form.retain(|(known, _)| known != name);
        form.push((name, value));
    }
    let signed_in = app.post("/auth/simulate").form(form).await;
    signed_in.assert_redirect();

    signed_in
}

async fn bobs_link_box() -> laravel::Result<BoxRecord> {
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob signed in");
    create!(BoxRecord {
        machine: BOX,
        user_id: bob.id,
        owner: "",
        repo: "",
        kind: "link",
        branch: "",
        launched_at: laravel::now(),
        link_url: Some("https://x.com/i/status/1870000000000000020".to_owned()),
    })
    .await
}

async fn keep(app: &Application, signed_in: &TestResponse, repository: &str, directory: &str) -> TestResponse {
    app.post(KEEP)
        .with_cookies_from(signed_in)
        .form([("repository", repository), ("directory", directory)])
        .await
}

async fn refused(app: &Application, signed_in: &TestResponse, repository: &str, field: &str, sentence: &str) {
    let answer = keep(app, signed_in, repository, "").await;
    answer
        .assert_invalid_messages(&[(field, sentence)])
        .assert_session_has_input("repository", repository);
    app.assert_database_count("box_jobs", 0).await;
}

#[laravel::test(app = kitchen)]
async fn a_keep_starts_its_job_and_shows_its_page(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let queue = queue::fake();
    let bob = sign_in(&app, "bob", &[]).await;
    let record = bobs_link_box().await?;

    let answer = keep(&app, &bob, " moyn-dev/kept ", "work/app/").await;

    let job = Job::first_where(Job::machine.eq(BOX)).await?.expect("a job");
    answer.assert_redirect_to(&format!("/jobs/{}", job.id));
    assert_eq!(job.kind, JobKind::Keep);
    assert_eq!(job.box_id, Some(record.id));
    assert_eq!(job.kept_repository.as_deref(), Some("moyn-dev/kept"));
    assert_eq!(
        job.kept_repository_id,
        Some(app::testing::repository("moyn-dev/kept").id())
    );
    assert_eq!(job.kept_refs, None);
    assert!(!job.audience().admits_others());
    queue.assert_pushed_where::<KeepLinkBox>(|queued| {
        queued.job.id == job.id && queued.directory.as_ref().map(|directory| directory.as_str()) == Some("work/app")
    });

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_box_with_an_unfinished_job_is_not_kept_beside_it(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let _queue = queue::fake();
    let bob = sign_in(&app, "bob", &[]).await;
    bobs_link_box().await?;
    keep(&app, &bob, "moyn-dev/kept", "").await.assert_redirect();

    keep(&app, &bob, "moyn-dev/kept", "").await.assert_invalid_messages(&[(
        "repository",
        "bob-x-abc has an unfinished job already. Keep it when that job has ended.",
    )]);
    app.assert_database_count("box_jobs", 1).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn only_the_launcher_of_a_link_box_keeps_it(app: Application) -> laravel::Result<()> {
    let processes = sc("running");
    let _queue = queue::fake();
    sign_in(&app, "bob", &[]).await;
    let alice = sign_in(&app, "alice", &[]).await;
    bobs_link_box().await?;

    keep(&app, &alice, "moyn-dev/kept", "").await.assert_not_found();
    processes.assert_nothing_ran();

    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob");
    create!(BoxRecord {
        machine: "bob-kitchen",
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
    })
    .await?;
    let bob = sign_in(&app, "bob", &[("write", "moyn-dev/kitchen")]).await;
    app.post("/boxes/bob-kitchen/keeps")
        .with_cookies_from(&bob)
        .form([("repository", "moyn-dev/kept")])
        .await
        .assert_not_found();
    app.assert_database_count("box_jobs", 0).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_box_that_is_not_running_is_not_kept(app: Application) -> laravel::Result<()> {
    let _sc = sc("stopped");
    let bob = sign_in(&app, "bob", &[]).await;
    bobs_link_box().await?;

    refused(
        &app,
        &bob,
        "moyn-dev/kept",
        "repository",
        "The Box is not running. Keep reads from the running Box: start it first.",
    )
    .await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_repository_must_be_owner_name_of_an_admitted_owner(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let bob = sign_in(&app, "bob", &[]).await;
    bobs_link_box().await?;

    refused(&app, &bob, "kept", "repository", "Type the repository as owner/name.").await;
    refused(
        &app,
        &bob,
        "bob/kept",
        "repository",
        "This Kitchen does not keep work in bob's repositories.",
    )
    .await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_directory_stays_inside_link(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let bob = sign_in(&app, "bob", &[]).await;
    bobs_link_box().await?;

    keep(&app, &bob, "moyn-dev/kept", "../home")
        .await
        .assert_invalid(&["directory"])
        .assert_session_has_input("directory", "../home");
    app.assert_database_count("box_jobs", 0).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_repository_github_does_not_show_gets_the_install_link(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let bob = sign_in(&app, "bob", &[]).await;
    bobs_link_box().await?;

    let answer = keep(&app, &bob, "moyn-dev/unknown", "").await;
    answer.assert_invalid(&["repository"]);
    answer.assert_session_where::<serde_json::Value>("errors", |errors| {
        let said = errors.to_string();
        said.contains("GitHub shows you no repository moyn-dev/unknown.")
            && said.contains("/installations/new")
            && said.contains("or the repository does not exist.")
    });

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_repository_the_person_cannot_push_to_is_refused(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let bob = sign_in(&app, "bob", &[("read", "moyn-dev/kept"), ("admin", "")]).await;
    bobs_link_box().await?;

    refused(
        &app,
        &bob,
        "moyn-dev/kept",
        "repository",
        "You cannot push to moyn-dev/kept.",
    )
    .await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_public_repository_is_refused(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let bob = sign_in(&app, "bob", &[("private", "")]).await;
    bobs_link_box().await?;

    refused(
        &app,
        &bob,
        "moyn-dev/kept",
        "repository",
        "moyn-dev/kept is not private. Keep pushes only to a private repository: make it private on GitHub, or make a new one.",
    )
    .await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_repository_the_app_is_not_installed_for_gets_the_install_link(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let bob = sign_in(&app, "bob", &[("uninstalled", "moyn-dev")]).await;
    bobs_link_box().await?;

    let answer = keep(&app, &bob, "moyn-dev/kept", "").await;
    answer.assert_invalid(&["repository"]);
    answer.assert_session_where::<serde_json::Value>("errors", |errors| {
        errors
            .to_string()
            .contains("The Kitchen's GitHub App is not installed for moyn-dev/kept. Install the Kitchen's GitHub App for its owner at")
    });
    app.assert_database_count("box_jobs", 0).await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_repository_with_a_branch_is_refused(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let bob = sign_in(&app, "bob", &[("empty", "")]).await;
    bobs_link_box().await?;

    refused(
        &app,
        &bob,
        "moyn-dev/kept",
        "repository",
        "moyn-dev/kept has a branch or a tag already. Keep pushes only to an empty repository: make a new one without a README, licence or .gitignore.",
    )
    .await;

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_launcher_without_a_github_token_goes_through_github(app: Application) -> laravel::Result<()> {
    let processes = sc("running");
    sign_in(&app, "bob", &[]).await;
    let record = bobs_link_box().await?;
    let bob = User::find(record.user_id).await?.expect("bob");

    app.post(KEEP)
        .acting_as(&bob)
        .form([("repository", "moyn-dev/kept")])
        .await
        .assert_redirect_to("/");
    processes.assert_nothing_ran();
    app.assert_database_count("box_jobs", 0).await;

    Ok(())
}

fn card(rows: &Value, machine: &str) -> Value {
    rows.as_array()
        .and_then(|rows| rows.iter().find(|row| row["machine"] == json!(machine)))
        .cloned()
        .unwrap_or_else(|| panic!("no card for {machine} in {rows}"))
}

#[laravel::test(app = kitchen)]
async fn the_launchers_link_box_card_offers_keep_and_says_where_it_was_kept(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let _queue = queue::fake();
    let bob = sign_in(&app, "bob", &[]).await;
    let record = bobs_link_box().await?;

    let rows = app
        .get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .prop("boxes")
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        card(&rows, BOX)["keep"],
        json!({
            "new_repository_url": "https://github.com/new?name=bob-x-abc&visibility=private&description=Kept+from+a+Link+Box+for+https%3A%2F%2Fx.com%2Fi%2Fstatus%2F1870000000000000020",
            "kept": null,
        })
    );

    keep(&app, &bob, "moyn-dev/kept", "").await.assert_redirect();
    let job = Job::first_where(Job::machine.eq(BOX)).await?.expect("a job");
    let rows = app
        .get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .prop("boxes")
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        card(&rows, BOX)["keep"]["kept"],
        Value::Null,
        "a Keep that has not ended keeps nothing yet"
    );

    app::actions::jobs::end(&job, app::actions::jobs::End::done()).await?;
    let rows = app
        .get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .prop("boxes")
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        card(&rows, BOX)["keep"]["kept"],
        json!({ "repository": "moyn-dev/kept", "url": "https://github.com/moyn-dev/kept" })
    );
    assert_eq!(record.id, job.box_id.expect("the Box's ID"));

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_keep_of_an_earlier_box_with_the_same_name_is_not_shown(app: Application) -> laravel::Result<()> {
    let _sc = sc("running");
    let _queue = queue::fake();
    let bob = sign_in(&app, "bob", &[]).await;
    let earlier = bobs_link_box().await?;
    keep(&app, &bob, "moyn-dev/kept", "").await.assert_redirect();
    let job = Job::first_where(Job::machine.eq(BOX)).await?.expect("a job");
    app::actions::jobs::end(&job, app::actions::jobs::End::done()).await?;
    BoxRecord::query().filter(BoxRecord::id.eq(earlier.id)).delete().await?;
    bobs_link_box().await?;

    let rows = app
        .get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .prop("boxes")
        .cloned()
        .unwrap_or_default();
    assert_eq!(card(&rows, BOX)["keep"]["kept"], Value::Null);

    Ok(())
}
