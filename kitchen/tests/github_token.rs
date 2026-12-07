use app::actions::github;
use app::models::User;
use laravel::auth::Authenticated;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

/// A page of a later slice that needs the signed-in person's GitHub token.
async fn token(user: Authenticated<User>, session: Session) -> laravel::Result<String> {
    Ok(github::token(&session, &user)?.access)
}

fn github_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/probe/token", token);
            });
        })
        .create()
}

fn github(expires_in: u64) -> client::HttpFake {
    client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": expires_in }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .prevent_stray_requests()
}

/// Goes through GitHub's sign-in in the browser of `from`, and returns GitHub's answer.
async fn through_github(app: &Application, from: Option<&TestResponse>) -> TestResponse {
    let mut start = app.get("/auth/github/redirect");
    if let Some(from) = from {
        start = start.with_cookies_from(from);
    }
    let start = start.await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    let state = location
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state");

    app.get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await
}

#[laravel::test(app = github_app)]
async fn the_token_is_the_signed_in_persons_and_is_kept_encrypted(app: Application) {
    let _http = github(28800);

    let signed_in = through_github(&app, None).await;
    signed_in.assert_session_where("github_token", |held: String| {
        !held.contains("ghu_alice") && !held.contains("ghr_alice")
    });

    app.get("/probe/token")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_see("ghu_alice");
}

#[laravel::test(app = github_app)]
async fn after_an_hour_the_token_is_fetched_again_through_github(app: Application) {
    let _http = github(28800);
    let signed_in = through_github(&app, None).await;
    app.travel(61.minutes());

    let stale = app.get("/probe/token").with_cookies_from(&signed_in).await;
    stale
        .assert_redirect_to("/auth/github/redirect")
        .assert_session_missing("github_token");

    let renewed = through_github(&app, Some(&stale)).await;
    let back = renewed.header("location").expect("a redirect back").to_owned();
    assert!(back.ends_with("/probe/token"), "{back}");

    app.get("/probe/token")
        .with_cookies_from(&renewed)
        .await
        .assert_ok()
        .assert_see("ghu_alice");
}

#[laravel::test(app = github_app)]
async fn a_token_github_expires_sooner_is_not_used_past_its_expiry(app: Application) {
    let _http = github(600);
    let signed_in = through_github(&app, None).await;
    app.travel(10.minutes());

    app.get("/probe/token")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/auth/github/redirect");
}

#[laravel::test(app = github_app)]
async fn a_signed_in_person_without_a_token_is_sent_through_github(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/probe/token")
        .acting_as(&user)
        .await
        .assert_redirect_to("/auth/github/redirect");
    app.get("/probe/token")
        .acting_as(&user)
        .header("accept", "application/json")
        .await
        .assert_status(401);

    Ok(())
}

#[laravel::test(app = github_app)]
async fn another_persons_token_is_not_handed_out(app: Application) -> laravel::Result<()> {
    let _http = github(28800);
    let alice = through_github(&app, None).await;
    let bob = User::factory().create().await?;

    app.get("/probe/token")
        .with_cookies_from(&alice)
        .acting_as(&bob)
        .await
        .assert_redirect_to("/auth/github/redirect")
        .assert_session_missing("github_token");

    Ok(())
}
