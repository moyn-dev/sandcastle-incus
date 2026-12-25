use std::process::Command;
use std::sync::OnceLock;

use app::models::{Events, GitHubApp, Permissions, User};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

pub const ORG: &str = "moyn-dev";
pub const CLIENT_SECRET: &str = "stored-client-secret";
pub const WEBHOOK_SECRET: &str = "stored-webhook-secret";

/// A Kitchen as a deploy without a client ID leaves it: an organization, an admin, no App.
pub fn fresh_kitchen() -> Application {
    app::testing::configure()
        .with_envs([("KITCHEN_GITHUB_ORG", ORG), ("KITCHEN_ADMINS", "alice")])
        .create()
}

/// A Kitchen deployed with the client ID and secret of an App registered by hand, and no App of
/// its own.
pub fn hand_registered_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_ADMINS", "alice"),
            ("GITHUB_CLIENT_ID", "Iv23-by-hand"),
            ("GITHUB_CLIENT_SECRET", "by-hand-secret"),
        ])
        .create()
}

/// A Kitchen that simulates GitHub sign-in, deployed with a client ID and secret of another App.
pub fn simulated_kitchen_with_another_client() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_ADMINS", "alice"),
            ("GITHUB_CLIENT_ID", "Iv23-by-hand"),
            ("GITHUB_CLIENT_SECRET", "by-hand-secret"),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", "simulate-me"),
        ])
        .create()
}

/// A Kitchen whose deploy gave the stored App's own client ID and secret (`Iv23-stored`).
pub fn kitchen_given_its_own_client() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_ADMINS", "alice"),
            ("GITHUB_CLIENT_ID", "Iv23-stored"),
            ("GITHUB_CLIENT_SECRET", "stored-secret"),
        ])
        .create()
}

/// A `network` Kitchen deployed without `--github-org`: nothing says whether the App's owner is
/// an organization.
pub fn network_kitchen_without_an_org() -> Application {
    app::testing::configure()
        .with_envs([("KITCHEN_ADMINS", "alice"), ("KITCHEN_ADMISSION", "network")])
        .create()
}

/// An RSA key made for this test run. `openssl` makes it, so no private key is in the repository.
pub fn private_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        let made = Command::new("openssl")
            .args(["genrsa", "-traditional", "2048"])
            .output()
            .expect("the tests need the openssl command to make an RSA key");
        assert!(made.status.success(), "openssl genrsa failed");

        String::from_utf8(made.stdout).unwrap()
    })
}

pub fn granted() -> Value {
    json!({
        "checks": "read",
        "contents": "write",
        "issues": "write",
        "members": "read",
        "metadata": "read",
        "packages": "read",
        "pull_requests": "write",
        "statuses": "read",
    })
}

/// What GitHub answers when the Kitchen trades the manifest code for the App.
pub fn conversion() -> Value {
    json!({
        "id": 9001,
        "slug": "kitchen-moyn-dev",
        "name": "Kitchen moyn-dev",
        "owner": { "login": ORG },
        "html_url": "https://github.com/apps/kitchen-moyn-dev",
        "client_id": "Iv23-stored",
        "client_secret": CLIENT_SECRET,
        "webhook_secret": WEBHOOK_SECRET,
        "pem": private_key(),
        "permissions": granted(),
        "events": ["issues", "pull_request"],
    })
}

/// An App already set up, without going through the setup.
pub async fn stored_app() -> laravel::Result<GitHubApp> {
    create!(GitHubApp {
        app_id: 9001_u64,
        slug: "kitchen-moyn-dev",
        name: "Kitchen moyn-dev",
        owner: Some(ORG.to_owned()),
        html_url: Some("https://github.com/apps/kitchen-moyn-dev".to_owned()),
        client_id: "Iv23-stored",
        client_secret: CLIENT_SECRET,
        webhook_secret: WEBHOOK_SECRET,
        private_key: private_key(),
        permissions: (Permissions(serde_json::from_value(granted()).unwrap())),
        events: (Events(vec!["issues".to_owned(), "pull_request".to_owned()])),
    })
    .await
}

pub async fn person(login: &str) -> laravel::Result<User> {
    create!(User::factory() { login: login }).await
}

/// Runs `github-app:setup-link` and returns the path and query of the link it printed.
pub async fn setup_link(app: &Application) -> String {
    let command = app.command("github-app:setup-link").await;
    command.assert_successful();
    let link = command.output().trim().to_owned();
    let path = link
        .find("/setup/github-app?token=")
        .expect("the command prints a setup link");

    link[path..].to_owned()
}

/// A query parameter of a URL.
pub fn parameter(url: &str, name: &str) -> String {
    let (_, query) = url.split_once('?').expect("a query");
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
        .unwrap_or_else(|| panic!("no {name} in {url}"))
        .to_owned()
}

/// The `state` the setup page told GitHub to send back.
pub fn setup_state(page: &TestResponse) -> String {
    let inertia = page.assert_inertia();
    let action = inertia
        .prop("action")
        .and_then(Value::as_str)
        .expect("the page has GitHub's address");

    parameter(action, "state")
}
