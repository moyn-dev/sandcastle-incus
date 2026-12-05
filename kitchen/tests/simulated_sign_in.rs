use app::actions::github::{self, Repository};
use app::models::User;
use laravel::auth::Authenticated;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";

/// The ID the Auth App's simulated GitHub gives `bob` (`internal/authapp/github.go`).
const BOB_GITHUB_ID: u64 = 7_564_300_420_395_893_071;

/// What a later slice asks of GitHub, answered for the signed-in person.
async fn access(
    user: Authenticated<User>,
    session: Session,
    Query(probe): Query<Probe>,
) -> laravel::Result<Json<Value>> {
    let token = github::token(&session, &user)?;
    let repository: Repository = probe.repository.parse()?;

    Ok(Json(json!({
        "read": github::can_read(&token, &repository).await?,
        "write": github::can_write(&token, &repository).await?,
        "admin": github::is_admin(&token, &repository).await?,
        "issue": github::issue_exists(&token, &repository, probe.issue).await?,
    })))
}

#[laravel::query]
struct Probe {
    #[default]
    repository: String,
    #[default]
    issue: u64,
}

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/probe/access", access);
            });
        })
        .create()
}

async fn sign_in_as_bob(app: &Application) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "Bob"),
            ("read", "moyn-dev/kitchen, moyn-dev/sandcastle-incus, moyn-dev/tools"),
            ("write", "moyn-dev/tools"),
            ("admin", "moyn-dev/sandcastle-incus"),
            ("issues", "moyn-dev/kitchen#7"),
        ])
        .await
}

#[laravel::test(app = simulated_app)]
async fn a_simulated_member_signs_in_without_github(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    let response = sign_in_as_bob(&app).await;
    response.assert_redirect_to("/");

    let bob = User::first_where(User::github_id.eq(BOB_GITHUB_ID))
        .await?
        .expect("bob is recorded");
    assert_eq!(bob.login, "bob");
    response.assert_authenticated_as(&bob);

    app.get("/")
        .with_cookies_from(&response)
        .await
        .assert_inertia()
        .component("Home")
        .equals("user.login", "bob")
        .equals("simulated", true);

    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn simulated_github_answers_repository_and_issue_questions(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let signed_in = sign_in_as_bob(&app).await;

    let ask = |repository: &str, issue: u64| {
        app.get(format!("/probe/access?repository={repository}&issue={issue}"))
            .with_cookies_from(&signed_in)
    };

    ask("moyn-dev/kitchen", 7)
        .await
        .assert_ok()
        .assert_json(json!({ "read": true, "write": false, "admin": false, "issue": true }));
    ask("moyn-dev/sandcastle-incus", 7)
        .await
        .assert_json(json!({ "read": true, "write": true, "admin": true, "issue": false }));
    ask("moyn-dev/tools", 7)
        .await
        .assert_json(json!({ "read": true, "write": true, "admin": false, "issue": false }));
    ask("moyn-dev/secret", 1)
        .await
        .assert_json(json!({ "read": false, "write": false, "admin": false, "issue": false }));

    http.assert_nothing_sent();
}

#[laravel::test(app = simulated_app)]
async fn a_simulated_non_member_is_refused(app: Application) {
    app.post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", "mallory"), ("member", "false")])
        .await
        .assert_forbidden()
        .assert_guest()
        .assert_inertia()
        .component("SignInRefused")
        .equals("login", "mallory");

    app.assert_database_count("users", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_wrong_simulate_token_is_refused(app: Application) {
    app.post("/auth/simulate")
        .form([("token", "guess"), ("login", "bob")])
        .await
        .assert_forbidden()
        .assert_guest();

    app.assert_database_count("users", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_login_github_would_not_accept_is_refused(app: Application) {
    app.post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", "-bob")])
        .await
        .assert_status(422)
        .assert_guest();
}

#[laravel::test(app = simulated_app)]
async fn a_stale_simulated_token_sends_the_person_to_sign_in_again(app: Application) {
    let signed_in = sign_in_as_bob(&app).await;
    app.travel(61.minutes());

    app.get("/probe/access?repository=moyn-dev/kitchen&issue=7")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/")
        .assert_session_has("status", "Sign in again to continue.");
}

#[laravel::test]
async fn without_the_setting_the_simulate_route_does_not_exist(app: Application) {
    // The path is then the launch page of a repository `auth/simulate`, which sends a guest to sign in.
    app.post("/auth/simulate")
        .form([("token", ""), ("login", "bob")])
        .await
        .assert_redirect_to("/")
        .assert_guest();
}
