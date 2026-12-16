//! A Kitchen in `launcher` mode (`KITCHEN_BOX_TOKEN=launcher`, #409): a Box gets its launcher's
//! own GitHub user token, renewed from the grant the Kitchen keeps, and never the refresh token.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::github::RepositoryAccess;
use app::actions::{box_github, github, github_grant};
use app::models::{BoxRecord, GitHubGrant, Job, JobLine, JobState};
use laravel::process::ProcessFake;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

const BOX: &str = "lena-kitchen-7";

fn launcher_app() -> Application {
    kitchen()
        .with_envs([("KITCHEN_BOX_TOKEN", "launcher"), ("KITCHEN_ADMINS", "ada")])
        .create()
}

fn lena() -> Person {
    Person::new("lena")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
}

/// Another writer of the Box's repository, who could reach a shared Box.
fn ada() -> Person {
    Person::new("ada")
        .administers("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
}

/// What the Launch Project's `sc` saw on the stdin of `box.sh secrets`, every time.
fn secrets_sent(processes: &ProcessFake) -> String {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())
        .collect()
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

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

async fn grant_of(login: &str) -> laravel::Result<GitHubGrant> {
    Ok(github_grant::read(user(login).await?.id).await?.expect("a grant"))
}

async fn the_box() -> laravel::Result<BoxRecord> {
    Ok(BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box"))
}

async fn the_last_job() -> laravel::Result<Job> {
    Ok(Job::query().order_by(Job::id.desc()).first().await?.expect("a job"))
}

#[laravel::test(app = launcher_app)]
async fn the_status_and_the_github_app_page_name_the_mode(app: Application) -> laravel::Result<()> {
    let ada = Person::new("ada").reads("moyn-dev/kitchen");
    let token = cli_token(&app, &ada).await;
    let browser = sign_in(&app, &ada).await;

    get(&app, &token, "/api/cli/me")
        .await
        .assert_ok()
        .assert_json_path("box_token", "launcher");
    get(&app, &token, "/api/cli/admin/github-app")
        .await
        .assert_ok()
        .assert_json_path("box_token", "launcher");
    app.get("/admin/github-app")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_inertia()
        .component("GitHubApp/Show")
        .equals("box_token", "launcher")
        .etc();

    Ok(())
}

#[test]
#[should_panic(expected = "`KITCHEN_BOX_TOKEN` is set to `user`, which is invalid")]
fn a_kitchen_with_a_mode_it_does_not_know_does_not_start() {
    kitchen().with_env("KITCHEN_BOX_TOKEN", "user").create();
}

#[test]
fn a_mode_the_kitchen_does_not_know_is_refused() {
    use app::config::box_token::BoxTokenMode;

    assert_eq!("app".parse::<BoxTokenMode>(), Ok(BoxTokenMode::App));
    assert_eq!("launcher".parse::<BoxTokenMode>(), Ok(BoxTokenMode::Launcher));
    for unknown in ["", "App", "user", "launcher "] {
        assert!(unknown.parse::<BoxTokenMode>().is_err(), "{unknown:?}");
    }
}

#[laravel::test(app = launcher_app)]
async fn a_launch_hands_the_launchers_own_token_and_never_the_refresh_token(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let lena = cli_token(&app, &lena()).await;

    launch(&app, &lena, "kitchen#7").await.assert_status(202);

    let job = the_last_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let grant = grant_of("lena").await?;
    let token = handed(&processes, "GH_TOKEN").expect("a GitHub token");
    assert_eq!(token, grant.access_token.as_str());
    assert!(token.starts_with("ghu_"), "{token}");
    assert_eq!(
        handed(&processes, "GH_TOKEN_EXPIRES_AT"),
        Some(grant.expires_at.as_second().to_string())
    );
    assert_eq!(
        handed(&processes, "GH_RENEWAL_URL").as_deref(),
        Some("https://kitchen.example.dev/api/github-token")
    );
    assert!(handed(&processes, "GH_RENEWAL_SECRET").is_some_and(|secret| secret.starts_with("kitchen_box_")));
    assert_eq!(handed(&processes, "GH_GIT_NAME").as_deref(), Some("lena"));
    let sent = secrets_sent(&processes);
    assert!(!sent.contains(grant.refresh_token.as_str()) && !sent.contains("ghr_") && !sent.contains("GH_REFRESH"));
    let log = stored_log().await?;
    assert!(log.contains("github: lena's own GitHub token."), "{log}");
    assert!(!log.contains(grant.access_token.as_str()) && !log.contains(grant.refresh_token.as_str()));

    let record = the_box().await?;
    assert!(record.launcher_token);
    assert!(!record.audience().admits_others());
    assert!(job.launcher_alone);

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn another_writer_cannot_reach_a_box_with_the_launchers_token(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines)
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=abc\nApp link: t3code://pair?token=abc\n",
        )
        .prevent_stray_processes();
    let lena = cli_token(&app, &lena()).await;
    let ada_cli = cli_token(&app, &ada()).await;
    let ada_browser = sign_in(&app, &ada()).await;
    launch(&app, &lena, "kitchen#7").await.assert_status(202);
    let job = the_last_job().await?;

    get(&app, &lena, &format!("/api/cli/boxes/{BOX}")).await.assert_ok();
    get(&app, &ada_cli, &format!("/api/cli/boxes/{BOX}"))
        .await
        .assert_not_found();
    post(&app, &ada_cli, &format!("/api/cli/boxes/{BOX}/pairing"), json!({}))
        .await
        .assert_not_found();
    get(&app, &ada_cli, &format!("/api/cli/jobs/{}", job.id))
        .await
        .assert_not_found();
    for path in [format!("/boxes/{BOX}/terminal"), format!("/jobs/{}", job.id)] {
        app.get(&path).with_cookies_from(&ada_browser).await.assert_not_found();
    }

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_shared_box_launched_again_keeps_the_apps_token(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(vec![BOX.to_owned()]));
    let processes = launch_project(&machines).prevent_stray_processes();
    let lena = cli_token(&app, &lena()).await;
    // A Box of before launcher mode: shared with every writer, and its Machine is there.
    launched_box("lena", "kitchen", 7).await?;

    launch(&app, &lena, "kitchen#7").await.assert_status(202);

    let job = the_last_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(handed(&processes, "GH_TOKEN").is_some_and(|token| token.starts_with("ghs_")));
    assert!(!secrets_sent(&processes).contains(grant_of("lena").await?.access_token.as_str()));
    let log = stored_log().await?;
    assert!(
        log.contains(&format!(
            "github: {BOX} keeps the Kitchen's GitHub App token for moyn-dev/kitchen"
        )),
        "{log}"
    );
    assert!(log.contains("Delete the Box and launch again to give it your own GitHub token."));
    let record = the_box().await?;
    assert!(!record.launcher_token);
    assert!(record.audience().admits_others());
    assert!(!job.launcher_alone);

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_launch_without_a_grant_stops_before_anything_is_made(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let lena = cli_token(&app, &lena()).await;
    github_grant::forget(user("lena").await?.id).await?;

    launch(&app, &lena, "kitchen#7").await.assert_status(202);

    let job = the_last_job().await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.contains("Sign in to the Kitchen again, then launch again."),
        "{failure}"
    );
    assert!(failure.ends_with("Nothing was created or changed."), "{failure}");
    assert!(
        processes
            .ran()
            .iter()
            .all(|process| !process.command().starts_with("sc create"))
    );
    assert!(!the_box().await?.launcher_token);

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn sibling_repositories_are_not_asked_for(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let lena = cli_token(
        &app,
        &lena()
            .writes("moyn-dev/kitchen,moyn-dev/studio")
            .with("kitchen_setup", "[github]\nrepositories = [\"studio\"]\n"),
    )
    .await;

    launch(&app, &lena, "kitchen#7").await.assert_status(202);

    assert_eq!(the_last_job().await?.state, JobState::Done);
    assert!(handed(&processes, "GH_TOKEN").is_some_and(|token| token.starts_with("ghu_")));
    let log = stored_log().await?;
    assert!(
        log.contains("github: the sibling repositories of kitchen-setup.toml are not asked for"),
        "{log}"
    );
    assert!(!log.contains("github: it also reaches"));
    assert!(the_box().await?.github_siblings.is_none());

    Ok(())
}

async fn renew(app: &Application, secret: &str) -> TestResponse {
    app.post("/api/github-token").form([("secret", secret)]).await
}

/// The token a renewal answered, from its two lines.
fn renewed(answer: &TestResponse) -> String {
    answer
        .text()
        .lines()
        .find_map(|line| line.strip_prefix("access_token="))
        .expect("a token line")
        .to_owned()
}

/// Lena's Box for issue 7, launched in this Kitchen: its renewal secret.
async fn launched_for_lena(app: &Application, processes: &ProcessFake) -> String {
    let lena = cli_token(app, &lena()).await;
    launch(app, &lena, "kitchen#7").await.assert_status(202);

    handed(processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
}

const NO_GRANT: &str = "lena can launch the Box again after signing in to the Kitchen.";

#[laravel::test(app = launcher_app)]
async fn a_renewal_hands_the_current_token_of_the_launchers_grant(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let secret = launched_for_lena(&app, &processes).await;
    let grant = grant_of("lena").await?;

    let answer = renew(&app, &secret).await;

    answer.assert_ok().assert_see(&format!(
        "access_token={}\nexpires_at={}\n",
        grant.access_token.as_str(),
        grant.expires_at.as_second()
    ));
    answer.assert_dont_see(grant.refresh_token.as_str());

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_renewal_near_the_end_rotates_the_grant_once_for_every_box(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let first = launched_for_lena(&app, &processes).await;
    let lena = cli_token(&app, &lena().issues("moyn-dev/kitchen#7,moyn-dev/kitchen#9")).await;
    launch(&app, &lena, "kitchen#9").await.assert_status(202);
    let second = handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret");
    let before = grant_of("lena").await?;

    app.travel(471.minutes());
    let one = renew(&app, &first).await.assert_ok().text();
    let other = renew(&app, &second).await.assert_ok().text();

    assert_eq!(one, other, "both Boxes have the one new token");
    let after = grant_of("lena").await?;
    assert_ne!(after.access_token.as_str(), before.access_token.as_str());
    assert!(one.contains(after.access_token.as_str()));
    assert_eq!(after.generation, before.generation + 1, "one refresh");

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn signing_out_ends_the_renewals_until_the_launcher_signs_in_again(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let secret = launched_for_lena(&app, &processes).await;
    let browser = sign_in(&app, &lena()).await;

    app.post("/sign-out")
        .with_cookies_from(&browser)
        .await
        .assert_redirect();
    renew(&app, &secret).await.assert_forbidden().assert_see(NO_GRANT);

    sign_in(&app, &lena()).await;
    let answer = renew(&app, &secret).await;
    assert_eq!(
        renewed(answer.assert_ok()),
        grant_of("lena").await?.access_token.as_str()
    );

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn an_admin_revocation_ends_the_renewals(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let secret = launched_for_lena(&app, &processes).await;
    let ada = cli_token(&app, &Person::new("ada")).await;

    post(&app, &ada, "/api/cli/admin/revocations", json!({ "login": "lena" }))
        .await
        .assert_ok();

    renew(&app, &secret).await.assert_forbidden().assert_see(NO_GRANT);

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_cli_token_that_ends_unused_ends_the_renewals(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let lena = cli_token(&app, &lena()).await;
    launch(&app, &lena, "kitchen#7").await.assert_status(202);
    let secret = handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret");

    app.travel(31.days());
    get(&app, &lena, "/api/cli/me").await.assert_unauthorized();

    renew(&app, &secret).await.assert_forbidden().assert_see(NO_GRANT);

    Ok(())
}

/// Back in `app` mode, a Box that got its launcher's token renews the App's, as every Box.
#[laravel::test(app = simulated_app)]
async fn an_app_kitchen_renews_a_launcher_token_box_with_the_apps_token(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    github::set_simulated_access("lena", &"moyn-dev/kitchen".parse()?, RepositoryAccess::Write).await?;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    box_github::note_launcher_token(&record).await?;
    let secret = box_github::offer(&record, app::testing::repository("moyn-dev/kitchen").id()).await?;

    let answer = renew(&app, secret.as_str()).await;

    assert!(renewed(answer.assert_ok()).starts_with("ghs_"));
    assert!(
        !the_box().await?.audience().admits_others(),
        "the Box stays its launcher's alone"
    );

    Ok(())
}

/// What the e2e does for rotation: a short simulated sign-in makes the grant due, and the next
/// renewal rotates it.
#[laravel::test(app = launcher_app)]
async fn a_short_simulated_sign_in_lets_the_next_renewal_rotate(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let secret = launched_for_lena(&app, &processes).await;

    sign_in(&app, &lena().with("token_minutes", "5"))
        .await
        .assert_redirect();
    let short = grant_of("lena").await?;
    let answer = renew(&app, &secret).await;

    let rotated = renewed(answer.assert_ok());
    assert_ne!(rotated, short.access_token.as_str());
    assert_eq!(rotated, grant_of("lena").await?.access_token.as_str());
    sign_in(&app, &lena().with("token_minutes", "481"))
        .await
        .assert_unprocessable();

    Ok(())
}
