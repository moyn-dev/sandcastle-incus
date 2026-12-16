use app::models::User;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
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
        .component("Dashboard")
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
    let _http = github(client::response().status(502));

    let start = app.get("/auth/github/redirect").await;
    let response = app
        .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await;
    response.assert_status(500).assert_guest();
}

const NOW: &str = "2026-12-07T14:00:20Z";

fn rate_limited() -> client::FakeResponse {
    client::response()
        .status(403)
        .json(json!({ "message": "API rate limit exceeded for user ID 4242." }))
}

#[laravel::test(app = github_app)]
async fn a_rate_limited_sign_in_names_githubs_rate_limit_and_when_to_try_again(app: Application) {
    app.travel_to(NOW.parse::<Timestamp>().unwrap());
    let reset: Timestamp = "2026-12-07T14:22:40Z".parse().unwrap();

    for (answer, sentence, seconds) in [
        (
            rate_limited()
                .header("x-ratelimit-remaining", "0")
                .header("x-ratelimit-reset", &reset.as_second().to_string()),
            "GitHub's rate limit for your account is used up, so try again after 14:23 UTC, in 23 minutes.",
            Some("1340"),
        ),
        (
            rate_limited().header("retry-after", "30"),
            "GitHub's rate limit for your account is used up, so try again after 14:01 UTC, in 1 minute.",
            Some("30"),
        ),
        (
            rate_limited().status(429).header("retry-after", "30"),
            "GitHub's rate limit for your account is used up, so try again after 14:01 UTC, in 1 minute.",
            Some("30"),
        ),
        (
            rate_limited().header("x-ratelimit-remaining", "0"),
            "GitHub's rate limit for your account is used up, so try again in a few minutes.",
            None,
        ),
    ] {
        let _http = github(answer);

        let start = app.get("/auth/github/redirect").await;
        let response = app
            .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
            .with_cookies_from(&start)
            .await;

        response.assert_status(503).assert_guest();
        response
            .assert_inertia()
            .component("GitHubRateLimited")
            .equals("message", sentence);
        match seconds {
            Some(seconds) => response.assert_header("retry-after", seconds),
            None => response.assert_header_missing("retry-after"),
        };
        app.assert_database_count("users", 0).await;
    }
}

fn used_up() -> client::FakeResponse {
    let reset: Timestamp = "2026-12-07T14:22:40Z".parse().unwrap();

    rate_limited()
        .header("x-ratelimit-remaining", "0")
        .header("x-ratelimit-reset", &reset.as_second().to_string())
}

/// GitHub counts every request made with a person's token against one limit, so a limit that is
/// used up answers the profile request first, before the membership is asked.
#[laravel::test(app = github_app)]
async fn a_sign_in_whose_every_github_answer_is_rate_limited_says_when_to_try_again(app: Application) {
    app.travel_to(NOW.parse::<Timestamp>().unwrap());
    let _http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with("api.github.com/user/memberships/orgs/moyn-dev", used_up())
        .with("api.github.com/user/emails", used_up())
        .with("api.github.com/user", used_up())
        .prevent_stray_requests();

    let start = app.get("/auth/github/redirect").await;
    let response = app
        .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await;

    response.assert_status(503).assert_guest();
    response.assert_inertia().component("GitHubRateLimited").equals(
        "message",
        "GitHub's rate limit for your account is used up, so try again after 14:23 UTC, in 23 minutes.",
    );
    response.assert_header("retry-after", "1340");
}

#[laravel::test(app = github_app)]
async fn a_rate_limited_token_exchange_says_when_to_try_again(app: Application) {
    app.travel_to(NOW.parse::<Timestamp>().unwrap());
    let _http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            rate_limited().status(429).header("retry-after", "30"),
        )
        .prevent_stray_requests();

    let start = app.get("/auth/github/redirect").await;
    let response = app
        .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await;

    response.assert_status(503).assert_guest();
    response.assert_inertia().component("GitHubRateLimited").equals(
        "message",
        "GitHub's rate limit for your account is used up, so try again after 14:01 UTC, in 1 minute.",
    );
}

/// GitHub's secondary limit can come without `retry-after` and with requests left. Its body
/// names it, and it is no answer about the membership.
#[laravel::test(app = github_app)]
async fn a_secondary_limit_that_only_its_body_names_is_no_refusal(app: Application) {
    let _http = github(client::response().status(403).header("x-ratelimit-remaining", "4000").json(json!({
        "message": "You have exceeded a secondary rate limit. Please wait a few minutes before you try again.",
        "documentation_url": "https://docs.github.com/rest/overview/rate-limits-for-the-rest-api#about-secondary-rate-limits",
    })));

    let start = app.get("/auth/github/redirect").await;
    let response = app
        .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await;

    response.assert_status(503);
    response.assert_inertia().component("GitHubRateLimited").equals(
        "message",
        "GitHub's rate limit for your account is used up, so try again in a few minutes.",
    );
    response.assert_header_missing("retry-after");
}

#[laravel::test(app = github_app)]
async fn a_403_that_names_no_rate_limit_is_a_refusal(app: Application) {
    let _http = github(
        client::response()
            .status(403)
            .header("x-ratelimit-remaining", "4000")
            .json(json!({ "message": "Resource not accessible by integration" })),
    );

    let start = app.get("/auth/github/redirect").await;
    app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await
        .assert_forbidden()
        .assert_inertia()
        .component("SignInRefused");
}

/// The clock time and the minutes come from one instant, so the minutes added to the clock the
/// person reads now give the clock time in the sentence.
#[laravel::test(app = github_app)]
async fn the_clock_time_and_the_minutes_of_the_sentence_agree(app: Application) {
    for (now, reset, sentence) in [
        (
            "2026-12-07T14:00:50Z",
            "2026-12-07T14:22:10Z",
            "GitHub's rate limit for your account is used up, so try again after 14:23 UTC, in 23 minutes.",
        ),
        (
            "2026-12-07T14:00:50Z",
            "2026-12-09T09:09:30Z",
            "GitHub's rate limit for your account is used up, so try again after 2026-12-09 09:10 UTC.",
        ),
    ] {
        app.travel_to(now.parse::<Timestamp>().unwrap());
        let reset: Timestamp = reset.parse().unwrap();
        let _http = github(
            rate_limited()
                .header("x-ratelimit-remaining", "0")
                .header("x-ratelimit-reset", &reset.as_second().to_string()),
        );

        let start = app.get("/auth/github/redirect").await;
        app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
            .with_cookies_from(&start)
            .await
            .assert_status(503)
            .assert_inertia()
            .component("GitHubRateLimited")
            .equals("message", sentence);
    }
}

/// The door of a terminal sends a person whose token is rate limited through GitHub. They come
/// back signed in as before, to a page and not to another trip.
#[laravel::test(app = github_app)]
async fn a_rate_limited_trip_through_github_keeps_the_person_signed_in(app: Application) {
    let signed_in = {
        let _http = github(active());
        let start = app.get("/auth/github/redirect").await;
        app.get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
            .with_cookies_from(&start)
            .await
    };

    let _http = github(rate_limited().header("retry-after", "60"));
    let start = app.get("/auth/github/redirect").with_cookies_from(&signed_in).await;
    let back = app
        .get(format!("/auth/github/callback?code=c&state={}", state_of(&start)))
        .with_cookies_from(&start)
        .await;

    back.assert_status(503).assert_authenticated();
    back.assert_inertia().component("GitHubRateLimited");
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
