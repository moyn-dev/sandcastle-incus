//! `POST /api/github-token`: a Box renews the Kitchen's installation token with the secret its
//! Launch gave it (#296). A Box never holds a person's token, so nothing here renews one.

mod support;

use app::actions::github::RepositoryAccess;
use app::actions::launch::Siblings;
use app::actions::{box_github, github};
use app::models::{BoxRecord, User};
use laravel::db;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::testing::TestResponse;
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

const BOB: u64 = 1001;
const WIDGETS_ID: u64 = 4712;

/// bob, confirmed a member just now, so a renewal asks GitHub nothing about his membership.
async fn bob() -> laravel::Result<User> {
    create!(User::factory() {
        login: "bob",
        github_id: BOB,
        membership_confirmed_at: laravel::now(),
    })
    .await
}

/// A Box of bob's for `repo`, which GitHub knew as `id` at its last Launch, and which that
/// Launch gave `secret`.
async fn launched(user: &User, repo: &str, id: u64, secret: &str) -> laravel::Result<BoxRecord> {
    create!(BoxRecord {
        machine: format!("bob-{repo}"),
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
        github_renewal_hash: hash(secret),
        github_repository_id: id,
    })
    .await
}

/// bob's Box for `moyn-dev/kitchen`, with simulated GitHub knowing that bob may write there.
async fn simulated_box(secret: &str) -> laravel::Result<BoxRecord> {
    github::set_simulated_access("bob", &"moyn-dev/kitchen".parse()?, RepositoryAccess::Write).await?;

    launched(&bob().await?, "kitchen", REPOSITORY_ID, secret).await
}

/// GitHub as a renewal finds it: it mints what the App asks for `moyn-dev/kitchen`, and says
/// that bob has `permission` there.
fn github_where_bob_has(permission: &str) -> client::HttpFake {
    client::fake()
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with(PERMISSION_PATH, may(permission, "bob", BOB))
        .prevent_stray_requests()
}

fn asks_for_contents(request: &client::Request) -> bool {
    let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();

    request.url().ends_with("/access_tokens") && body["permissions"].get("contents").is_some()
}

async fn renew(app: &Application) -> TestResponse {
    app.post("/api/github-token").form([("secret", SECRET)]).await
}

#[laravel::test(app = simulated_app)]
async fn a_box_renews_its_token_with_its_renewal_secret(app: Application) -> laravel::Result<()> {
    let github = client::fake().prevent_stray_requests();
    app.freeze_time();
    let now = laravel::now().timestamp().as_second();
    simulated_box(SECRET).await?;

    // A Box has no session and no CSRF token.
    let answer = renew(&app).await;

    answer.assert_ok();
    let text = answer.text();
    let (token, rest) = text
        .strip_prefix("access_token=")
        .and_then(|rest| rest.split_once('\n'))
        .expect("the first line is the token");
    assert!(
        token.starts_with("ghs_") && !token.contains(char::is_whitespace),
        "{text}"
    );
    assert_eq!(rest, format!("expires_at={}\n", now + 3600));
    github.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_wrong_secret_gets_no_token(app: Application) -> laravel::Result<()> {
    simulated_box(SECRET).await?;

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
    let record = simulated_box(SECRET).await?;
    renew(&app).await.assert_ok();

    BoxRecord::query().filter(BoxRecord::id.eq(record.id)).delete().await?;

    renew(&app).await.assert_forbidden().assert_dont_see("ghs_");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_secret_of_the_launch_before_gets_no_token(app: Application) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;

    // A Launch of the same Box puts a new secret in the place of the old one.
    let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
    update!(boxes {
        github_renewal_hash: hash("kitchen_box_TheNextLaunchsSecret0123456789"),
    })
    .await?;

    renew(&app).await.assert_forbidden();
    app.post("/api/github-token")
        .form([("secret", "kitchen_box_TheNextLaunchsSecret0123456789")])
        .await
        .assert_ok();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launcher_who_left_the_organization_gets_their_box_no_token(app: Application) -> laravel::Result<()> {
    simulated_box(SECRET).await?;
    // The answer noted at sign-in is older than the bound, so the Kitchen asks again.
    app.travel(6.minutes());
    github::set_simulated_member("bob", false).await?;

    renew(&app)
        .await
        .assert_forbidden()
        .assert_see("no longer a member of the organization")
        .assert_dont_see("ghs_");

    Ok(())
}

/// GitHub as a renewal finds it during an outage of the members API: bob may write to
/// `moyn-dev/kitchen`, and nothing says whether he is still a member.
fn github_that_cannot_say_whether_bob_is_a_member() -> client::HttpFake {
    let mints_for_the_box = mints(REPOSITORY_ID, "moyn-dev/kitchen");

    client::fake()
        .with(MINT_PATH, move |request: &client::Request| {
            let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
            if body.get("repository_ids").is_some() {
                return mints_for_the_box(request);
            }
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_reads_members_0123456789ab", "expires_at": "2099-01-01T00:00:00Z" }))
        })
        .with(PERMISSION_PATH, may("write", "bob", BOB))
        .with("api.github.com/orgs/moyn-dev/memberships/bob", 503)
        .prevent_stray_requests()
}

/// #341: the last positive answer about the launcher counts for 24 hours while GitHub cannot be
/// asked, and no longer. Nothing is revoked: the Box renews again once GitHub says yes.
#[laravel::test(app = app_kitchen)]
async fn a_launcher_not_confirmed_a_member_for_24_hours_gets_their_box_no_token(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    let http = github_that_cannot_say_whether_bob_is_a_member();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    app.travel((24 * 60 * 60 - 1).seconds());
    renew(&app).await.assert_ok().assert_see("access_token=ghs_");
    http.assert_sent(|request| request.url().ends_with("/orgs/moyn-dev/memberships/bob"));
    let minted = http.sent().iter().filter(|request| asks_for_contents(request)).count();

    app.travel(1.second());
    renew(&app)
        .await
        .assert_forbidden()
        .assert_see("The Kitchen could not confirm for 24 hours that bob is still a member of the organization")
        .assert_dont_see("ghs_");
    assert_eq!(
        http.sent().iter().filter(|request| asks_for_contents(request)).count(),
        minted,
        "no token is minted for a Box whose launcher is not confirmed"
    );
    app.assert_database_has("boxes", json!({ "github_renewal_hash": hash(SECRET) }))
        .await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn simulated_github_is_asked_at_every_renewal_what_the_launcher_may_do(app: Application) -> laravel::Result<()> {
    simulated_box(SECRET).await?;
    renew(&app).await.assert_ok();

    github::set_simulated_access("bob", &"moyn-dev/kitchen".parse()?, RepositoryAccess::None).await?;

    renew(&app)
        .await
        .assert_forbidden()
        .assert_see("bob can no longer read moyn-dev/kitchen")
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
    let http = github_where_bob_has("write");
    installed(granted()).await?;
    let bob = bob().await?;
    launched(&bob, "kitchen", REPOSITORY_ID, SECRET).await?;
    launched(
        &bob,
        "widgets",
        WIDGETS_ID,
        "kitchen_box_TheWidgetsBoxsSecret0123456789",
    )
    .await?;

    renew(&app)
        .await
        .assert_ok()
        .assert_see(&format!("access_token={BOX_TOKEN}\nexpires_at=4070908800\n"));

    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));
    http.assert_not_sent(|request| {
        let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
        request.url().ends_with("/access_tokens") && body["repository_ids"] != json!([REPOSITORY_ID])
    });

    Ok(())
}

/// The reviewer's finding 1: the access a Launch found is not the access of today.
#[laravel::test(app = app_kitchen)]
async fn a_launcher_who_can_only_read_now_gets_a_token_that_only_reads(app: Application) -> laravel::Result<()> {
    let http = github_where_bob_has("read");
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app).await.assert_ok();

    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_read()));
    http.assert_not_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn an_admin_of_the_repository_gets_the_write_set_and_no_more(app: Application) -> laravel::Result<()> {
    let http = github_where_bob_has("admin");
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app).await.assert_ok();

    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn an_installation_without_packages_renews_without_them(app: Application) -> laravel::Result<()> {
    let http = github_where_bob_has("write");
    installed(without_packages(granted())).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app).await.assert_ok();

    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &without_packages(box_write())));
    http.assert_not_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_box_whose_file_says_no_packages_renews_without_them(app: Application) -> laravel::Result<()> {
    let http = github_where_bob_has("write");
    installed(granted()).await?;
    let record = launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        github_packages: Some("none".to_owned())
    })
    .await?;

    renew(&app).await.assert_ok();

    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &without_packages(box_write())));
    http.assert_not_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_box_whose_file_asks_for_packages_gets_none_where_they_are_not_granted(
    app: Application,
) -> laravel::Result<()> {
    let http = github_where_bob_has("write");
    installed(without_packages(granted())).await?;
    let record = launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        github_packages: Some("read".to_owned())
    })
    .await?;

    let refused = renew(&app).await;
    assert!(
        !refused.status().is_success(),
        "a renewal that needs packages: read gives no token without it"
    );
    http.assert_not_sent(|request| is_box_mint(request, REPOSITORY_ID, &without_packages(box_write())));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_launcher_removed_from_the_repository_gets_no_token(app: Application) -> laravel::Result<()> {
    let http = github_where_bob_has("none");
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_forbidden()
        .assert_see("bob can no longer read moyn-dev/kitchen")
        .assert_dont_see("ghs_");

    http.assert_not_sent(asks_for_contents);

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn the_launchers_access_is_asked_with_the_apps_own_token_for_metadata_alone(
    app: Application,
) -> laravel::Result<()> {
    let http = client::fake()
        .with(MINT_PATH, |request: &client::Request| {
            let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
            let token = if body["permissions"] == json!({ "metadata": "read" }) {
                "ghs_TheAppsTokenToAskWith0123456789abcdef"
            } else {
                BOX_TOKEN
            };
            minted_as(token, body["permissions"].clone(), REPOSITORY_ID, "moyn-dev/kitchen")
        })
        .with(PERMISSION_PATH, may("write", "bob", BOB))
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_ok()
        .assert_see(&format!("access_token={BOX_TOKEN}\n"))
        .assert_dont_see("ghs_TheAppsTokenToAskWith");

    http.assert_sent(|request| {
        request.url().ends_with("/collaborators/bob/permission")
            && request.header("authorization") == Some("Bearer ghs_TheAppsTokenToAskWith0123456789abcdef")
    });
    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &json!({ "metadata": "read" })));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn an_answer_github_does_not_give_is_never_an_allow(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    let failures: [client::FakeHandler; 4] = [
        500.into(),
        client::response().status(403).header("retry-after", "60").into(),
        client::failed_connection(),
        may("owner", "bob", BOB).into(),
    ];
    for failure in failures {
        let http = client::fake()
            .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
            .with(PERMISSION_PATH, failure)
            .prevent_stray_requests();

        renew(&app)
            .await
            .assert_status(503)
            .assert_see("The Kitchen could not ask GitHub")
            .assert_dont_see("ghs_");

        http.assert_not_sent(asks_for_contents);
    }

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_launcher_who_renamed_their_account_is_asked_about_by_their_new_login(
    app: Application,
) -> laravel::Result<()> {
    let http = client::fake()
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        // The login bob is another account's now.
        .with(PERMISSION_PATH, may("none", "bob", 2002))
        .with("api.github.com/user/1001", json!({ "login": "robert", "id": BOB }))
        .with(
            "api.github.com/repos/moyn-dev/kitchen/collaborators/robert/permission",
            may("write", "robert", BOB),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app).await.assert_ok();

    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));

    Ok(())
}

/// The reviewer's finding 2: the Box is for the repository GitHub knew by this id, whatever it
/// is called now, and for no other that took its name.
#[laravel::test(app = app_kitchen)]
async fn a_repository_created_again_under_the_same_name_gets_no_token(app: Application) -> laravel::Result<()> {
    // moyn-dev/kitchen was deleted and created again: GitHub knows it by a new id.
    let http = client::fake()
        .with(MINT_PATH, mints(9999, "moyn-dev/kitchen"))
        .with(PERMISSION_PATH, may("write", "bob", BOB))
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": granted(), "suspended_at": null }]),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_forbidden()
        .assert_see("is no longer the repository this Box was launched for")
        .assert_dont_see("ghs_");

    http.assert_not_sent(|request| {
        let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
        body.get("repositories").is_some()
    });

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_renamed_repository_keeps_its_token(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/galley"))
        .with(
            "api.github.com/repos/moyn-dev/galley/collaborators/bob/permission",
            may("write", "bob", BOB),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_ok()
        .assert_see(&format!("access_token={BOX_TOKEN}\n"));

    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_token_github_minted_for_another_repository_is_not_handed_out(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    for repositories in [
        json!([{ "id": 9999, "full_name": "moyn-dev/kitchen" }]),
        json!([{ "id": REPOSITORY_ID, "full_name": "moyn-dev/kitchen" }, { "id": 9999, "full_name": "moyn-dev/widgets" }]),
        json!([]),
        json!(null),
    ] {
        let _http = client::fake()
            .with(MINT_PATH, move |request: &client::Request| {
                let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
                // The token to ask with is as it should be; the Box's own is not.
                let named = if body["permissions"].get("contents").is_some() {
                    repositories.clone()
                } else {
                    json!([{ "id": REPOSITORY_ID, "full_name": "moyn-dev/kitchen" }])
                };
                client::response().status(201).json(json!({
                    "token": BOX_TOKEN,
                    "expires_at": "2099-01-01T00:00:00Z",
                    "permissions": body["permissions"],
                    "repositories": named,
                }))
            })
            .with(PERMISSION_PATH, may("write", "bob", BOB))
            .prevent_stray_requests();

        renew(&app).await.assert_status(503).assert_dont_see("ghs_");
    }

    Ok(())
}

/// The reviewer's finding 3: GitHub's installation tokens are `ghs_<app id>_<JWT>` since 2026.
#[laravel::test(app = app_kitchen)]
async fn a_token_in_either_of_githubs_formats_is_handed_on_whole(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    for token in [BOX_TOKEN.to_owned(), stateless_token()] {
        let minted = token.clone();
        let _http = client::fake()
            .with(MINT_PATH, move |request: &client::Request| {
                let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
                minted_as(&minted, body["permissions"].clone(), REPOSITORY_ID, "moyn-dev/kitchen")
            })
            .with(PERMISSION_PATH, may("write", "bob", BOB))
            .prevent_stray_requests();

        let answer = renew(&app).await;

        answer.assert_ok();
        assert_eq!(answer.text(), format!("access_token={token}\nexpires_at=4070908800\n"));
    }

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn an_answer_that_is_no_token_is_not_handed_to_a_box(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    for not_a_token in [
        "",
        "<html>Bad Gateway</html>",
        "ghs_two words",
        "ghs_a\nexpires_at=9999999999",
    ] {
        let _http = client::fake()
            .with(MINT_PATH, move |request: &client::Request| {
                let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
                minted_as(
                    not_a_token,
                    body["permissions"].clone(),
                    REPOSITORY_ID,
                    "moyn-dev/kitchen",
                )
            })
            .with(PERMISSION_PATH, may("write", "bob", BOB))
            .prevent_stray_requests();

        renew(&app).await.assert_status(503).assert_dont_see("access_token=");
    }

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_permission_not_granted_gives_no_token_and_says_what_to_accept(app: Application) -> laravel::Result<()> {
    let narrowed = json!({ "contents": "write", "issues": "read", "members": "read", "metadata": "read", "pull_requests": "write" });
    let http = client::fake()
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with(PERMISSION_PATH, may("write", "bob", BOB))
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": narrowed, "suspended_at": null }]),
        )
        .prevent_stray_requests();
    installed(narrowed.clone()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_status(503)
        .assert_see("has not granted issues: write, which a Box needs.")
        .assert_see("https://github.com/organizations/moyn-dev/settings/installations/77");

    // GitHub was asked once more about the installation before the refusal, and no token for a
    // Box was minted.
    http.assert_sent(|request| request.url().contains("/app/installations?"));
    http.assert_not_sent(asks_for_contents);

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_token_github_narrowed_is_not_handed_out(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(MINT_PATH, |request: &client::Request| {
            let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
            let given = if body["permissions"].get("contents").is_some() {
                json!({ "contents": "read", "issues": "write", "metadata": "read", "pull_requests": "write" })
            } else {
                body["permissions"].clone()
            };
            minted_as(BOX_TOKEN, given, REPOSITORY_ID, "moyn-dev/kitchen")
        })
        .with(PERMISSION_PATH, may("write", "bob", BOB))
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_status(503)
        .assert_see("has not granted contents: write")
        .assert_dont_see(BOX_TOKEN);

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_kitchen_without_its_own_app_hands_a_box_no_token(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_status(503)
        .assert_see("This Kitchen has no GitHub App of its own.");
    http.assert_nothing_sent();

    Ok(())
}

/// A Box whose Launch offered `next` beside the secret the Box holds.
async fn offered(record: &BoxRecord, next: &str) -> laravel::Result<()> {
    let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
    update!(boxes {
        github_renewal_next_hash: hash(next),
    })
    .await?;

    Ok(())
}

const NEXT: &str = "kitchen_box_TheNextLaunchsSecret0123456789";

async fn renew_with(app: &Application, secret: &str) -> TestResponse {
    app.post("/api/github-token").form([("secret", secret)]).await
}

#[laravel::test(app = simulated_app)]
async fn a_renewal_with_the_new_secret_proves_the_box_holds_it_and_ends_the_old_one(
    app: Application,
) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    offered(&record, NEXT).await?;

    // Until the Box proves which one it holds, both renew.
    renew_with(&app, SECRET).await.assert_ok();
    renew_with(&app, NEXT).await.assert_ok();

    renew_with(&app, SECRET)
        .await
        .assert_forbidden()
        .assert_dont_see("ghs_");
    renew_with(&app, NEXT).await.assert_ok();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_renewal_that_gets_no_token_still_proves_which_secret_the_box_holds(app: Application) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    offered(&record, NEXT).await?;
    github::set_simulated_access("bob", &"moyn-dev/kitchen".parse()?, RepositoryAccess::None).await?;

    renew_with(&app, NEXT).await.assert_forbidden();

    github::set_simulated_access("bob", &"moyn-dev/kitchen".parse()?, RepositoryAccess::Write).await?;
    renew_with(&app, SECRET).await.assert_forbidden();
    renew_with(&app, NEXT).await.assert_ok();

    Ok(())
}

/// GitHub's answer about a person names the account it is about. An answer that names none says
/// nothing about the launcher.
#[laravel::test(app = app_kitchen)]
async fn an_answer_about_access_that_names_no_account_is_never_an_allow(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    for answer in [
        json!({ "permission": "write", "user": null }),
        json!({ "permission": "write" }),
        json!({ "permission": "admin", "user": { "login": "bob" } }),
    ] {
        let http = client::fake()
            .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
            .with(PERMISSION_PATH, answer)
            .prevent_stray_requests();

        renew(&app)
            .await
            .assert_status(503)
            .assert_see("The Kitchen could not ask GitHub")
            .assert_dont_see("ghs_");

        http.assert_not_sent(asks_for_contents);
    }

    Ok(())
}

/// The Kitchen hands on only a token it would also remove from a transcript whole.
#[laravel::test(app = app_kitchen)]
async fn a_token_the_kitchen_hands_on_is_one_its_redaction_removes_whole(app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    for (token, handed_on) in [
        ("ghs_9001_abcDEF0123+abcDEF0123/abcDEF0123==".to_owned(), true),
        ("ghs_9001_abc~DEF0123.abcDEF-0123_abcDEF0123".to_owned(), true),
        (stateless_token(), true),
        ("ghs_abcDEF0123abcDEF0123\"abcDEF0123".to_owned(), false),
        ("ghs_abcDEF0123abcDEF0123\\nabcDEF0123".to_owned(), false),
        ("ghs_abcDEF0123abcDEF0123<abcDEF0123".to_owned(), false),
        ("ghs_tooShort".to_owned(), false),
    ] {
        let minted = token.clone();
        let _http = client::fake()
            .with(MINT_PATH, move |request: &client::Request| {
                let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
                minted_as(&minted, body["permissions"].clone(), REPOSITORY_ID, "moyn-dev/kitchen")
            })
            .with(PERMISSION_PATH, may("write", "bob", BOB))
            .prevent_stray_requests();

        let answer = renew(&app).await;

        if handed_on {
            answer.assert_ok();
            assert_eq!(answer.text(), format!("access_token={token}\nexpires_at=4070908800\n"));
            assert_eq!(
                app::actions::redact::redact(&format!("x{token} y")),
                "x[secret] y",
                "{token}"
            );
            // What a page, a job's log and a summary show goes through a `Redactor`.
            assert_eq!(
                app::actions::redact::Redactor::shapes().text(&format!("x{token} y")),
                "x[secret] y",
                "{token}"
            );
        } else {
            answer.assert_status(503).assert_dont_see("access_token=");
        }
    }

    Ok(())
}

/// The record of the installation is stale: it says a permission is granted that the owner has
/// not accepted, so GitHub answers the mint `422`.
#[laravel::test(app = app_kitchen)]
async fn a_stale_installation_record_still_says_which_permission_is_missing(app: Application) -> laravel::Result<()> {
    let narrowed = json!({ "contents": "write", "issues": "read", "members": "read", "metadata": "read", "pull_requests": "write" });
    let _http = client::fake()
        .with(MINT_PATH, |request: &client::Request| {
            let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
            if body["permissions"].get("issues").is_some() {
                return client::response().status(422).json(json!({ "message": "The permissions requested are not granted to this installation." }));
            }
            minted_as(BOX_TOKEN, body["permissions"].clone(), REPOSITORY_ID, "moyn-dev/kitchen")
        })
        .with(PERMISSION_PATH, may("write", "bob", BOB))
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": narrowed, "suspended_at": null }]),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_status(503)
        .assert_see("has not granted issues: write, which a Box needs.");

    Ok(())
}

/// The organization was renamed: the Box's record and the Kitchen's settings still say moyn-dev.
#[laravel::test(app = app_kitchen)]
async fn a_renamed_organization_is_named_as_a_reason_a_box_gets_no_token(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn" }, "repository_selection": "all", "permissions": granted(), "suspended_at": null }]),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    let boxes = app::models::GitHubInstallation::query();
    update!(boxes { account: "moyn" }).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    renew(&app)
        .await
        .assert_forbidden()
        .assert_see("or its organization was renamed")
        .assert_see("Launch the Box again");

    Ok(())
}

/// The Box's record as it is now.
async fn now(record: &BoxRecord) -> laravel::Result<BoxRecord> {
    BoxRecord::find_or_fail(record.id).await
}

/// The third review's finding 1. A Launch read the record, and before it wrote, another Launch
/// of the same Box sent a secret and the Box proved it. The first Launch's write would put the
/// ended secret back and end the one the Box holds.
#[laravel::test(app = simulated_app)]
async fn a_launch_that_read_before_another_launchs_secret_was_proved_brings_no_ended_secret_back(
    app: Application,
) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    let read_by_the_first = now(&record).await?;

    let second = box_github::offer(&record, REPOSITORY_ID).await?;
    box_github::proved(&second.hash()).await?;

    let first = box_github::offer_as_read(&read_by_the_first, REPOSITORY_ID).await?;
    assert!(
        first.is_none(),
        "the record changed since the read, so nothing is written"
    );
    let after = now(&record).await?;
    assert_eq!(after.github_renewal_hash, Some(hash(second.as_str())));
    assert_eq!(after.github_renewal_next_hash, None);
    renew_with(&app, SECRET).await.assert_forbidden();
    renew_with(&app, second.as_str()).await.assert_ok();

    // The whole offer reads again and decides from what is there now.
    let first = box_github::offer(&record, REPOSITORY_ID).await?;
    let after = now(&record).await?;
    assert_eq!(after.github_renewal_hash, Some(hash(second.as_str())));
    assert_eq!(after.github_renewal_next_hash, Some(hash(first.as_str())));
    renew_with(&app, SECRET).await.assert_forbidden();

    Ok(())
}

/// The same for a Box that had no secret at the read: its first two Launches ran together.
#[laravel::test(app = simulated_app)]
async fn two_first_launches_at_once_leave_the_box_the_secret_it_proved(app: Application) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
    update!(boxes {
        github_renewal_hash: None::<String>,
    })
    .await?;
    let read_by_the_first = now(&record).await?;

    let second = box_github::offer(&record, REPOSITORY_ID).await?;
    box_github::proved(&second.hash()).await?;

    assert!(
        box_github::offer_as_read(&read_by_the_first, REPOSITORY_ID)
            .await?
            .is_none()
    );
    renew_with(&app, second.as_str()).await.assert_ok();

    Ok(())
}

/// A renewal races an offer. A Launch read a pending secret that it cannot read and must
/// replace, and before it wrote, the Box renewed with that secret and so proved it. The Launch
/// writes nothing from its read, and the Box's secret goes on renewing.
#[laravel::test(app = simulated_app)]
async fn a_renewal_that_proves_the_pending_secret_wins_over_a_launch_that_read_before_it(
    app: Application,
) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    offered(&record, NEXT).await?;
    let read_by_the_launch = now(&record).await?;

    renew_with(&app, NEXT).await.assert_ok();

    assert!(
        box_github::offer_as_read(&read_by_the_launch, REPOSITORY_ID)
            .await?
            .is_none()
    );
    renew_with(&app, NEXT).await.assert_ok();
    renew_with(&app, SECRET).await.assert_forbidden();

    // Read again, the Launch offers its own beside the one the Box proved.
    let sent = box_github::offer(&record, REPOSITORY_ID).await?;
    renew_with(&app, NEXT).await.assert_ok();
    renew_with(&app, sent.as_str()).await.assert_ok();
    renew_with(&app, NEXT).await.assert_forbidden();

    Ok(())
}

/// Two Launches of one Box that run together send the Box the same secret, whichever writes
/// first, and the Kitchen accepts no third.
#[laravel::test(app = simulated_app)]
async fn launches_that_offer_at_the_same_time_send_one_secret(app: Application) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;

    let (first, second, third) = tokio::try_join!(
        box_github::offer(&record, REPOSITORY_ID),
        box_github::offer(&record, REPOSITORY_ID),
        box_github::offer(&record, REPOSITORY_ID),
    )?;

    assert_eq!(first.as_str(), second.as_str());
    assert_eq!(first.as_str(), third.as_str());
    let after = now(&record).await?;
    assert_eq!(after.github_renewal_hash, Some(hash(SECRET)));
    assert_eq!(after.github_renewal_next_hash, Some(hash(first.as_str())));
    renew_with(&app, SECRET).await.assert_ok();

    Ok(())
}

/// The record's `Debug` is what an error or a log line with `{record:?}` prints.
#[laravel::test(app = simulated_app)]
async fn a_box_records_debug_text_has_no_pending_secret(_app: Application) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    let sent = box_github::offer(&record, REPOSITORY_ID).await?;

    let kept: String = db::query!("SELECT github_renewal_next FROM boxes WHERE id = {record.id}")
        .scalar()
        .await?
        .expect("the pending secret is kept, encrypted");
    let debug = format!("{:?}", now(&record).await?);

    assert!(!debug.contains(&kept), "{debug}");
    assert!(!debug.contains(sent.as_str()), "{debug}");

    Ok(())
}

fn siblings(names: &[&str]) -> Siblings {
    Siblings::of(names).expect("sibling names")
}

#[laravel::test(app = simulated_app)]
async fn a_boxs_record_keeps_the_sibling_repositories_its_last_launch_asked_for(
    _app: Application,
) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    assert_eq!(record.siblings(), Siblings::default());

    box_github::note_asked(&record, &siblings(&["7os", "Studio.next"])).await?;
    assert_eq!(now(&record).await?.siblings(), siblings(&["7os", "Studio.next"]));

    box_github::note_asked(&record, &siblings(&["studio"])).await?;
    assert_eq!(now(&record).await?.siblings(), siblings(&["studio"]));

    Ok(())
}

/// A Box whose earlier token reached sibling repositories may hold their content in its
/// sessions, so its record must go on saying that it once asked.
#[laravel::test(app = simulated_app)]
async fn a_launch_that_asks_for_no_sibling_empties_the_list_and_does_not_forget_there_was_one(
    _app: Application,
) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;

    box_github::note_asked(&record, &Siblings::default()).await?;
    assert_eq!(
        now(&record).await?.github_siblings,
        None,
        "a Box that never asked for one"
    );

    box_github::note_asked(&record, &siblings(&["studio"])).await?;
    box_github::note_asked(&record, &Siblings::default()).await?;
    let record = now(&record).await?;
    assert_eq!(record.siblings(), Siblings::default());
    assert!(record.github_siblings.is_some(), "it asked once");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_list_of_siblings_the_kitchen_cannot_read_asks_for_none(_app: Application) -> laravel::Result<()> {
    let record = simulated_box(SECRET).await?;
    let seventeen = serde_json::to_string(&(0..17).map(|n| format!("r{n}")).collect::<Vec<_>>())?;

    for stored in [
        "not json",
        r#"{"repositories": ["studio"]}"#,
        r#"["moyn-dev/studio"]"#,
        r#"["studio", ".."]"#,
        r#"["studio", "STUDIO"]"#,
        seventeen.as_str(),
    ] {
        db::query!("UPDATE boxes SET github_siblings = {stored} WHERE id = {record.id}")
            .update()
            .await?;

        assert_eq!(now(&record).await?.siblings(), Siblings::default(), "{stored}");
    }

    Ok(())
}

const KNOWN: &[(u64, &str)] = &[
    (REPOSITORY_ID, "moyn-dev/kitchen"),
    (STUDIO_ID, "moyn-dev/studio"),
    (DOCS_ID, "moyn-dev/docs"),
];
const STUDIO: &str = "api.github.com/repos/moyn-dev/studio";
const STUDIO_PERMISSION: &str = "api.github.com/repos/moyn-dev/studio/collaborators/bob/permission";
const DOCS: &str = "api.github.com/repos/moyn-dev/docs";
const DOCS_PERMISSION: &str = "api.github.com/repos/moyn-dev/docs/collaborators/bob/permission";
const GHOST: &str = "api.github.com/repos/moyn-dev/ghost";

/// GitHub at a renewal of bob's Box: bob writes to `moyn-dev/kitchen` and `moyn-dev/studio`,
/// reads `moyn-dev/docs`, and there is no `moyn-dev/ghost`. `instead` replaces single answers.
fn github_with_siblings(instead: Vec<(&'static str, client::FakeHandler)>) -> client::HttpFake {
    let usual: Vec<(&'static str, client::FakeHandler)> = vec![
        (MINT_PATH, mints_among(KNOWN).into()),
        (PERMISSION_PATH, may("write", "bob", BOB).into()),
        (STUDIO, a_repository(STUDIO_ID, "moyn-dev/studio", "read").into()),
        (STUDIO_PERMISSION, may("write", "bob", BOB).into()),
        (DOCS, a_repository(DOCS_ID, "moyn-dev/docs", "read").into()),
        (DOCS_PERMISSION, may("read", "bob", BOB).into()),
        (GHOST, 404.into()),
    ];
    let replaced: Vec<&str> = instead.iter().map(|(path, _)| *path).collect();
    let mut http = client::fake();
    for (path, answer) in usual.into_iter().filter(|(path, _)| !replaced.contains(path)) {
        http = http.with(path, answer);
    }
    for (path, answer) in instead {
        http = http.with(path, answer);
    }

    http.prevent_stray_requests()
}

/// bob's Box for `moyn-dev/kitchen`, whose last Launch asked for these sibling repositories.
async fn a_box_that_asked_for(names: &[&str]) -> laravel::Result<BoxRecord> {
    installed(granted()).await?;
    let record = launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;
    box_github::note_asked(&record, &siblings(names)).await?;

    Ok(record)
}

fn mints_sent(http: &client::HttpFake) -> Vec<serde_json::Value> {
    http.sent().iter().filter_map(minted_ids).collect()
}

/// The token and the end of it that a renewal answered.
fn renewed(answer: &TestResponse) -> (String, i64) {
    let text = answer.text();
    let (token, end) = text
        .strip_prefix("access_token=")
        .and_then(|rest| rest.split_once("\nexpires_at="))
        .unwrap_or_else(|| panic!("a renewal answers two lines, not {text:?}"));

    (token.to_owned(), end.trim_end().parse().expect("the end, in seconds"))
}

/// GitHub's end of every token the fakes mint: 2099-01-01.
const GITHUBS_END: i64 = 4070908800;

/// The additive rule: a Box that asked for no sibling renews with the requests it sent before.
/// A sibling path that asks GitHub for a token of all repositories would show here.
#[laravel::test(app = app_kitchen)]
async fn a_box_without_siblings_renews_with_the_three_requests_it_sent_before(app: Application) -> laravel::Result<()> {
    let http = github_where_bob_has("write");
    installed(granted()).await?;
    launched(&bob().await?, "kitchen", REPOSITORY_ID, SECRET).await?;

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (BOX_TOKEN.to_owned(), GITHUBS_END));
    http.assert_sent_count(3);
    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID]), json!([REPOSITORY_ID])],
        "to ask with, and the Box's"
    );

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_renewal_reaches_the_siblings_the_launcher_may_use_now(app: Application) -> laravel::Result<()> {
    let http = github_with_siblings(vec![]);
    // The Box's own repository, named as a sibling, is in the token once.
    a_box_that_asked_for(&["studio", "docs", "ghost", "kitchen"]).await?;
    let own_again = "api.github.com/repos/moyn-dev/kitchen";
    let http = http.with(own_again, a_repository(REPOSITORY_ID, "moyn-dev/kitchen", "read"));

    let answer = renew(&app).await;

    answer.assert_ok();
    // bob writes to the Box's repository, so the token writes: studio joins, docs, which bob
    // only reads, does not. Being left out is no error, so the token lasts GitHub's hour.
    assert_eq!(renewed(&answer), (SET_TOKEN.to_owned(), GITHUBS_END));
    assert_eq!(
        mints_sent(&http).last(),
        Some(&json!([REPOSITORY_ID, STUDIO_ID])),
        "the Box's token, by id"
    );
    http.assert_sent(|request| {
        let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
        request.url().ends_with("/access_tokens")
            && body["repository_ids"] == json!([REPOSITORY_ID, STUDIO_ID])
            && body["permissions"] == box_write()
    });
    // The siblings are asked about with the App's token for metadata, and nothing else is.
    http.assert_sent(|request| {
        request.url().ends_with("/studio/collaborators/bob/permission")
            && request.header("authorization") == Some(&format!("Bearer {ALL_TOKEN}"))
    });
    http.assert_sent(|request| {
        let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
        request.url().ends_with("/access_tokens")
            && body.get("repository_ids").is_none()
            && body["permissions"] == json!({ "metadata": "read" })
    });

    Ok(())
}

/// A sibling must never cost a Box the token for its own repository, and an error is neither
/// "the launcher may" nor "the launcher may not" for an hour.
#[laravel::test(app = app_kitchen)]
async fn a_sibling_github_fails_to_answer_about_is_left_out_and_asked_about_again_soon(
    app: Application,
) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio", "docs"]).await?;
    app.freeze_time();
    let soon = laravel::now().timestamp().as_second() + 15 * 60;

    let failures: [(&str, client::FakeHandler); 5] = [
        (STUDIO_PERMISSION, 502.into()),
        (
            STUDIO_PERMISSION,
            client::response().status(403).header("retry-after", "60").into(),
        ),
        (STUDIO_PERMISSION, client::failed_connection()),
        (STUDIO_PERMISSION, may("owner", "bob", BOB).into()),
        (STUDIO, 500.into()),
    ];
    for (path, failure) in failures {
        let http = github_with_siblings(vec![
            (path, failure),
            (DOCS_PERMISSION, may("admin", "bob", BOB).into()),
        ]);

        let answer = renew(&app).await;

        answer.assert_ok();
        assert_eq!(renewed(&answer), (SET_TOKEN.to_owned(), soon), "{path}");
        assert_eq!(
            mints_sent(&http).last(),
            Some(&json!([REPOSITORY_ID, DOCS_ID])),
            "{path}: without the sibling GitHub failed on, with the other"
        );
    }

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_renewal_that_gets_no_token_to_ask_about_siblings_with_still_renews_the_boxs_own(
    app: Application,
) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio"]).await?;
    app.freeze_time();
    let soon = laravel::now().timestamp().as_second() + 15 * 60;
    let http = github_with_siblings(vec![(
        MINT_PATH,
        (|request: &client::Request| {
            if minted_ids(request).is_none() {
                return client::response().status(500);
            }
            mints_among(KNOWN)(request)
        })
        .into(),
    )]);

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (BOX_TOKEN.to_owned(), soon));
    http.assert_not_sent(|request| request.url().contains("/repos/moyn-dev/studio"));

    Ok(())
}

/// GitHub refuses a mint for several ids as a whole, as when a sibling vanished since it was
/// asked about. The Box's own repository is then asked for alone.
#[laravel::test(app = app_kitchen)]
async fn a_renewal_github_gives_no_token_for_with_the_siblings_renews_the_boxs_own(
    app: Application,
) -> laravel::Result<()> {
    const WITHOUT_STUDIO: &[(u64, &str)] = &[(REPOSITORY_ID, "moyn-dev/kitchen")];
    a_box_that_asked_for(&["studio"]).await?;
    app.freeze_time();
    let soon = laravel::now().timestamp().as_second() + 15 * 60;
    let http = github_with_siblings(vec![(MINT_PATH, mints_among(WITHOUT_STUDIO).into())]);

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (BOX_TOKEN.to_owned(), soon));
    assert_eq!(
        mints_sent(&http),
        [
            json!([REPOSITORY_ID]),
            json!([REPOSITORY_ID, STUDIO_ID]),
            json!([REPOSITORY_ID])
        ]
    );

    Ok(())
}

/// GitHub's answer to the mint decides what a token is for. One for the Box's repository and
/// its siblings that names a repository less, one more, or a sibling under a name the launcher
/// was not asked about, is handed to nobody: the Box gets the token for its own repository.
#[laravel::test(app = app_kitchen)]
async fn a_token_for_siblings_that_github_minted_for_other_repositories_reaches_no_box(
    app: Application,
) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio"]).await?;
    app.freeze_time();
    let soon = laravel::now().timestamp().as_second() + 15 * 60;
    let own = json!({ "id": REPOSITORY_ID, "full_name": "moyn-dev/kitchen" });
    let studio = json!({ "id": STUDIO_ID, "full_name": "moyn-dev/studio" });
    let docs = json!({ "id": DOCS_ID, "full_name": "moyn-dev/docs" });

    for named in [
        json!([own]),
        json!([own, studio, docs]),
        json!([own, docs]),
        json!([own, { "id": STUDIO_ID, "full_name": "moyn-dev/secret-plans" }]),
    ] {
        let wrong = named.clone();
        let _http = github_with_siblings(vec![(
            MINT_PATH,
            (move |request: &client::Request| {
                if minted_ids(request).is_some_and(|ids| ids.as_array().is_some_and(|ids| ids.len() > 1)) {
                    let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
                    return client::response().status(201).json(json!({
                        "token": SET_TOKEN,
                        "expires_at": "2099-01-01T00:00:00Z",
                        "permissions": body["permissions"],
                        "repositories": wrong,
                    }));
                }
                mints_among(KNOWN)(request)
            })
            .into(),
        )]);

        let answer = renew(&app).await;

        answer.assert_ok().assert_dont_see(SET_TOKEN);
        assert_eq!(renewed(&answer), (BOX_TOKEN.to_owned(), soon), "GitHub named {named}");
    }

    Ok(())
}

/// Siblings the launcher may still use must not keep a Box alive whose launcher lost its own
/// repository, and nothing is asked about them before that refusal.
#[laravel::test(app = app_kitchen)]
async fn a_launcher_who_lost_the_boxs_own_repository_gets_no_token_whatever_the_siblings(
    app: Application,
) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio"]).await?;
    let http = github_with_siblings(vec![(PERMISSION_PATH, may("none", "bob", BOB).into())]);

    renew(&app)
        .await
        .assert_forbidden()
        .assert_see("bob can no longer read moyn-dev/kitchen")
        .assert_dont_see("ghs_");

    assert_eq!(mints_sent(&http), [json!([REPOSITORY_ID])], "the token to ask with");
    http.assert_sent_count(2);

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_sibling_name_that_leads_to_another_owner_is_left_out(app: Application) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio"]).await?;
    // GitHub follows the name to where the repository went.
    let http = github_with_siblings(vec![(
        STUDIO,
        a_repository(STUDIO_ID, "elsewhere/studio", "read").into(),
    )]);

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (BOX_TOKEN.to_owned(), GITHUBS_END));
    http.assert_not_sent(|request| request.url().contains("/collaborators/") && request.url().contains("studio"));

    Ok(())
}

/// A login is reused: the answer about a sibling must be about the launcher's account.
#[laravel::test(app = app_kitchen)]
async fn a_sibling_answer_about_another_account_is_no_access(app: Application) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio"]).await?;
    let _http = github_with_siblings(vec![(STUDIO_PERMISSION, may("admin", "bob", 2002).into())]);

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (BOX_TOKEN.to_owned(), GITHUBS_END));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_launcher_who_renamed_their_account_is_asked_about_on_siblings_by_their_new_login(
    app: Application,
) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio", "docs"]).await?;
    let http = github_with_siblings(vec![
        // The login bob is another account's now, with access of its own.
        (PERMISSION_PATH, may("none", "bob", 2002).into()),
        (STUDIO_PERMISSION, may("admin", "bob", 2002).into()),
    ])
    .with("api.github.com/user/1001", json!({ "login": "robert", "id": BOB }))
    .with(
        "api.github.com/repos/moyn-dev/kitchen/collaborators/robert/permission",
        may("write", "robert", BOB),
    )
    .with(
        "api.github.com/repos/moyn-dev/studio/collaborators/robert/permission",
        may("write", "robert", BOB),
    )
    .with(
        "api.github.com/repos/moyn-dev/docs/collaborators/robert/permission",
        may("write", "robert", BOB),
    );

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (SET_TOKEN.to_owned(), GITHUBS_END));
    assert_eq!(
        mints_sent(&http).last(),
        Some(&json!([REPOSITORY_ID, STUDIO_ID, DOCS_ID]))
    );
    let lookups = http
        .sent()
        .iter()
        .filter(|request| request.url().ends_with("/user/1001"))
        .count();
    assert_eq!(lookups, 1, "the login of today is found once, not once per sibling");
    http.assert_not_sent(|request| request.url().ends_with("/studio/collaborators/bob/permission"));

    Ok(())
}

/// The most a file may ask for: two questions per name, and one token to ask with.
#[laravel::test(app = app_kitchen)]
async fn a_renewal_with_sixteen_siblings_asks_github_thirty_six_times(app: Application) -> laravel::Result<()> {
    let names: Vec<String> = (0..16).map(|n| format!("r{n}")).collect();
    a_box_that_asked_for(&names.iter().map(String::as_str).collect::<Vec<_>>()).await?;
    let mut http = client::fake()
        .with(MINT_PATH, |request: &client::Request| {
            let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap_or_default();
            let named: Vec<serde_json::Value> = body["repository_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|id| match id.as_u64() {
                    Some(REPOSITORY_ID) => json!({ "id": id, "full_name": "moyn-dev/kitchen" }),
                    Some(id) => json!({ "id": id, "full_name": format!("moyn-dev/r{}", id - 6000) }),
                    None => json!(null),
                })
                .collect();
            client::response().status(201).json(json!({
                "token": if named.len() == 17 { SET_TOKEN } else { BOX_TOKEN },
                "expires_at": "2099-01-01T00:00:00Z",
                "permissions": body["permissions"],
                "repository_selection": "all",
                "repositories": if named.is_empty() { json!(null) } else { json!(named) },
            }))
        })
        .with(PERMISSION_PATH, may("write", "bob", BOB));
    for n in 0..16_u64 {
        http = http
            .with(
                format!("api.github.com/repos/moyn-dev/r{n}").as_str(),
                a_repository(6000 + n, &format!("moyn-dev/r{n}"), "read"),
            )
            .with(
                format!("api.github.com/repos/moyn-dev/r{n}/collaborators/bob/permission").as_str(),
                may("write", "bob", BOB),
            );
    }
    let http = http.prevent_stray_requests();

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (SET_TOKEN.to_owned(), GITHUBS_END));
    http.assert_sent_count(36);

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_box_whose_list_of_siblings_cannot_be_read_renews_for_its_own_repository(
    app: Application,
) -> laravel::Result<()> {
    let http = github_where_bob_has("write");
    let record = a_box_that_asked_for(&["studio"]).await?;
    db::query!("UPDATE boxes SET github_siblings = 'not json' WHERE id = {record.id}")
        .update()
        .await?;

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (BOX_TOKEN.to_owned(), GITHUBS_END));
    http.assert_sent_count(3);

    Ok(())
}

/// The record keeps what was asked and no answer, so access the launcher gains after the Launch
/// arrives at the next renewal, and access they lose leaves with it.
#[laravel::test(app = simulated_app)]
async fn simulated_github_is_asked_at_every_renewal_which_siblings_the_launcher_may_use(
    app: Application,
) -> laravel::Result<()> {
    let own = "moyn-dev/kitchen".parse()?;
    let record = simulated_box(SECRET).await?;
    box_github::note_asked(&record, &siblings(&["studio", "docs", "ghost"])).await?;
    github::set_simulated_access("bob", &"moyn-dev/studio".parse()?, RepositoryAccess::Admin).await?;
    github::set_simulated_access("bob", &"moyn-dev/docs".parse()?, RepositoryAccess::Read).await?;
    app.freeze_time();
    let now = laravel::now().timestamp().as_second();

    let answer = renew(&app).await;
    assert_eq!(renewed(&answer).1, now + 3600);
    assert_eq!(github::simulated_reach(&own).await?, Some(vec!["studio".to_owned()]));

    github::set_simulated_access("bob", &"moyn-dev/ghost".parse()?, RepositoryAccess::Write).await?;
    github::set_simulated_access("bob", &"moyn-dev/studio".parse()?, RepositoryAccess::None).await?;
    renew(&app).await.assert_ok();
    assert_eq!(github::simulated_reach(&own).await?, Some(vec!["ghost".to_owned()]));

    // bob only reads the Box's repository now: the token reads, and reaches what bob can read.
    github::set_simulated_access("bob", &own, RepositoryAccess::Read).await?;
    renew(&app).await.assert_ok();
    assert_eq!(
        github::simulated_reach(&own).await?,
        Some(vec!["docs".to_owned(), "ghost".to_owned()])
    );

    // GitHub fails about one sibling: it is left out, and the Box asks again soon.
    github::set_simulated_trouble(&"moyn-dev/docs".parse()?, true).await?;
    let answer = renew(&app).await;
    answer.assert_ok();
    assert_eq!(renewed(&answer).1, now + 15 * 60);
    assert_eq!(github::simulated_reach(&own).await?, Some(vec!["ghost".to_owned()]));

    Ok(())
}

/// Two names on the record that lead to one repository, as after a rename, must not cost the
/// Box its siblings at every renewal: the mint asks for each id once.
#[laravel::test(app = app_kitchen)]
async fn a_renewal_asks_once_for_a_sibling_that_two_names_lead_to(app: Application) -> laravel::Result<()> {
    a_box_that_asked_for(&["studio-old", "studio"]).await?;
    let http = github_with_siblings(vec![(
        "api.github.com/repos/moyn-dev/studio-old",
        a_repository(STUDIO_ID, "moyn-dev/studio", "read").into(),
    )]);

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (SET_TOKEN.to_owned(), GITHUBS_END));
    assert_eq!(mints_sent(&http).last(), Some(&json!([REPOSITORY_ID, STUDIO_ID])));

    Ok(())
}

/// GitHub's names ignore case, so `Kitchen` on the record of a Box of `moyn-dev/kitchen` is the
/// Box's own repository. It is decided by id, and the mint names the repository once.
#[laravel::test(app = app_kitchen)]
async fn a_renewal_asks_once_for_the_boxs_own_repository_named_as_a_sibling_in_another_case(
    app: Application,
) -> laravel::Result<()> {
    a_box_that_asked_for(&["Kitchen", "studio"]).await?;
    let http = github_with_siblings(vec![(
        "api.github.com/repos/moyn-dev/Kitchen",
        a_repository(REPOSITORY_ID, "moyn-dev/kitchen", "read").into(),
    )]);

    let answer = renew(&app).await;

    answer.assert_ok();
    assert_eq!(renewed(&answer), (SET_TOKEN.to_owned(), GITHUBS_END));
    assert_eq!(mints_sent(&http).last(), Some(&json!([REPOSITORY_ID, STUDIO_ID])));
    // Nobody is asked what the launcher may do on the Box's own repository as a sibling.
    http.assert_not_sent(|request| request.url().contains("/repos/moyn-dev/Kitchen/collaborators/"));

    Ok(())
}
