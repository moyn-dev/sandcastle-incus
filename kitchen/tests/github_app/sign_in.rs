use laravel::http::client;
use laravel::testing::prelude::*;

use crate::support::*;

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
        .with(
            "api.github.com/user",
            json!({ "id": 4242, "login": "alice", "name": "Alice Example" }),
        )
        .prevent_stray_requests()
}

#[laravel::test(app = fresh_kitchen)]
async fn a_kitchen_without_an_app_says_so_instead_of_sending_people_to_github(app: Application) {
    let http = github();

    app.get("/auth/github/redirect")
        .await
        .assert_redirect_to("/")
        .assert_session_has(
            "status",
            "This Kitchen has no GitHub App yet. Its operator sets one up with the link that `sc-adm kitchen deploy` prints.",
        );

    http.assert_nothing_sent();
}

#[laravel::test(app = fresh_kitchen)]
async fn a_forged_state_is_refused_with_the_stored_app(app: Application) -> laravel::Result<()> {
    let http = github();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;

    app.get("/auth/github/callback?code=c&state=forged")
        .with_cookies_from(&start)
        .await
        .assert_forbidden()
        .assert_guest();

    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_sign_in_with_the_stored_app_works_once(app: Application) -> laravel::Result<()> {
    let _http = github();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").unwrap().to_owned();
    let callback = format!("/auth/github/callback?code=c&state={}", parameter(&location, "state"));

    assert_eq!(parameter(&location, "code_challenge_method"), "S256");
    let first = app.get(&callback).with_cookies_from(&start).await;
    first.assert_redirect_to("/").assert_authenticated();
    app.get(&callback).with_cookies_from(&start).await.assert_forbidden();

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn the_code_is_exchanged_with_the_verifier_of_the_challenge_github_was_shown(
    app: Application,
) -> laravel::Result<()> {
    use base64::Engine as _;
    use sha2::Digest as _;

    let http = github();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").unwrap().to_owned();

    app.get(format!(
        "/auth/github/callback?code=c&state={}",
        parameter(&location, "state")
    ))
    .with_cookies_from(&start)
    .await
    .assert_redirect_to("/");

    let challenge = parameter(&location, "code_challenge");
    http.assert_sent(|request| {
        let Some(verifier) = request.data()["code_verifier"].as_str().map(str::to_owned) else {
            return false;
        };
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes())) == challenge
    });

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_person_who_cancels_at_github_is_told_so(app: Application) -> laravel::Result<()> {
    let _http = github();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;
    let state = parameter(start.header("location").unwrap(), "state");

    app.get(format!("/auth/github/callback?error=access_denied&state={state}"))
        .with_cookies_from(&start)
        .await
        .assert_redirect_to("/")
        .assert_session_has("status", "You cancelled the sign-in at GitHub.")
        .assert_guest();

    Ok(())
}

fn used_up() -> client::FakeResponse {
    client::response()
        .status(403)
        .header("x-ratelimit-remaining", "0")
        .header("x-ratelimit-reset", "1796653360")
        .json(json!({ "message": "API rate limit exceeded for user ID 4242." }))
}

const RESET_AT_14_22_40: &str =
    "GitHub's rate limit for your account is used up, so try again after 14:23 UTC, in 23 minutes.";

#[laravel::test(app = fresh_kitchen)]
async fn a_sign_in_with_the_stored_app_whose_every_github_answer_is_rate_limited_says_when_to_try_again(
    app: Application,
) -> laravel::Result<()> {
    app.travel_to("2026-12-07T14:00:20Z".parse::<laravel::time::Timestamp>().unwrap());
    let _http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with("api.github.com/user/memberships/orgs/moyn-dev", used_up())
        .with("api.github.com/user/emails", used_up())
        .with("api.github.com/user", used_up())
        .prevent_stray_requests();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;
    let state = parameter(start.header("location").unwrap(), "state");

    let response = app
        .get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await;

    response.assert_status(503).assert_guest();
    response
        .assert_inertia()
        .component("GitHubRateLimited")
        .equals("message", RESET_AT_14_22_40);
    response.assert_header("retry-after", "1340");

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_rate_limited_token_exchange_with_the_stored_app_says_when_to_try_again(
    app: Application,
) -> laravel::Result<()> {
    app.travel_to("2026-12-07T14:00:20Z".parse::<laravel::time::Timestamp>().unwrap());
    let _http = client::fake()
        .with("github.com/login/oauth/access_token", used_up())
        .prevent_stray_requests();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;
    let state = parameter(start.header("location").unwrap(), "state");

    let response = app
        .get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await;

    response.assert_status(503).assert_guest();
    response
        .assert_inertia()
        .component("GitHubRateLimited")
        .equals("message", RESET_AT_14_22_40);

    Ok(())
}

fn kitchen_with_a_client_given_at_deploy() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("GITHUB_CLIENT_ID", "Iv23-by-hand"),
            ("GITHUB_CLIENT_SECRET", "by-hand-secret"),
        ])
        .create()
}

#[laravel::test(app = kitchen_with_a_client_given_at_deploy)]
async fn a_client_given_at_deploy_wins_over_the_stored_app(app: Application) -> laravel::Result<()> {
    let http = github();
    stored_app().await?;

    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").unwrap().to_owned();
    assert_eq!(parameter(&location, "client_id"), "Iv23-by-hand");
    app.get(format!(
        "/auth/github/callback?code=c&state={}",
        parameter(&location, "state")
    ))
    .with_cookies_from(&start)
    .await
    .assert_redirect_to("/")
    .assert_authenticated();

    http.assert_sent(|request| {
        request.url() == "https://github.com/login/oauth/access_token"
            && request.data()["client_secret"] == "by-hand-secret"
    });

    Ok(())
}

fn kitchen_with_empty_client_settings() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("GITHUB_CLIENT_ID", ""),
            ("GITHUB_CLIENT_SECRET", ""),
        ])
        .create()
}

#[laravel::test(app = kitchen_with_empty_client_settings)]
async fn an_empty_client_id_from_the_deploy_is_no_override(app: Application) -> laravel::Result<()> {
    let _http = github();
    stored_app().await?;

    let start = app.get("/auth/github/redirect").await;

    assert_eq!(parameter(start.header("location").unwrap(), "client_id"), "Iv23-stored");

    Ok(())
}

/// A launch from a list without a usable GitHub token (#421) goes through GitHub and back to
/// the list, which says that nothing was launched.
#[laravel::test(app = fresh_kitchen)]
async fn a_launch_from_a_list_that_needs_github_comes_back_to_the_list(app: Application) -> laravel::Result<()> {
    use laravel::time::ToSpan;

    let _http = github();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;
    let state = parameter(start.header("location").unwrap(), "state");
    let signed_in = app
        .get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await;
    signed_in.assert_authenticated();
    // The session keeps the token for an hour at most.
    app.travel(61.minutes());

    let launch = app
        .post("/launches")
        .form([("url", "moyn-dev/kitchen#7"), ("return", "/boxes")])
        .with_cookies_from(&signed_in)
        .await;
    launch.assert_redirect_to("/auth/github/redirect");

    let again = app.get("/auth/github/redirect").with_cookies_from(&launch).await;
    let state = parameter(again.header("location").unwrap(), "state");
    app.get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&again)
        .await
        .assert_redirect_to("/boxes")
        .assert_session_has(
            "status",
            "You are signed in with GitHub again. Nothing was launched yet: launch the Box once more.",
        );
    assert_eq!(app::models::Job::query().count().await?, 0);

    Ok(())
}
