use app::models::User;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

const ORG: &str = "moyn-dev";

fn github_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", ORG),
        ])
        .create()
}

fn github(membership: impl Into<client::FakeHandler>) -> client::HttpFake {
    client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({
                "access_token": "ghu_alice",
                "refresh_token": "ghr_alice",
                "expires_in": 28800,
                "token_type": "bearer",
            }),
        )
        .with("api.github.com/user/memberships/orgs/moyn-dev", membership)
        .with("api.github.com/user/emails", 404)
        .with(
            "api.github.com/user",
            json!({
                "id": 4242,
                "login": "alice",
                "name": "Alice Example",
                "avatar_url": "https://avatars.githubusercontent.com/u/4242",
            }),
        )
        .prevent_stray_requests()
}

fn active() -> Value {
    json!({ "state": "active", "role": "member" })
}

/// The state GitHub is told to send back, read from the redirect to GitHub.
fn state_of(redirect: &TestResponse) -> String {
    let location = redirect.header("location").expect("a redirect to GitHub");
    let (_, query) = location.split_once('?').unwrap();
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state in the redirect")
        .to_owned()
}

#[laravel::test(app = github_app)]
async fn a_member_signs_in_and_sees_their_login(app: Application) -> laravel::Result<()> {
    let http = github(active());

    let start = app.get("/auth/github/redirect").await;
    start.assert_redirect();
    let location = start.header("location").unwrap().to_owned();
    assert!(
        location.starts_with("https://github.com/login/oauth/authorize?"),
        "{location}"
    );
    assert!(location.contains("client_id=Iv23-kitchen"), "{location}");

    let callback = app
        .get(format!(
            "/auth/github/callback?code=the-code&state={}",
            state_of(&start)
        ))
        .with_cookies_from(&start)
        .await;
    callback.assert_redirect_to("/");

    let user = User::first_where(User::github_id.eq(4242_u64))
        .await?
        .expect("the user is recorded");
    assert_eq!(user.login, "alice");
    assert_eq!(user.name.as_deref(), Some("Alice Example"));
    callback.assert_authenticated_as(&user);

    app.get("/")
        .with_cookies_from(&callback)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Home")
        .equals("user.login", "alice");

    http.assert_sent(|request| {
        request.url().ends_with("/user/memberships/orgs/moyn-dev")
            && request.has_header("authorization", "Bearer ghu_alice")
    });

    Ok(())
}

#[laravel::test(app = github_app)]
async fn a_returning_member_keeps_one_account_when_their_login_changes(app: Application) -> laravel::Result<()> {
    let existing = create!(User::factory() { github_id: 4242_u64, login: "alice-old" }).await?;
    let _http = github(active());

    let start = app.get("/auth/github/redirect").await;
    app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await
        .assert_redirect_to("/")
        .assert_authenticated_as(&existing);

    app.assert_database_count("users", 1).await;
    app.assert_database_has("users", json!({ "github_id": 4242, "login": "alice" }))
        .await;

    Ok(())
}

#[laravel::test(app = github_app)]
async fn a_non_member_is_refused_with_a_page(app: Application) {
    let _http = github(client::response().status(404).json(json!({ "message": "Not Found" })));

    let start = app.get("/auth/github/redirect").await;
    app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await
        .assert_forbidden()
        .assert_guest()
        .assert_inertia()
        .component("SignInRefused")
        .equals("login", "alice")
        .equals("org", ORG);

    app.assert_database_count("users", 0).await;
}

#[laravel::test(app = github_app)]
async fn a_pending_invitation_is_not_membership(app: Application) {
    let _http = github(json!({ "state": "pending" }));

    let start = app.get("/auth/github/redirect").await;
    app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await
        .assert_forbidden()
        .assert_guest();
}

#[laravel::test(app = github_app)]
async fn a_github_outage_is_an_error_not_a_refusal(app: Application) {
    for answer in [
        client::response().status(502),
        client::response().status(403).header("x-ratelimit-remaining", "0"),
    ] {
        let _http = github(answer);

        let start = app.get("/auth/github/redirect").await;
        let response = app
            .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
            .with_cookies_from(&start)
            .await;
        response.assert_status(500).assert_guest();
    }
}

#[laravel::test(app = github_app)]
async fn a_member_who_left_the_organization_is_signed_out(app: Application) {
    let signed_in = {
        let _http = github(active());
        let start = app.get("/auth/github/redirect").await;
        app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
            .with_cookies_from(&start)
            .await
    };
    signed_in.assert_authenticated();

    let _http = github(404);
    let start = app.get("/auth/github/redirect").with_cookies_from(&signed_in).await;
    let refused = app
        .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await;
    refused.assert_forbidden();

    app.get("/")
        .with_cookies_from(&refused)
        .await
        .assert_inertia()
        .equals("user", Value::Null);
}

#[laravel::test(app = github_app)]
async fn a_forged_state_is_refused(app: Application) {
    let http = github(active());

    let start = app.get("/auth/github/redirect").await;
    app.get("/auth/github/callback?code=c&state=forged")
        .with_cookies_from(&start)
        .await
        .assert_forbidden()
        .assert_guest();

    http.assert_nothing_sent();
}

#[laravel::test(app = github_app)]
async fn a_replayed_callback_is_refused(app: Application) {
    let _http = github(active());

    let start = app.get("/auth/github/redirect").await;
    let callback_url = format!("/auth/github/callback?code=c&state={}", state_of(&start));
    let first = app.get(&callback_url).with_cookies_from(&start).await;
    first.assert_redirect_to("/");

    app.get(&callback_url)
        .with_cookies_from(&first)
        .await
        .assert_forbidden();
}

#[laravel::test(app = github_app)]
async fn a_callback_from_an_expired_session_is_refused(app: Application) {
    let http = github(active());

    let start = app.get("/auth/github/redirect").await;
    let state = state_of(&start);
    app.travel(3.hours());

    app.get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await
        .assert_forbidden()
        .assert_guest();
    app.get(format!("/auth/github/callback?code=c&state={state}"))
        .await
        .assert_forbidden();

    http.assert_nothing_sent();
}

#[laravel::test(app = github_app)]
async fn cancelling_at_github_returns_home(app: Application) {
    let _http = github(active());

    let start = app.get("/auth/github/redirect").await;
    app.get(format!(
        "/auth/github/callback?error=access_denied&state={}",
        state_of(&start)
    ))
    .with_cookies_from(&start)
    .await
    .assert_redirect_to("/")
    .assert_session_has("status", "You cancelled the sign-in at GitHub.")
    .assert_guest();
}

fn github_app_without_org() -> Application {
    app::testing::configure()
        .with_envs([
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
        ])
        .create()
}

#[laravel::test(app = github_app_without_org)]
async fn without_an_organization_nobody_signs_in(app: Application) {
    let _http = github(active());

    let start = app.get("/auth/github/redirect").await;
    app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await
        .assert_forbidden()
        .assert_guest()
        .assert_inertia()
        .component("SignInRefused");
}

#[laravel::test]
async fn signing_out_ends_the_session(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.post("/sign-out")
        .acting_as(&user)
        .await
        .assert_redirect_to("/")
        .assert_guest();

    Ok(())
}

#[laravel::test]
async fn a_guest_sees_the_sign_in_button(app: Application) {
    app.get("/")
        .await
        .assert_ok()
        .assert_inertia()
        .component("Home")
        .equals("user", Value::Null)
        .equals("simulated", false);
}
