use laravel::auth::social::Token;
use laravel::session::Session;

use super::token::token;
use crate::actions::cli;
use crate::models::{CliToken, User};

/// Where a request's GitHub token comes from: the browser's session, or the grant of the CLI
/// token `sc` presented. Every finder that may ask GitHub takes one, so a page and its
/// `/api/cli` endpoint apply one rule.
#[derive(Clone, Copy)]
pub enum GitHubSource<'a> {
    Session(&'a Session),
    Cli(&'a CliToken),
}

impl GitHubSource<'_> {
    /// The person's GitHub token. Without one it fails with [`super::GitHubTokenNeeded`]: a
    /// browser goes through GitHub and back, and `sc` gets a `428` and renews its grant. The CLI's
    /// token is read, not taken, and comes without its refresh token.
    pub async fn token(self, user: &User) -> laravel::Result<Token> {
        match self {
            Self::Session(session) => Ok(token(session, user)?),
            Self::Cli(cli_token) => cli::github_token(cli_token, user).await,
        }
    }
}
