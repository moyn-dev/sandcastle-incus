//! A person's GitHub grant (#409): kept at sign-in in `launcher` mode, refreshed with GitHub one
//! at a time per person, and forgotten when the person signs out or is cut off.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::actions::box_github;
use app::actions::github_grant::{self, GrantRefused};
use app::models::{BoxRecord, GitHubGrant, User};
use laravel::auth::social::Token;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::json;
use support::cli::*;

const OLD: &str = "ghu_OldUserToken1234567890abcdefghijklmn";
const OLD_REFRESH: &str = "ghr_OldRefreshToken1234567890abcdefghijklmnopqrstuvwxyz";
const SIGNED_IN: &str = "ghu_SignedInAgain1234567890abcdefghijkl";
const REFRESH_PATH: &str = "github.com/login/oauth/access_token";

fn launcher_app() -> Application {
    kitchen()
        .with_envs([("KITCHEN_BOX_TOKEN", "launcher"), ("KITCHEN_ADMINS", "ada")])
        .create()
}

/// GitHub itself, faked: the Kitchen signs people in with a client given at deploy.
fn live_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_BOX_TOKEN", "launcher"),
        ])
        .create()
}

/// Lena, confirmed a member just now, so a renewal asks GitHub nothing about her membership.
async fn lena() -> laravel::Result<User> {
    create!(User {
        github_id: 4242_u64,
        login: "lena",
        membership_confirmed_at: laravel::now(),
    })
    .await
}

/// A Box of Lena's that a launcher-mode Launch made: its renewal secret.
async fn lenas_box(lena: &User, number: u64) -> laravel::Result<String> {
    let record = create!(BoxRecord {
        machine: format!("lena-kitchen-{number}"),
        user_id: lena.id,
        owner: ORG,
        repo: "kitchen",
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        launched_at: laravel::now(),
    })
    .await?;
    box_github::note_launcher_token(&record).await?;

    Ok(box_github::offer(&record, 4711).await?.as_str().to_owned())
}

fn token(access: &str, refresh: &str, ends_in: laravel::time::Span) -> Token {
    Token {
        access: access.to_owned(),
        refresh: Some(refresh.to_owned()),
        expires_at: Some(Timestamp::from(laravel::now()) + ends_in),
        scopes: Vec::new(),
    }
}

/// GitHub's refresh endpoint, which hands out a new pair each time and counts the refreshes.
fn github_refreshes(count: &Arc<AtomicUsize>) -> client::HttpFake {
    let count = count.clone();
    client::fake().with(REFRESH_PATH, move |_: &Request| {
        let n = count.fetch_add(1, Ordering::SeqCst) + 1;
        json!({
            "access_token": format!("ghu_Refreshed{n}abcdefghijklmnopqrstuvwxyz0123"),
            "expires_in": 28800,
            "refresh_token": format!("ghr_Refreshed{n}abcdefghijklmnopqrstuvwxyz0123456789"),
            "refresh_token_expires_in": 15_897_600,
            "token_type": "bearer",
            "scope": "",
        })
    })
}

async fn granted(user: &User) -> laravel::Result<String> {
    match github_grant::current(user).await? {
        Ok(token) => Ok(token.secret().to_owned()),
        Err(refused) => panic!("no token: {refused:?}"),
    }
}

#[laravel::test(app = live_app)]
async fn a_grant_that_ends_later_is_handed_as_it_is(_app: Application) -> laravel::Result<()> {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let http = github_refreshes(&refreshes);
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 8.hours())).await?;

    assert_eq!(granted(&lena).await?, OLD);
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_grant_near_its_end_is_refreshed_once_and_the_new_pair_kept(app: Application) -> laravel::Result<()> {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let http = github_refreshes(&refreshes);
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 8.hours())).await?;
    app.travel(471.minutes());

    let first = granted(&lena).await?;
    assert_eq!(first, "ghu_Refreshed1abcdefghijklmnopqrstuvwxyz0123");
    assert_eq!(granted(&lena).await?, first);
    http.assert_sent_count(1);
    http.assert_sent(|request| {
        let form = request.data();
        request.url().ends_with(REFRESH_PATH)
            && form["grant_type"] == "refresh_token"
            && form["refresh_token"] == OLD_REFRESH
            && form["client_id"] == "Iv23-kitchen"
            && form["client_secret"] == "kitchen-secret"
    });
    let grant = github_grant::read(lena.id).await?.expect("a grant");
    assert_eq!(
        grant.refresh_token.as_str(),
        "ghr_Refreshed1abcdefghijklmnopqrstuvwxyz0123456789"
    );
    assert!(grant.refresh_expires_at.is_some());

    Ok(())
}

#[laravel::test(app = live_app)]
async fn two_renewals_at_once_cause_one_refresh_and_get_the_same_token(app: Application) -> laravel::Result<()> {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let http = github_refreshes(&refreshes);
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 5.minutes())).await?;

    let (one, other) = tokio::join!(github_grant::current(&lena), github_grant::current(&lena));
    let (one, other) = (one?.expect("a token"), other?.expect("a token"));

    assert_eq!(one.secret(), other.secret());
    assert_eq!(one.secret(), "ghu_Refreshed1abcdefghijklmnopqrstuvwxyz0123");
    http.assert_sent_count(1);
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    app.assert_database_count("github_grants", 1).await;

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_refresh_that_a_sign_in_overtook_reads_again(_app: Application) -> laravel::Result<()> {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let http = github_refreshes(&refreshes);
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 5.minutes())).await?;
    let read = github_grant::read(lena.id).await?.expect("a grant");

    // Lena signs in while the refresh asks GitHub.
    github_grant::keep(&lena, &token(SIGNED_IN, "ghr_SignedInAgain1234567890", 8.hours())).await?;
    assert!(
        github_grant::refresh_as_read(&read).await?.is_none(),
        "the refresh lost"
    );

    assert_eq!(granted(&lena).await?, SIGNED_IN);
    http.assert_sent_count(1);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_refresh_of_a_forgotten_grant_does_not_write_over_the_next_sign_in(_app: Application) -> laravel::Result<()> {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let _http = github_refreshes(&refreshes);
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 5.minutes())).await?;
    let read = github_grant::read(lena.id).await?.expect("a grant");

    // Lena signs out and in again while the refresh asks GitHub.
    github_grant::forget(lena.id).await?;
    github_grant::keep(&lena, &token(SIGNED_IN, "ghr_SignedInAgain1234567890", 8.hours())).await?;

    assert!(github_grant::refresh_as_read(&read).await?.is_none());
    assert_eq!(granted(&lena).await?, SIGNED_IN);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_refresh_token_github_ended_forgets_the_grant(app: Application) -> laravel::Result<()> {
    let http = client::fake().with(
        REFRESH_PATH,
        json!({ "error": "bad_refresh_token", "error_description": "The refresh token passed is incorrect or expired." }),
    );
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 5.minutes())).await?;

    assert_eq!(github_grant::current(&lena).await?.unwrap_err(), GrantRefused::Gone);
    app.assert_database_count("github_grants", 0).await;
    assert_eq!(github_grant::current(&lena).await?.unwrap_err(), GrantRefused::Gone);
    http.assert_sent_count(1);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_refresh_github_does_not_answer_keeps_the_grant_and_hands_no_ended_token(
    app: Application,
) -> laravel::Result<()> {
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 5.minutes())).await?;

    for answer in [client::FakeHandler::from(502), client::failed_connection()] {
        let _http = client::fake().with(REFRESH_PATH, answer);
        assert_eq!(
            github_grant::current(&lena).await?.unwrap_err(),
            GrantRefused::GitHubFailed
        );
        app.assert_database_count("github_grants", 1).await;
    }

    Ok(())
}

#[laravel::test(app = live_app)]
async fn no_token_of_a_grant_is_in_its_debug_output(_app: Application) -> laravel::Result<()> {
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 8.hours())).await?;

    let grant = github_grant::read(lena.id).await?.expect("a grant");
    let token = github_grant::current(&lena).await?.expect("a token");
    for shown in [format!("{grant:?}"), format!("{token:?}")] {
        assert!(!shown.contains(OLD) && !shown.contains(OLD_REFRESH), "{shown}");
    }

    Ok(())
}

async fn the_grant_of(login: &str) -> laravel::Result<Option<GitHubGrant>> {
    github_grant::read(user(login).await?.id).await
}

#[laravel::test(app = launcher_app)]
async fn a_sign_in_keeps_a_simulated_user_token_as_the_grant(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("lena")).await;

    let grant = the_grant_of("lena").await?.expect("a grant");
    assert!(grant.access_token.starts_with("ghu_") && grant.access_token.len() == 40);
    assert!(grant.refresh_token.starts_with("ghr_"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_app_kitchen_keeps_no_grant(app: Application) -> laravel::Result<()> {
    cli_token(&app, &Person::new("lena")).await;

    app.assert_database_count("github_grants", 0).await;

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn approving_a_cli_sign_in_keeps_a_grant(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("lena")).await;
    github_grant::forget(user("lena").await?.id).await?;

    cli_token_approved_by(&app, &browser).await;

    assert!(the_grant_of("lena").await?.is_some());

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn signing_out_forgets_the_grant(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("lena")).await;
    assert!(the_grant_of("lena").await?.is_some());

    app.post("/sign-out")
        .with_cookies_from(&browser)
        .await
        .assert_redirect();

    assert!(the_grant_of("lena").await?.is_none());

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn signing_sc_out_forgets_the_grant(app: Application) -> laravel::Result<()> {
    let token = cli_token(&app, &Person::new("lena")).await;
    assert!(the_grant_of("lena").await?.is_some());

    delete(&app, &token, "/api/cli/token").await.assert_no_content();

    assert!(the_grant_of("lena").await?.is_none());

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn an_admin_revocation_forgets_the_grant(app: Application) -> laravel::Result<()> {
    let ada = cli_token(&app, &Person::new("ada")).await;
    sign_in(&app, &Person::new("lena")).await;
    assert!(the_grant_of("lena").await?.is_some());

    post(&app, &ada, "/api/cli/admin/revocations", json!({ "login": "lena" }))
        .await
        .assert_ok();

    assert!(the_grant_of("lena").await?.is_none());
    assert!(the_grant_of("ada").await?.is_some());

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_cli_token_unused_for_30_days_forgets_the_grant(app: Application) -> laravel::Result<()> {
    let token = cli_token(&app, &Person::new("lena")).await;
    assert!(the_grant_of("lena").await?.is_some());

    app.travel(31.days());
    get(&app, &token, "/api/cli/me").await.assert_unauthorized();

    app.assert_database_count("cli_tokens", 0).await;
    assert!(the_grant_of("lena").await?.is_none());

    Ok(())
}

#[laravel::test(app = live_app)]
async fn two_boxes_renewing_at_once_cause_one_refresh_at_github(app: Application) -> laravel::Result<()> {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let http = github_refreshes(&refreshes);
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 5.minutes())).await?;
    let one = lenas_box(&lena, 7).await?;
    let other = lenas_box(&lena, 9).await?;

    let (one, other) = tokio::join!(
        async { app.post("/api/github-token").form([("secret", one.as_str())]).await },
        async { app.post("/api/github-token").form([("secret", other.as_str())]).await },
    );

    let (one, other) = (one.assert_ok().text(), other.assert_ok().text());
    assert_eq!(one, other, "both Boxes end with the same token");
    assert!(one.starts_with("access_token=ghu_Refreshed1"), "{one}");
    http.assert_sent_count(1);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_renewal_github_cannot_refresh_for_is_tried_again(app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(REFRESH_PATH, 502);
    let lena = lena().await?;
    github_grant::keep(&lena, &token(OLD, OLD_REFRESH, 5.minutes())).await?;
    let secret = lenas_box(&lena, 7).await?;

    app.post("/api/github-token")
        .form([("secret", secret.as_str())])
        .await
        .assert_status(503)
        .assert_dont_see(OLD);

    Ok(())
}
