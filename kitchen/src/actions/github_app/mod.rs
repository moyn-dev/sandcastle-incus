//! The Kitchen's own GitHub App: set up through GitHub's App manifest flow, kept in the
//! database with its secrets encrypted, and used for sign-in, for webhooks and for
//! installation tokens.

mod box_token;
mod installations;
mod jwt;
mod manifest;
mod oauth;
mod setup_link;
mod status;
mod webhook;

pub use self::box_token::{BoxRepository, BoxToken, BoxTokenRefused, RenewedRefused, box_token, renewed_box_token};
pub use self::installations::{
    AppUnavailable, InstallationToken, MembersReader, Named, RepositoryReader, TargetStatus, accept_url,
    installation_token, members_reader, repository_reader, sync, target_status,
};
pub use self::manifest::{
    BOX_PERMISSIONS, BoxAccess, ConversionRefused, EVENTS, ORGANIZATION_PERMISSIONS, box_permissions, convert,
    creation_url, manifest, permissions, webhook_url,
};
pub use self::oauth::{Callback, redirect_url, user};
pub use self::setup_link::{mint as mint_setup_link, redeem as redeem_setup_link};
pub use self::status::{Status, status};
pub use self::webhook::{Handled, handle, signed};
use crate::actions::github;
use crate::models::GitHubApp;

/// The stored App, if the Kitchen has been set up with one. A setup stores the new App before
/// it removes the old one, so the newest row is the App.
pub async fn stored() -> laravel::Result<Option<GitHubApp>> {
    GitHubApp::query().order_by(GitHubApp::id.desc()).first().await
}

/// Whether this Kitchen can give a Box a GitHub token: it has its own App, or GitHub is
/// simulated. A Kitchen that only signs people in with a client given at deploy cannot.
pub async fn serves_boxes() -> laravel::Result<bool> {
    Ok(github::is_simulated() || stored().await?.is_some())
}

/// Which OAuth client signs people in.
pub enum SignInClient {
    /// A client ID and secret given at deploy (`GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`).
    /// They win over a stored App, and the framework's social login reads them itself.
    Configured,
    /// The stored App's own client.
    Stored(Box<GitHubApp>),
    Missing,
}

pub async fn sign_in_client() -> laravel::Result<SignInClient> {
    if configured_client().is_some() {
        return Ok(SignInClient::Configured);
    }

    Ok(match stored().await? {
        Some(app) => SignInClient::Stored(Box::new(app)),
        None => SignInClient::Missing,
    })
}

/// The client ID and secret that GitHub's token endpoint asks for.
pub struct OAuthClient {
    pub client_id: String,
    pub client_secret: String,
}

pub async fn oauth_client() -> laravel::Result<Option<OAuthClient>> {
    if let Some(client) = configured_client() {
        return Ok(Some(client));
    }

    Ok(stored().await?.map(|app| OAuthClient {
        client_id: app.client_id.clone(),
        client_secret: app.client_secret.to_string(),
    }))
}

/// The deploy writes both settings even when the operator gave none, so an empty value is no
/// override.
fn configured_client() -> Option<OAuthClient> {
    laravel::config()
        .social
        .client("github")
        .filter(|client| !client.client_id.trim().is_empty() && !client.client_secret.trim().is_empty())
        .map(|client| OAuthClient {
            client_id: client.client_id.clone(),
            client_secret: client.client_secret.clone(),
        })
}

/// Whether the deploy gave a client ID and secret.
pub fn has_configured_client() -> bool {
    configured_client().is_some()
}
