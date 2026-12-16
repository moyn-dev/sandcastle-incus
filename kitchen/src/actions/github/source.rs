use laravel::auth::social::Token;
use laravel::session::Session;

use super::token::{GitHubTokenNeeded, recent, token};
use crate::actions::{cli, github_grant};
use crate::config::box_token::BoxTokenMode;
use crate::models::{CliToken, User};

/// Where a request's GitHub token comes from: the browser's session, or the grant of the CLI
/// token `sc` presented. Every finder that may ask GitHub takes one, so a page and its
/// `/api/cli` endpoint apply one rule.
#[derive(Clone, Copy)]
pub enum GitHubSource<'a> {
    Session(&'a Session),
    Cli(&'a CliToken),
    /// The linked person's grant. A jot token never goes to GitHub.
    Mcp,
}

impl GitHubSource<'_> {
    /// The person's GitHub token. Without one it fails with [`super::GitHubTokenNeeded`]: a
    /// browser goes through GitHub and back, and `sc` gets a `428` and renews its grant. The CLI's
    /// token is read, not taken, and comes without its refresh token.
    pub async fn token(self, user: &User) -> laravel::Result<Token> {
        match self {
            // App mode keeps no durable user grant. Simulated permissions live in the
            // sign-in token, while the simulated launcher grant is an inert random string.
            Self::Mcp if BoxTokenMode::now().is_app() || super::is_simulated() => {
                Ok(recent(user).ok_or(GitHubTokenNeeded)?)
            }
            Self::Mcp => match github_grant::current(user).await? {
                Ok(grant) => Ok(Token {
                    access: grant.secret().to_owned(),
                    expires_at: Some(grant.expires_at),
                    refresh: None,
                    scopes: Vec::new(),
                }),
                Err(github_grant::GrantRefused::Gone) => Err(GitHubTokenNeeded.into()),
                Err(github_grant::GrantRefused::GitHubFailed) => Err(laravel::abort(503)),
            },
            Self::Session(session) => Ok(token(session, user)?),
            Self::Cli(cli_token) => cli::github_token(cli_token, user).await,
        }
    }
}
