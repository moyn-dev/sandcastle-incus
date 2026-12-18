//! A Kitchen with `KITCHEN_ADMISSION=network` (#407, ADR-0004): the network is the admission, so
//! any GitHub account signs in, a Box launches for a repository of any owner the person can read,
//! and GitHub still decides each repository. Everything here runs with simulated GitHub, where
//! the people are members of nothing.

mod support;

use std::sync::{Arc, Mutex};

use app::models::{BoxRecord, Job, JobState};
use laravel::model::create;
use laravel::process::{self, ProcessFake};
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

fn network_app() -> Application {
    kitchen()
        .with_envs([("KITCHEN_ADMISSION", "network"), ("KITCHEN_ADMINS", "ada")])
        .create()
}

/// The same, in `launcher` mode (ADR-0003): a Box gets its launcher's own token.
fn network_launcher_app() -> Application {
    kitchen()
        .with_envs([("KITCHEN_ADMISSION", "network"), ("KITCHEN_BOX_TOKEN", "launcher")])
        .create()
}

/// nina is a member of no organization, and reads a repository of thieso2's.
fn nina() -> Person {
    Person::new("nina").with("member", "false").reads("thieso2/archiv")
}

async fn the_last_job() -> laravel::Result<Job> {
    Ok(Job::query().order_by(Job::id.desc()).first().await?.expect("a job"))
}

/// The value of `name` the last `box.sh secrets` was handed.
fn handed(processes: &ProcessFake, name: &str) -> Option<String> {
    let invocations = processes.ran();
    let stdin = invocations
        .iter()
        .rev()
        .find(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())?;

    stdin
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{name}=")))
        .map(str::to_owned)
}

#[test]
#[should_panic(expected = "`KITCHEN_ADMISSION` is set to `tailnet`, which is invalid")]
fn a_kitchen_with_an_admission_it_does_not_know_does_not_start() {
    kitchen().with_env("KITCHEN_ADMISSION", "tailnet").create();
}

#[test]
fn an_admission_the_kitchen_does_not_know_is_refused() {
    use app::config::admission::Admission;

    assert_eq!("organization".parse::<Admission>(), Ok(Admission::Organization));
    assert_eq!("network".parse::<Admission>(), Ok(Admission::Network));
    for unknown in ["", "Network", "tailnet", "network "] {
        assert!(unknown.parse::<Admission>().is_err(), "{unknown:?}");
    }
}

#[laravel::test(app = network_app)]
async fn a_member_of_nothing_signs_in_and_nothing_notes_a_membership(app: Application) -> laravel::Result<()> {
    sign_in(&app, &nina()).await.assert_redirect().assert_authenticated();
    let token = cli_token(&app, &nina()).await;

    // The guard serves her on every request, and nothing asked GitHub about a membership.
    get(&app, &token, "/api/cli/me")
        .await
        .assert_ok()
        .assert_json_path("login", "nina")
        .assert_json_path("admission", "network")
        .assert_json_path("org", ORG);
    let nina = user("nina").await?;
    assert_eq!(nina.membership_confirmed_at, None, "no membership is noted");
    assert_eq!(nina.membership_asked_at, None, "no membership was asked");

    Ok(())
}

#[laravel::test(app = network_app)]
async fn a_box_launches_for_a_repository_of_another_owner_the_person_can_read(app: Application) -> laravel::Result<()> {
    let machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines);
    let token = cli_token(&app, &nina()).await;

    launch(&app, &token, "thieso2/archiv")
        .await
        .assert_status(202)
        .assert_json_path("machine", "nina-thieso2-archiv");

    let job = the_last_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert_eq!((job.owner.as_str(), job.repo.as_str()), ("thieso2", "archiv"));

    Ok(())
}

#[laravel::test(app = network_app)]
async fn a_repository_the_person_cannot_read_is_not_found(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let token = cli_token(&app, &nina()).await;

    launch(&app, &token, "7operatingsystem/7os-solver")
        .await
        .assert_not_found()
        .assert_exact_json(json!({ "error": "There is no such repository, or you cannot read it." }));
    app.assert_database_count("box_jobs", 0).await;

    Ok(())
}

#[laravel::test(app = network_app)]
async fn a_pasted_link_of_another_owner_goes_to_its_launch_page(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &nina()).await;

    app.get("/go?url=https://github.com/thieso2/archiv/issues/3")
        .with_cookies_from(&browser)
        .await
        .assert_status(303)
        .assert_header("location", "/thieso2/archiv/issues/3");
    app.get("/thieso2/archiv/3")
        .with_cookies_from(&browser)
        .await
        .assert_status(308)
        .assert_header("location", "/thieso2/archiv/issues/3");

    Ok(())
}

#[laravel::test(app = network_app)]
async fn an_admin_of_another_owners_repository_reaches_its_secrets(app: Application) -> laravel::Result<()> {
    let owner = cli_token(
        &app,
        &Person::new("thieso2")
            .with("member", "false")
            .administers("thieso2/archiv"),
    )
    .await;
    let reader = cli_token(&app, &nina()).await;

    get(&app, &owner, "/api/cli/repositories/thieso2/archiv/secrets")
        .await
        .assert_ok();
    get(&app, &reader, "/api/cli/repositories/thieso2/archiv/secrets")
        .await
        .assert_forbidden();
    get(
        &app,
        &reader,
        "/api/cli/repositories/7operatingsystem/7os-solver/secrets",
    )
    .await
    .assert_not_found();

    Ok(())
}

#[laravel::test(app = network_app)]
async fn only_the_launcher_or_a_writer_reaches_a_box_of_another_owner(app: Application) -> laravel::Result<()> {
    const TOKEN: &str = "pairing-secret-4f2a";
    let processes = process::fake()
        .with(
            "sc ls --json *",
            json!({ "listings": [{ "path": PROJECT, "entries": [
                { "name": "nina-thieso2-archiv", "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }
            ] }] })
            .to_string(),
        )
        .with(
            "sc connect -q *box.sh pair*",
            format!("Pairing id: pair-1\nPairing URL: http://0.0.0.0:3773/pair#token={TOKEN}\nApp link: t3code://pair?token={TOKEN}\n"),
        )
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes();
    let nina = cli_token(&app, &nina()).await;
    create!(BoxRecord {
        machine: "nina-thieso2-archiv",
        user_id: user("nina").await?.id,
        owner: "thieso2",
        repo: "archiv",
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
    })
    .await?;
    let writer = Person::new("wren").with("member", "false").writes("thieso2/archiv");
    let wren = cli_token(&app, &writer).await;
    let rita = cli_token(
        &app,
        &Person::new("rita").with("member", "false").reads("thieso2/archiv"),
    )
    .await;
    let sam = cli_token(&app, &Person::new("sam").with("member", "false")).await;

    for token in [&nina, &wren] {
        post(&app, token, "/api/cli/boxes/nina-thieso2-archiv/pairing", json!({}))
            .await
            .assert_created();
    }
    for token in [&rita, &sam] {
        post(&app, token, "/api/cli/boxes/nina-thieso2-archiv/pairing", json!({}))
            .await
            .assert_not_found();
    }
    let asked = processes
        .ran()
        .iter()
        .filter(|process| process.command().contains("box.sh pair"))
        .count();
    assert_eq!(asked, 2);

    Ok(())
}

#[laravel::test(app = network_launcher_app)]
async fn a_launcher_box_of_another_owner_needs_no_installation_and_gets_the_launchers_token(
    app: Application,
) -> laravel::Result<()> {
    let machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(
        &app,
        &Person::new("nina").with("member", "false").writes("thieso2/archiv"),
    )
    .await;

    launch(&app, &token, "thieso2/archiv").await.assert_status(202);

    let job = the_last_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let handed = handed(&processes, "GH_TOKEN").expect("a GitHub token");
    let grant = app::actions::github_grant::read(user("nina").await?.id)
        .await?
        .expect("a grant");
    assert_eq!(handed, grant.access_token.as_str());
    assert!(handed.starts_with("ghu_"), "{handed}");

    Ok(())
}

#[laravel::test(app = network_app)]
async fn the_github_app_page_names_the_admission(app: Application) -> laravel::Result<()> {
    let ada = Person::new("ada").with("member", "false");
    let token = cli_token(&app, &ada).await;
    let browser = sign_in(&app, &ada).await;

    get(&app, &token, "/api/cli/admin/github-app")
        .await
        .assert_ok()
        .assert_json_path("admission", "network");
    app.get("/admin/github-app")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_inertia()
        .component("GitHubApp/Show")
        .equals("admission", "network")
        .etc();

    Ok(())
}
