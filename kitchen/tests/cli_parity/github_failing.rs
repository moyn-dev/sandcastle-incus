//! The pairing link in the browser and `sc box pair`, when GitHub does not answer about the
//! person's membership or answers no to their own token. The table in `cli_parity.rs` runs with
//! GitHub up; these are the cases where the two ways onto a Box once answered differently (#324).

use std::sync::{Arc, Mutex};

use app::models::{GitHubInstallation, Permissions, RepositorySelection, User};
use laravel::http::client::{self, HttpFake, Request as Asked};
use laravel::model::{create, update};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

use super::support::cli::*;
use super::{Outcome, REPO, github_app};

const LENA: u64 = 6161;

/// A Kitchen that asks GitHub itself, with `client::fake()` as GitHub.
fn live_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
        ])
        .create()
}

/// What GitHub says of lena's membership, to her own token and to the Kitchen's App.
type Answer = Arc<Mutex<Value>>;

fn member() -> Value {
    json!({ "status": 200, "body": { "state": "active", "role": "member", "user": { "login": "lena", "id": LENA } } })
}

fn github(answer: &Answer) -> HttpFake {
    let said = |answer: &Answer| {
        let answer = answer.clone();
        move |_: &Asked| {
            let said = answer.lock().unwrap().clone();
            if said["status"] == 0 {
                return client::failed_connection();
            }
            let mut response = client::response()
                .status(said["status"].as_u64().unwrap() as u16)
                .json(said["body"].clone());
            for (name, value) in said["headers"].as_object().into_iter().flatten() {
                response = response.header(name, value.as_str().unwrap());
            }

            response.into()
        }
    };

    client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({
                "access_token": "ghu_lena",
                "refresh_token": "ghr_lena",
                "expires_in": 28800,
                "token_type": "bearer",
            }),
        )
        .with("api.github.com/user/memberships/orgs/moyn-dev", said(answer))
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_reads_members", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with("api.github.com/orgs/moyn-dev/memberships/lena", said(answer))
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": LENA, "login": "lena" }))
        .prevent_stray_requests()
}

/// The Kitchen's App, installed on the organization with leave to read its members.
async fn app_on_the_organization() -> laravel::Result<()> {
    github_app::stored_app().await?;
    create!(GitHubInstallation {
        installation_id: 77_u64,
        account: ORG,
        repository_selection: RepositorySelection::All,
        permissions: (Permissions(serde_json::from_value(github_app::granted()).unwrap())),
        suspended: false,
    })
    .await?;

    Ok(())
}

/// Signs lena in through GitHub's OAuth, as a browser does.
async fn signs_in(app: &Application) -> TestResponse {
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    let state = location
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state in the redirect");
    let callback = app
        .get(format!("/auth/github/callback?code=the-code&state={state}"))
        .with_cookies_from(&start)
        .await;
    callback.assert_redirect();

    callback
}

/// lena, signed in to a browser and to `sc`, and a running Box she launched.
struct Lena {
    browser: TestResponse,
    token: String,
    machine: String,
    _processes: laravel::process::ProcessFake,
}

async fn lena_with_a_box(app: &Application) -> laravel::Result<Lena> {
    let token = cli_token_approved_by(app, &signs_in(app).await).await;
    // The approval took the GitHub token out of that browser's session.
    let browser = signs_in(app).await;
    let (record, _) = launched_box("lena", REPO, 7).await?;
    let machines: Machines = Default::default();
    machines.lock().unwrap().push(record.machine.clone());
    let processes = launch_project(&machines)
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=parity\nApp link: t3code://pair?token=parity\n",
        )
        .prevent_stray_processes();

    Ok(Lena {
        browser,
        token,
        machine: record.machine,
        _processes: processes,
    })
}

/// A new pairing link, asked for in the browser and with `sc box pair`.
async fn asks_for_a_pairing_link(app: &Application, lena: &Lena) -> (Outcome, Outcome) {
    let web = app
        .post(format!("/boxes/{}/pairing", lena.machine))
        .with_cookies_from(&lena.browser)
        .await;
    let api = post(
        app,
        &lena.token,
        &format!("/api/cli/boxes/{}/pairing", lena.machine),
        json!({}),
    )
    .await;

    (Outcome::of_web(&web), Outcome::of_api(&api))
}

fn unavailable() -> Value {
    json!({ "status": 503, "body": {} })
}

#[laravel::test(app = live_kitchen)]
async fn while_github_is_down_inside_the_ceiling_the_browser_and_sc_both_hand_out_a_pairing_link(
    app: Application,
) -> laravel::Result<()> {
    let answer: Answer = Arc::new(Mutex::new(member()));
    let _http = github(&answer);
    app_on_the_organization().await?;
    let lena = lena_with_a_box(&app).await?;

    *answer.lock().unwrap() = unavailable();
    app.travel(6.minutes());

    // The second round is inside the minute after a failed ask, in which GitHub is not asked.
    for _ in 0..2 {
        assert_eq!(
            asks_for_a_pairing_link(&app, &lena).await,
            (Outcome::Allowed, Outcome::Allowed)
        );
    }

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn while_github_is_down_past_the_ceiling_the_browser_and_sc_both_refuse_and_revoke_nothing(
    app: Application,
) -> laravel::Result<()> {
    let answer: Answer = Arc::new(Mutex::new(member()));
    let _http = github(&answer);
    app_on_the_organization().await?;
    let lena = lena_with_a_box(&app).await?;

    *answer.lock().unwrap() = unavailable();
    update!(User::query().filter(User::login.eq("lena")) {
        membership_confirmed_at: laravel::time::Timestamp::from(laravel::now()) - 25.hours(),
    })
    .await?;

    assert_eq!(
        asks_for_a_pairing_link(&app, &lena).await,
        (Outcome::Forbidden, Outcome::Forbidden)
    );
    app.assert_database_count("cli_tokens", 1).await;

    Ok(())
}

/// A Kitchen without an App that reads members: only lena's own token can ask, and a no to it is
/// no proof that she left. Both ways onto the Box refuse her, and her sign-ins stay.
#[laravel::test(app = live_kitchen)]
async fn a_no_to_the_persons_own_token_refuses_the_pairing_link_in_the_browser_and_in_sc_alike(
    app: Application,
) -> laravel::Result<()> {
    let answer: Answer = Arc::new(Mutex::new(member()));
    let _http = github(&answer);
    let lena = lena_with_a_box(&app).await?;

    *answer.lock().unwrap() = json!({ "status": 404, "body": { "message": "Not Found" } });
    app.travel(6.minutes());

    assert_eq!(
        asks_for_a_pairing_link(&app, &lena).await,
        (Outcome::NotFound, Outcome::NotFound)
    );
    app.assert_database_count("cli_tokens", 1).await;
    get(&app, &lena.token, "/api/cli/me").await.assert_ok();

    Ok(())
}

/// What GitHub answers a token whose grant the person revoked.
fn bad_credentials() -> Value {
    json!({ "status": 401, "body": { "message": "Bad credentials" } })
}

/// What GitHub answers a token that used up its hourly requests, which its person can do.
fn rate_limited() -> Value {
    json!({
        "status": 403,
        "headers": { "x-ratelimit-remaining": "0" },
        "body": { "message": "API rate limit exceeded for user ID 6161." },
    })
}

/// No response arrives: the fake fails the connection.
fn unreachable() -> Value {
    json!({ "status": 0 })
}

/// A Kitchen without an App that reads members, six minutes after lena's last yes, so her own
/// token is asked about her membership. She launched the Box, so nothing asks about the
/// repository. `said` is what GitHub then answers to her token.
async fn six_minutes_after_the_last_yes_github_says(
    app: &Application,
    said: Value,
) -> laravel::Result<(Outcome, Outcome)> {
    let answer: Answer = Arc::new(Mutex::new(member()));
    let _http = github(&answer);
    let lena = lena_with_a_box(app).await?;

    *answer.lock().unwrap() = said;
    app.travel(6.minutes());
    let outcomes = asks_for_a_pairing_link(app, &lena).await;
    app.assert_database_count("cli_tokens", 1).await;

    Ok(outcomes)
}

/// A person can make their own token fail: they revoke the Kitchen's grant on GitHub. That is
/// not "GitHub could not be asked", so the last yes does not count for the ceiling.
#[laravel::test(app = live_kitchen)]
async fn a_launcher_whose_own_token_github_rejects_gets_a_trip_through_github_and_no_pairing_link(
    app: Application,
) -> laravel::Result<()> {
    assert_eq!(
        six_minutes_after_the_last_yes_github_says(&app, bad_credentials()).await?,
        (Outcome::NeedsGitHub, Outcome::NeedsGitHub)
    );

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_launcher_whose_own_token_is_rate_limited_gets_a_trip_through_github_and_no_pairing_link(
    app: Application,
) -> laravel::Result<()> {
    assert_eq!(
        six_minutes_after_the_last_yes_github_says(&app, rate_limited()).await?,
        (Outcome::NeedsGitHub, Outcome::NeedsGitHub)
    );

    Ok(())
}

/// What no person can bring on keeps the ceiling, also where their own token asks.
#[laravel::test(app = live_kitchen)]
async fn a_server_error_to_the_persons_own_token_keeps_the_pairing_link_inside_the_ceiling(
    app: Application,
) -> laravel::Result<()> {
    assert_eq!(
        six_minutes_after_the_last_yes_github_says(&app, unavailable()).await?,
        (Outcome::Allowed, Outcome::Allowed)
    );

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_failed_connection_for_the_persons_own_token_keeps_the_pairing_link_inside_the_ceiling(
    app: Application,
) -> laravel::Result<()> {
    assert_eq!(
        six_minutes_after_the_last_yes_github_says(&app, unreachable()).await?,
        (Outcome::Allowed, Outcome::Allowed)
    );

    Ok(())
}
