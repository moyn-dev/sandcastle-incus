//! A Kitchen that signs people in with a client ID and secret given at deploy, and has no GitHub
//! App of its own (#296, #277). A Box gets its GitHub token from the App, so such a Kitchen
//! launches none, and says so where the person asks, before anything is taken or started.

mod support;

use app::models::Job;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;
use support::cli::{cli_token_approved_by, grant_kept, launch};
use support::github_app::*;

const SENTENCE: &str = "This Kitchen has no GitHub App of its own, so it cannot give a Box a GitHub token and launches none. \
     A Kitchen admin sets the App up at https://kitchen.example.dev/setup/github-app.";

const UNREADABLE: &str = "The Kitchen cannot decrypt a value this launch needs: one the launch log must hide for this Box or \
                          its repository, or a secret of the Kitchen's GitHub App. That is what a changed APP_KEY leaves \
                          behind: an operator must put the key the value was written with into APP_PREVIOUS_KEYS. No \
                          Machine was created or changed.";

fn hand_registered_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", "/sc/acme/boxes"),
        ])
        .create()
}

/// GitHub for alice's sign-in, and for nothing about a repository.
fn github() -> client::HttpFake {
    client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .prevent_stray_requests()
}

async fn sign_in(app: &Application) -> TestResponse {
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    let state = location
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state");

    app.get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await
}

fn asked_about_a_repository(http: &client::HttpFake) -> bool {
    http.sent().iter().any(|request| request.url().contains("/repos/"))
}

#[laravel::test(app = hand_registered_kitchen)]
async fn the_launch_page_says_that_the_kitchen_needs_its_app(app: Application) -> laravel::Result<()> {
    let http = github();
    let processes = laravel::process::fake().prevent_stray_processes();
    let signed_in = sign_in(&app).await;

    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_status(422)
        .assert_inertia()
        .component("Launch/Show")
        .equals("refusal", SENTENCE)
        .equals("box", Value::Null)
        .etc();

    let launched = app
        .post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    launched
        .assert_redirect_to("/moyn-dev/kitchen/issues/7")
        .assert_session_has("status", SENTENCE)
        // The person's grant was not taken: it is still in the session.
        .assert_session_present("github_token");
    assert_eq!(Job::query().count().await?, 0);
    app.assert_database_count("boxes", 0).await;
    processes.assert_nothing_ran();
    assert!(!asked_about_a_repository(&http));

    Ok(())
}

#[laravel::test(app = hand_registered_kitchen)]
async fn sc_is_told_the_same_and_keeps_its_grant(app: Application) -> laravel::Result<()> {
    let http = github();
    let processes = laravel::process::fake().prevent_stray_processes();
    let signed_in = sign_in(&app).await;
    let token = cli_token_approved_by(&app, &signed_in).await;

    launch(&app, &token, "moyn-dev/kitchen#7")
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "error": SENTENCE }));

    assert!(grant_kept(&token).await?, "the refusal used up the grant");
    assert_eq!(Job::query().count().await?, 0);
    processes.assert_nothing_ran();
    assert!(!asked_about_a_repository(&http));

    Ok(())
}

#[laravel::test(app = hand_registered_kitchen)]
async fn with_its_app_the_same_kitchen_checks_the_target(app: Application) -> laravel::Result<()> {
    let _http = github().with("api.github.com/repos/moyn-dev/kitchen", a_writer()).with(
        "api.github.com/repos/moyn-dev/kitchen/issues/7",
        json!({ "title": "Sharpen the knives", "state": "open" }),
    );
    installed(granted()).await?;
    let signed_in = sign_in(&app).await;

    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("refusal", Value::Null)
        .etc();

    Ok(())
}

/// #337: after an `APP_KEY` change without `APP_PREVIOUS_KEYS` the stored App's secrets cannot be
/// read, so the Kitchen cannot tell whether it can give a Box a token. The launch page, its
/// button and `sc` say what an operator must do, and no job is made.
#[laravel::test(app = hand_registered_kitchen)]
async fn an_app_whose_secrets_cannot_be_read_launches_nothing_and_says_why(app: Application) -> laravel::Result<()> {
    let http = github();
    let processes = laravel::process::fake().prevent_stray_processes();
    installed(granted()).await?;
    laravel::db::query!(
        "UPDATE github_apps SET private_key = 'written with another key', client_secret = 'written with another key', \
         webhook_secret = 'written with another key'"
    )
    .update()
    .await?;
    let signed_in = sign_in(&app).await;

    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_status(422)
        .assert_inertia()
        .component("Launch/Show")
        .equals("refusal", UNREADABLE)
        .etc();
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/kitchen/issues/7")
        .assert_session_has("status", UNREADABLE)
        .assert_session_present("github_token");
    let token = cli_token_approved_by(&app, &signed_in).await;
    launch(&app, &token, "moyn-dev/kitchen#7")
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "error": UNREADABLE }));

    assert!(grant_kept(&token).await?, "the refusal used up the grant");
    assert_eq!(Job::query().count().await?, 0);
    processes.assert_nothing_ran();
    assert!(!asked_about_a_repository(&http));

    Ok(())
}
