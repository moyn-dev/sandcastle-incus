//! A Launch for an owner the Kitchen's App is not installed on (#407, slice 3). In `app` mode a
//! Box gets its token from the App's installation on the repository's owner, so on a network Kitchen
//! without one the Launch is refused before any job, with the install link and who installs
//! it. In `launcher` mode the Box still reads with its launcher's token, so nothing is refused.

mod support;

use std::sync::{Arc, Mutex};

use app::models::Job;
use laravel::http::client;
use laravel::testing::prelude::*;
use support::cli::*;

const INSTALL: &str = "https://github.com/apps/kitchen-simulated/installations/new";

fn network() -> laravel::foundation::ApplicationBuilder {
    kitchen().with_env("KITCHEN_ADMISSION", "network")
}

fn network_app() -> Application {
    network().create()
}

fn network_launcher_app() -> Application {
    network().with_env("KITCHEN_BOX_TOKEN", "launcher").create()
}

async fn refused(app: &Application, person: &Person, target: &str, sentence: &str) -> laravel::Result<()> {
    let processes = laravel::process::fake().prevent_stray_processes();
    let token = cli_token(app, person).await;

    launch(app, &token, target)
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "error": sentence }));

    assert_eq!(Job::query().count().await?, 0);
    app.assert_database_count("boxes", 0).await;
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = network_app)]
async fn a_launch_on_a_personal_account_without_the_app_tells_the_person_to_install_it(
    app: Application,
) -> laravel::Result<()> {
    let lena = Person::new("lena").writes("lena/notes").with("uninstalled", "lena");

    refused(
        &app,
        &lena,
        "lena/notes",
        &format!(
            "The Kitchen's GitHub App is not installed on lena, so a Box for lena/notes cannot get a GitHub token. \
             Install it on your account at {INSTALL}, then launch again."
        ),
    )
    .await
}

#[laravel::test(app = network_app)]
async fn a_launch_on_someone_elses_personal_account_names_who_installs_it(app: Application) -> laravel::Result<()> {
    let lena = Person::new("lena").reads("otto/notes").with("uninstalled", "otto");

    // Simulated GitHub calls every owner but the person an organization, so this asks the
    // wording of an organization; GitHub's own answer is proved in `a_live_launch_...` below.
    refused(
        &app,
        &lena,
        "otto/notes",
        &format!(
            "The Kitchen's GitHub App is not installed on otto, so a Box for otto/notes cannot get a GitHub token. \
             An owner of the organization otto installs it at {INSTALL}, or approves the request you send from \
             there; then launch again."
        ),
    )
    .await
}

/// The launch page says the same, on the organization of a network Kitchen too.
#[laravel::test(app = network_app)]
async fn the_launch_page_on_an_organization_without_the_app_tells_an_owner_to_install_it(
    app: Application,
) -> laravel::Result<()> {
    let wanda = Person::new("wanda")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("uninstalled", "moyn-dev");
    let sentence = format!(
        "The Kitchen's GitHub App is not installed on moyn-dev, so a Box for moyn-dev/kitchen cannot get a GitHub \
         token. An owner of the organization moyn-dev installs it at {INSTALL}, or approves the request you send \
         from there; then launch again."
    );

    let browser = sign_in(&app, &wanda).await;
    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&browser)
        .await
        .assert_status(422)
        .assert_inertia()
        .component("Launch/Show")
        .equals("refusal", sentence.clone())
        .etc();

    refused(&app, &wanda, "kitchen#7", &sentence).await
}

/// An `organization` Kitchen launches as before: a missing installation on its organization is
/// the admin's setup, and stops the Launch in its job as it did.
#[laravel::test(app = simulated_app)]
async fn an_organization_kitchen_is_not_refused_at_the_check(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines);
    let wanda = Person::new("wanda")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("uninstalled", "moyn-dev");
    let token = cli_token(&app, &wanda).await;

    launch(&app, &token, "kitchen#7").await.assert_status(202);

    Ok(())
}

#[laravel::test(app = network_app)]
async fn a_launch_where_the_app_is_installed_starts(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines);
    let lena = Person::new("lena").writes("lena/notes").with("uninstalled", "otto");
    let token = cli_token(&app, &lena).await;

    launch(&app, &token, "lena/notes").await.assert_status(202);

    assert_eq!(Job::query().count().await?, 1);

    Ok(())
}

/// A launcher-mode Box reads with its launcher's own token, so it launches read-only (#456).
#[laravel::test(app = network_launcher_app)]
async fn a_launcher_mode_launch_without_the_app_is_not_refused(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines);
    let lena = Person::new("lena").writes("lena/notes").with("uninstalled", "lena");
    let token = cli_token(&app, &lena).await;

    launch(&app, &token, "lena/notes").await.assert_status(202);

    assert_eq!(Job::query().count().await?, 1);

    Ok(())
}

fn live_network_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_ADMISSION", "network"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .create()
}

/// GitHub's own answers: the App is installed on moyn-dev only, and `otto` is a person.
#[laravel::test(app = live_network_app)]
async fn a_live_launch_asks_github_where_the_app_is_and_who_the_owner_is(app: Application) -> laravel::Result<()> {
    support::github_app::installed(support::github_app::granted()).await?;
    let http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .with(
            "api.github.com/repos/otto/notes",
            json!({ "id": 9, "full_name": "otto/notes", "created_at": "2020-01-01T00:00:00Z", "permissions": { "admin": false, "maintain": false, "push": false, "pull": true } }),
        )
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev", "type": "Organization" }, "repository_selection": "all", "permissions": support::github_app::granted(), "suspended_at": null }]),
        )
        .with("api.github.com/users/otto", json!({ "login": "otto", "type": "User" }))
        .prevent_stray_requests();
    let processes = laravel::process::fake().prevent_stray_processes();
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    let state = location
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state");
    let signed_in = app
        .get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await;

    app.post("/otto/notes")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/otto/notes")
        .assert_session_has(
            "status",
            "The Kitchen's GitHub App is not installed on otto, so a Box for otto/notes cannot get a GitHub token. \
             otto is a personal account: otto installs it at \
             https://github.com/apps/kitchen-moyn-dev/installations/new, then you launch again.",
        );

    assert_eq!(Job::query().count().await?, 0);
    processes.assert_nothing_ran();
    assert!(
        http.sent()
            .iter()
            .any(|request| request.url().contains("/app/installations")),
        "the records showed no installation on otto, so GitHub was asked once"
    );

    Ok(())
}
