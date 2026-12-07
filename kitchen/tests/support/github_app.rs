//! The Kitchen's own GitHub App, stored and installed on `moyn-dev`, for tests whose Box gets a
//! token from GitHub (#296). GitHub itself is `client::fake()`.
#![allow(dead_code)]

use std::process::Command;
use std::sync::OnceLock;

use app::models::{Events, GitHubApp, GitHubInstallation, Permissions, RepositorySelection};
use laravel::http::client;
use laravel::model::create;
use serde_json::{Value, json};

pub const INSTALLATION: u64 = 77;

/// What an installation token for a Box is, as GitHub would mint it.
pub const BOX_TOKEN: &str = "ghs_BoxToken1234567890abcdefghij";

pub const MINT_PATH: &str = "api.github.com/app/installations/77/access_tokens";

/// An RSA key made for this test run, so no private key is in the repository.
fn private_key() -> &'static str {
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

/// Everything the manifest asks for.
pub fn granted() -> Value {
    json!({
        "contents": "write",
        "issues": "write",
        "members": "read",
        "metadata": "read",
        "pull_requests": "write",
    })
}

/// The App, installed on every repository of `moyn-dev` with `permissions` granted. Once: a
/// second call finds what the first stored.
pub async fn installed(permissions: Value) -> laravel::Result<GitHubInstallation> {
    if let Some(installation) =
        GitHubInstallation::first_where(GitHubInstallation::installation_id.eq(INSTALLATION)).await?
    {
        return Ok(installation);
    }
    create!(GitHubApp {
        app_id: 9001_u64,
        slug: "kitchen-moyn-dev",
        name: "Kitchen moyn-dev",
        owner: Some("moyn-dev".to_owned()),
        html_url: Some("https://github.com/apps/kitchen-moyn-dev".to_owned()),
        client_id: "Iv23-stored",
        client_secret: "stored-client-secret",
        webhook_secret: "stored-webhook-secret",
        private_key: private_key(),
        permissions: (Permissions(serde_json::from_value(granted()).unwrap())),
        events: (Events(vec!["issues".to_owned(), "pull_request".to_owned()])),
    })
    .await?;

    create!(GitHubInstallation {
        installation_id: INSTALLATION,
        account: "moyn-dev",
        repository_selection: RepositorySelection::All,
        permissions: (Permissions(serde_json::from_value(permissions).unwrap())),
        suspended: false,
    })
    .await
}

/// GitHub's answer to a mint: the token, with the permissions it was given.
pub fn minted(permissions: Value) -> client::FakeResponse {
    client::response().status(201).json(json!({
        "token": BOX_TOKEN,
        "expires_at": "2099-01-01T00:00:00Z",
        "permissions": permissions,
        "repository_selection": "selected",
    }))
}

/// The permissions a Box's token asks for at write access.
pub fn box_write() -> Value {
    json!({ "contents": "write", "issues": "write", "metadata": "read", "pull_requests": "write" })
}

/// The permissions a Box's token asks for at read access.
pub fn box_read() -> Value {
    json!({ "contents": "read", "issues": "read", "metadata": "read", "pull_requests": "read" })
}

/// Whether a request is the mint of a Box's token for `repo` alone, asking for `permissions`.
pub fn is_box_mint(request: &client::Request, repo: &str, permissions: &Value) -> bool {
    let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();

    request.url().ends_with("/app/installations/77/access_tokens")
        && body["repositories"] == json!([repo])
        && &body["permissions"] == permissions
}

/// GitHub's answer about `moyn-dev/kitchen` to a launcher who can push there.
pub fn a_writer() -> Value {
    json!({ "full_name": "moyn-dev/kitchen", "permissions": { "admin": false, "maintain": false, "push": true, "pull": true } })
}
