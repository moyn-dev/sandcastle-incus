//! `POST /api/github-token`: a Box renews the Kitchen's installation token with the secret its
//! Launch gave it (#296). A Box never holds a person's token, so nothing here renews one.

mod support;

use app::actions::github;
use app::models::{BoxAccess, BoxRecord, User};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use support::github_app::*;

const SECRET: &str = "kitchen_box_TheBoxsOwnRenewalSecret0123456789";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", "e2e-shared-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .create()
}

/// A Kitchen with its own GitHub App, as `support::github_app::installed` stores it.
fn app_kitchen() -> Application {
    app::testing::configure()
        .with_envs([("KITCHEN_GITHUB_ORG", "moyn-dev")])
        .create()
}

fn hash(secret: &str) -> String {
    Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// bob, confirmed a member just now, so a renewal asks GitHub nothing about him.
async fn bob() -> laravel::Result<User> {
    create!(User::factory() {
        login: "bob",
        membership_confirmed_at: laravel::now(),
    })
    .await
}

/// A Box of bob's for `repo`, whose last Launch gave it `secret`.
async fn launched(user: &User, repo: &str, secret: &str, access: BoxAccess) -> laravel::Result<BoxRecord> {
    create!(BoxRecord {
        machine: format!("bob-{repo}"),
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
        github_renewal_hash: hash(secret),
        github_access: access,
    })
    .await
}

#[laravel::test(app = simulated_app)]
async fn a_box_renews_its_token_with_its_renewal_secret(app: Application) -> laravel::Result<()> {
    let github = client::fake().prevent_stray_requests();
    app.freeze_time();
    let now = laravel::now().timestamp().as_second();
    launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;

    // A Box has no session and no CSRF token.
    let answer = app.post("/api/github-token").form([("secret", SECRET)]).await;

    answer.assert_ok();
    let text = answer.text();
    let (token, rest) = text
        .strip_prefix("access_token=")
        .and_then(|rest| rest.split_once('\n'))
        .expect("the first line is the token");
    assert!(token.starts_with("ghs_") && token.len() == 40, "{text}");
    assert_eq!(rest, format!("expires_at={}\n", now + 3600));
    github.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_wrong_secret_gets_no_token(app: Application) -> laravel::Result<()> {
    launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;

    for wrong in [
        "kitchen_box_SomeoneElsesGuess0123456789".to_owned(),
        SECRET.to_ascii_lowercase(),
        hash(SECRET),
    ] {
        app.post("/api/github-token")
            .form([("secret", wrong.as_str())])
            .await
            .assert_forbidden()
            .assert_see("The Kitchen knows no Box with this renewal secret.")
            .assert_dont_see("ghs_");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_secret_of_a_deleted_box_gets_no_token(app: Application) -> laravel::Result<()> {
    let record = launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;
    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_ok();

    BoxRecord::query().filter(BoxRecord::id.eq(record.id)).delete().await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_forbidden()
        .assert_dont_see("ghs_");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_secret_of_the_launch_before_gets_no_token(app: Application) -> laravel::Result<()> {
    let record = launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;

    // A Launch of the same Box binds a new secret in place of the old one.
    let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
    update!(boxes {
        github_renewal_hash: hash("kitchen_box_TheNextLaunchsSecret0123456789"),
    })
    .await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_forbidden();
    app.post("/api/github-token")
        .form([("secret", "kitchen_box_TheNextLaunchsSecret0123456789")])
        .await
        .assert_ok();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launcher_who_left_the_organization_gets_their_box_no_token(app: Application) -> laravel::Result<()> {
    launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;
    // The answer noted at sign-in is older than the bound, so the Kitchen asks again.
    app.travel(6.minutes());
    github::set_simulated_member("bob", false).await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_forbidden()
        .assert_see("no longer a member of the organization")
        .assert_dont_see("ghs_");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_launched_before_with_a_refresh_token_is_told_to_launch_again(app: Application) {
    let github = client::fake().prevent_stray_requests();

    app.post("/api/github-token")
        .form([("refresh_token", "ghr_TheLaunchersRefreshToken")])
        .await
        .assert_status(410)
        .assert_see("Launch the Box again");

    github.assert_nothing_sent();
}

#[laravel::test(app = simulated_app)]
async fn a_request_without_a_secret_gets_the_usage(app: Application) {
    let github = client::fake().prevent_stray_requests();

    app.post("/api/github-token").await.assert_status(400);
    app.post("/api/github-token")
        .form([("secret", "")])
        .await
        .assert_status(400);
    app.post("/api/github-token")
        .form([("secret", "x".repeat(5000).as_str())])
        .await
        .assert_status(413);
    app.get("/api/github-token").await.assert_status(405);

    github.assert_nothing_sent();
}

#[laravel::test(app = simulated_app)]
async fn renewals_are_throttled(app: Application) {
    for _ in 0..30 {
        app.post("/api/github-token").await.assert_status(400);
    }

    app.post("/api/github-token").await.assert_status(429);
}

#[laravel::test(app = app_kitchen)]
async fn a_secret_yields_a_token_for_its_own_boxs_repository_alone(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(MINT_PATH, minted(box_write()))
        .prevent_stray_requests();
    installed(granted()).await?;
    let bob = bob().await?;
    launched(&bob, "kitchen", SECRET, BoxAccess::Write).await?;
    launched(
        &bob,
        "widgets",
        "kitchen_box_TheWidgetsBoxsSecret0123456789",
        BoxAccess::Write,
    )
    .await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_ok()
        .assert_see(&format!("access_token={BOX_TOKEN}\nexpires_at=4070908800\n"));

    http.assert_sent(|request| is_box_mint(request, "kitchen", &box_write()));
    http.assert_not_sent(|request| is_box_mint(request, "widgets", &box_write()));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_box_launched_by_a_reader_gets_a_token_that_only_reads(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(MINT_PATH, minted(box_read()))
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", SECRET, BoxAccess::Read).await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_ok();

    http.assert_sent(|request| is_box_mint(request, "kitchen", &box_read()));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_permission_not_granted_gives_no_token_and_says_what_to_accept(app: Application) -> laravel::Result<()> {
    let narrowed = json!({ "contents": "write", "issues": "read", "members": "read", "metadata": "read", "pull_requests": "write" });
    let http = client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": narrowed, "suspended_at": null }]),
        )
        .prevent_stray_requests();
    installed(narrowed.clone()).await?;
    launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_status(503)
        .assert_see("has not granted issues: write, which a Box needs.")
        .assert_see("https://github.com/organizations/moyn-dev/settings/installations/77");

    // GitHub was asked once more about the installation before the refusal, and no token was minted.
    http.assert_sent(|request| request.url().contains("/app/installations?"));
    http.assert_not_sent(|request| request.url().ends_with("/access_tokens"));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_token_github_narrowed_is_not_handed_out(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            MINT_PATH,
            minted(json!({ "contents": "read", "issues": "write", "metadata": "read", "pull_requests": "write" })),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_status(503)
        .assert_see("has not granted contents: write")
        .assert_dont_see(BOX_TOKEN);

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_kitchen_without_its_own_app_hands_a_box_no_token(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    launched(&bob().await?, "kitchen", SECRET, BoxAccess::Write).await?;

    app.post("/api/github-token")
        .form([("secret", SECRET)])
        .await
        .assert_status(503)
        .assert_see("This Kitchen has no GitHub App of its own.");
    http.assert_nothing_sent();

    Ok(())
}
