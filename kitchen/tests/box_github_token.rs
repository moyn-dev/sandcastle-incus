use laravel::http::client;
use laravel::testing::prelude::*;

fn github_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .create()
}

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", "e2e-shared-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .create()
}

#[laravel::test(app = github_app)]
async fn a_box_trades_its_refresh_token_for_a_new_github_token(app: Application) {
    let github = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_new", "refresh_token": "ghr_new", "expires_in": 28800 }),
        )
        .prevent_stray_requests();
    app.freeze_time();
    let now = laravel::now().timestamp().as_second();

    // A Box has no session and no CSRF token.
    app.post("/api/github-token")
        .form([("refresh_token", "ghr_old")])
        .await
        .assert_ok()
        .assert_see(&format!(
            "access_token=ghu_new\nrefresh_token=ghr_new\nexpires_at={}\n",
            now + 28800
        ));

    github.assert_sent(|request| {
        request.url().ends_with("/login/oauth/access_token")
            && request.data()["grant_type"] == "refresh_token"
            && request.data()["refresh_token"] == "ghr_old"
            && request.data()["client_id"] == "Iv23-kitchen"
            && request.data()["client_secret"] == "kitchen-secret"
    });
}

#[laravel::test(app = github_app)]
async fn a_refresh_token_github_refuses_is_refused(app: Application) {
    let _github = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "error": "bad_refresh_token", "error_description": "The refresh token passed is incorrect or expired." }),
        )
        .prevent_stray_requests();

    app.post("/api/github-token")
        .form([("refresh_token", "ghr_used")])
        .await
        .assert_forbidden()
        .assert_see("GitHub did not renew the token (bad_refresh_token).\n");
}

#[laravel::test(app = github_app)]
async fn an_answer_that_is_not_a_token_is_not_passed_on(app: Application) {
    let _github = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_new\nexpires_at=1", "refresh_token": "ghr_new", "expires_in": 28800 }),
        )
        .prevent_stray_requests();

    app.post("/api/github-token")
        .form([("refresh_token", "ghr_old")])
        .await
        .assert_forbidden();
}

#[laravel::test(app = github_app)]
async fn a_request_without_a_refresh_token_never_reaches_github(app: Application) {
    let github = client::fake().prevent_stray_requests();

    app.post("/api/github-token").await.assert_status(400);
    app.post("/api/github-token")
        .form([("refresh_token", "")])
        .await
        .assert_status(400);
    app.post("/api/github-token")
        .form([("refresh_token", "x".repeat(5000).as_str())])
        .await
        .assert_status(413);
    app.get("/api/github-token").await.assert_status(405);

    github.assert_nothing_sent();
}

#[laravel::test(app = github_app)]
async fn renewals_are_throttled(app: Application) {
    for _ in 0..30 {
        app.post("/api/github-token").await.assert_status(400);
    }

    app.post("/api/github-token").await.assert_status(429);
}

#[laravel::test(app = simulated_app)]
async fn simulated_github_renews_the_token_it_gave_a_box(app: Application) {
    let github = client::fake().prevent_stray_requests();
    app.freeze_time();
    let now = laravel::now().timestamp().as_second();

    app.post("/api/github-token")
        .form([("refresh_token", "simulated_refresh_token")])
        .await
        .assert_ok()
        .assert_see(&format!(
            "access_token=simulated_{now}\nrefresh_token=simulated_refresh_token\nexpires_at={}\n",
            now + 28800
        ));
    app.post("/api/github-token")
        .form([("refresh_token", "ghr_real")])
        .await
        .assert_forbidden();

    github.assert_nothing_sent();
}
