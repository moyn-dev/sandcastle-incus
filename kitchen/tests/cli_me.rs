//! `GET /api/cli/me` and `GET /api/cli/admin/github-app`: `sc kitchen status` and
//! `sc kitchen github-app`.

mod support;

use std::process::Command;

use app::models::{Events, GitHubApp, Permissions};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

fn admin_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

fn granted() -> Value {
    json!({
        "contents": "write",
        "issues": "write",
        "members": "read",
        "metadata": "read",
        "pull_requests": "write",
    })
}

async fn stored_app() -> laravel::Result<GitHubApp> {
    let key = Command::new("openssl")
        .args(["genrsa", "-traditional", "2048"])
        .output()
        .expect("the tests need the openssl command to make an RSA key");
    assert!(key.status.success(), "openssl genrsa failed");

    create!(GitHubApp {
        app_id: 9001_u64,
        slug: "kitchen-moyn-dev",
        name: "Kitchen moyn-dev",
        owner: Some(ORG.to_owned()),
        html_url: Some("https://github.com/apps/kitchen-moyn-dev".to_owned()),
        client_id: "Iv23-stored",
        client_secret: "stored-client-secret",
        webhook_secret: "stored-webhook-secret",
        private_key: (String::from_utf8(key.stdout).unwrap()),
        permissions: (Permissions(serde_json::from_value(granted()).unwrap())),
        events: (Events(vec!["issues".to_owned(), "pull_request".to_owned()])),
    })
    .await
}

/// GitHub as the App sees it: installed on the organization for `moyn-dev/kitchen` only.
fn installed() -> client::HttpFake {
    client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{
                "id": 77,
                "account": { "login": ORG },
                "repository_selection": "selected",
                "permissions": granted(),
                "suspended_at": null,
            }]),
        )
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_listing_0123456789abcdefgh", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/installation/repositories*",
            json!({ "total_count": 1, "repositories": [{ "full_name": "moyn-dev/kitchen" }] }),
        )
}

#[laravel::test(app = admin_app)]
async fn status_names_the_person_and_their_grant(app: Application) -> laravel::Result<()> {
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;

    get(&app, &rita, "/api/cli/me")
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "login": "rita",
            "kitchen_admin": false,
            "github": "ready",
            "version": app::build::VERSION,
            "org": ORG,
        }));
    assert!(grant_kept(&rita).await?, "asking who one is takes no grant");

    let ada = cli_token(&app, &Person::new("ada").reads("moyn-dev/other")).await;
    get(&app, &ada, "/api/cli/me")
        .await
        .assert_ok()
        .assert_json_path("kitchen_admin", true);

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn status_without_a_grant_says_github_is_needed_instead_of_refusing(app: Application) -> laravel::Result<()> {
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    drop_grant(&rita).await?;

    get(&app, &rita, "/api/cli/me")
        .await
        .assert_ok()
        .assert_json_path("login", "rita")
        .assert_json_path("github", "needed");

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn status_without_a_token_is_401(app: Application) -> laravel::Result<()> {
    app.get("/api/cli/me")
        .header("accept", "application/json")
        .await
        .assert_status(401);
    get(&app, "not-a-token", "/api/cli/me").await.assert_status(401);

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn the_github_app_status_is_for_kitchen_admins(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let rae = cli_token(&app, &Person::new("rae").administers("moyn-dev/kitchen")).await;

    get(&app, &rae, "/api/cli/admin/github-app")
        .await
        .assert_status(403)
        .assert_dont_see("Kitchen moyn-dev");

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn the_github_app_status_is_the_page_and_a_setup_link(app: Application) -> laravel::Result<()> {
    let _github = installed();
    stored_app().await?;
    let ada = Person::new("ada").reads("moyn-dev/kitchen");
    let token = cli_token(&app, &ada).await;
    let browser = sign_in(&app, &ada).await;

    let answer = get(&app, &token, "/api/cli/admin/github-app").await;
    answer
        .assert_ok()
        .assert_json_path("sign_in", "simulated")
        .assert_json_path("app.name", "Kitchen moyn-dev")
        .assert_json_path("installations.0.repositories", json!(["moyn-dev/kitchen"]))
        .assert_json_path("setup_url", format!("{KITCHEN}/setup/github-app?replace=true"))
        .assert_dont_see("stored-client-secret")
        .assert_dont_see("stored-webhook-secret")
        .assert_dont_see("PRIVATE KEY");

    let page = app.get("/admin/github-app").with_cookies_from(&browser).await;
    let page = page.assert_inertia();
    let answer = answer.json();
    let props = [
        "sign_in",
        "org",
        "app",
        "installations",
        "missing",
        "reviews",
        "github_error",
        "webhook_url",
    ];
    let mut keys: Vec<&str> = answer.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = props.to_vec();
    expected.push("setup_url");
    expected.sort_unstable();
    assert_eq!(keys, expected, "the page's props and the setup link, nothing else");
    for prop in props {
        assert_eq!(
            page.prop(prop),
            Some(&answer[prop]),
            "the page and the API differ in {prop}"
        );
    }

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn the_github_app_status_without_a_grant_names_no_repository_it_could_not_ask_about(
    app: Application,
) -> laravel::Result<()> {
    let _github = installed();
    stored_app().await?;
    let ada = cli_token(&app, &Person::new("ada").reads("moyn-dev/kitchen")).await;
    drop_grant(&ada).await?;

    get(&app, &ada, "/api/cli/admin/github-app")
        .await
        .assert_ok()
        .assert_json_path("installations.0.repositories", json!([]))
        .assert_json_path("installations.0.repositories_not_named", 1);

    Ok(())
}
