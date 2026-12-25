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

/// An installation token in GitHub's format before 2026: `ghs_` and 36 letters and digits.
pub const BOX_TOKEN: &str = "ghs_BoxToken1234567890abcdefghijklmnopqr";

/// GitHub's id of `moyn-dev/kitchen`.
pub const REPOSITORY_ID: u64 = 4711;

/// An installation token in GitHub's stateless format: `ghs_<app id>_<JWT>`, about 520
/// characters, with `.` and `-` in it. Made up: no key signed it.
pub fn stateless_token() -> String {
    let part = |seed: &str, length: usize| -> String { seed.chars().cycle().take(length).collect() };

    format!(
        "ghs_9001_{}.{}.{}",
        part("eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9", 36),
        part("eyJpc3MiOiI5MDAxIiwiaW5zdCI6Nzd9-_Qx", 128),
        part("c2lnbmF0dXJl-_0aZ", 342),
    )
}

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

/// Everything the manifest asks for but the checks, which an installation may not have accepted
/// yet (ADR-0007).
pub fn granted() -> Value {
    json!({
        "contents": "write",
        "issues": "write",
        "members": "read",
        "metadata": "read",
        "packages": "read",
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

/// GitHub's answer to a mint: the token, with the permissions it was given, for
/// `moyn-dev/kitchen`.
pub fn minted(permissions: Value) -> client::FakeResponse {
    minted_as(BOX_TOKEN, permissions, REPOSITORY_ID, "moyn-dev/kitchen")
}

/// GitHub's answer to a mint of `token` for the one repository with `id`, which is called
/// `full_name` now.
pub fn minted_as(token: &str, permissions: Value, id: u64, full_name: &str) -> client::FakeResponse {
    client::response().status(201).json(json!({
        "token": token,
        "expires_at": "2099-01-01T00:00:00Z",
        "permissions": permissions,
        "repository_selection": "selected",
        "repositories": [{ "id": id, "full_name": full_name }],
    }))
}

/// GitHub minting what it is asked for: the request's permissions, for the repository whose id
/// the request names, called `full_name` now. A request for another id gets GitHub's `422`.
pub fn mints(id: u64, full_name: &'static str) -> impl Fn(&client::Request) -> client::FakeResponse + Send + Sync {
    move |request| {
        let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
        if body["repository_ids"] != json!([id]) {
            return client::response()
                .status(422)
                .json(json!({ "message": "Validation Failed" }));
        }

        minted_as(BOX_TOKEN, body["permissions"].clone(), id, full_name)
    }
}

/// GitHub's answer to "what may this account do on the repository": `permission` is `admin`,
/// `write`, `read` or `none`.
pub fn may(permission: &str, login: &str, github_id: u64) -> Value {
    json!({ "permission": permission, "role_name": permission, "user": { "login": login, "id": github_id } })
}

pub const PERMISSION_PATH: &str = "api.github.com/repos/moyn-dev/kitchen/collaborators/bob/permission";

/// The permissions a Box's token asks for at write access.
pub fn box_write() -> Value {
    json!({ "contents": "write", "issues": "write", "metadata": "read", "packages": "read", "pull_requests": "write" })
}

/// The permissions a Box's token asks for at read access, from an installation that granted all.
pub fn box_read() -> Value {
    json!({ "contents": "read", "issues": "read", "metadata": "read", "packages": "read", "pull_requests": "read" })
}

/// `permissions` without `packages: read`: what a Box's token asks for where the installation has
/// not granted it, or where the repository's `kitchen-setup.toml` says `packages = "none"`.
pub fn without_packages(mut permissions: Value) -> Value {
    permissions.as_object_mut().expect("permissions").remove("packages");

    permissions
}

/// Whether a request is the mint of a Box's token for the repository with `id` alone, asking
/// for `permissions`.
pub fn is_box_mint(request: &client::Request, id: u64, permissions: &Value) -> bool {
    let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();

    request.url().ends_with("/app/installations/77/access_tokens")
        && body["repository_ids"] == json!([id])
        && body.get("repositories").is_none()
        && &body["permissions"] == permissions
}

/// GitHub's answer about `moyn-dev/kitchen` to a launcher who can push there.
pub fn a_writer() -> Value {
    json!({ "id": REPOSITORY_ID, "full_name": "moyn-dev/kitchen", "created_at": "2020-01-01T00:00:00Z", "permissions": { "admin": false, "maintain": false, "push": true, "pull": true } })
}

/// GitHub's answer about `moyn-dev/kitchen` to a launcher who can read it and not push.
pub fn a_reader() -> Value {
    json!({ "id": REPOSITORY_ID, "full_name": "moyn-dev/kitchen", "created_at": "2020-01-01T00:00:00Z", "permissions": { "admin": false, "maintain": false, "push": false, "pull": true } })
}

/// The token GitHub mints for `moyn-dev/kitchen` together with other repositories.
pub const SET_TOKEN: &str = "ghs_SetToken1234567890abcdefghijklmnopqr";

/// The App's token for the metadata of every repository of the installation.
pub const ALL_TOKEN: &str = "ghs_AllToken1234567890abcdefghijklmnopqr";

/// GitHub's ids of `moyn-dev/studio` and `moyn-dev/docs`.
pub const STUDIO_ID: u64 = 5001;
pub const DOCS_ID: u64 = 5002;

/// GitHub minting for the repositories it knows, by id: [`BOX_TOKEN`] for `moyn-dev/kitchen`
/// alone, [`SET_TOKEN`] for it with others, and [`ALL_TOKEN`] for a request that names no
/// repository. A request that names an id it does not know gets GitHub's `422`.
pub fn mints_among(
    known: &'static [(u64, &'static str)],
) -> impl Fn(&client::Request) -> client::FakeResponse + Send + Sync {
    move |request| {
        let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
        let Some(ids) = body["repository_ids"].as_array() else {
            return client::response().status(201).json(json!({
                "token": ALL_TOKEN,
                "expires_at": "2099-01-01T00:00:00Z",
                "permissions": body["permissions"],
                "repository_selection": "all",
            }));
        };
        let named: Option<Vec<Value>> = ids
            .iter()
            .map(|id| {
                known
                    .iter()
                    .find(|(known, _)| Some(*known) == id.as_u64())
                    .map(|(id, full_name)| json!({ "id": id, "full_name": full_name }))
            })
            .collect();
        let Some(named) = named else {
            return client::response()
                .status(422)
                .json(json!({ "message": "Validation Failed" }));
        };

        client::response().status(201).json(json!({
            "token": if ids.len() == 1 { BOX_TOKEN } else { SET_TOKEN },
            "expires_at": "2099-01-01T00:00:00Z",
            "permissions": body["permissions"],
            "repository_selection": "selected",
            "repositories": named,
        }))
    }
}

/// GitHub's answer about a repository of `moyn-dev` to someone with `access` there: `admin`,
/// `write` or `read`.
pub fn a_repository(id: u64, full_name: &str, access: &str) -> Value {
    json!({
        "id": id,
        "full_name": full_name,
        "created_at": "2020-01-01T00:00:00Z",
        "permissions": { "admin": access == "admin", "maintain": false, "push": access != "read", "pull": true },
    })
}

/// The ids a mint asked for, when the request is one.
pub fn minted_ids(request: &client::Request) -> Option<Value> {
    let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();

    (request.url().ends_with("/access_tokens") && body.get("repository_ids").is_some())
        .then(|| body["repository_ids"].clone())
}
