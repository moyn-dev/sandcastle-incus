use laravel::auth::social::Token;
use laravel::session::Session;
use laravel::time::{Timestamp, ToSpan};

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

/// The person's own GitHub token as it is now, for work that asks in their name with nobody
/// waiting (the `pull-refresh` tick, #554): the one [`GitHubSource::Mcp`] gives, without renewing
/// it. In app mode and with simulated GitHub, the access token of the person's newest sign-in
/// in this process's memory; in launcher mode, the grant's access token while it lasts another
/// minute. A grant due for renewal is renewed by its own path, never here. `None` without one:
/// never the App's token, never anyone else's.
pub async fn own_token_now(user: &User) -> laravel::Result<Option<Token>> {
    if BoxTokenMode::now().is_app() || super::is_simulated() {
        return Ok(recent(user));
    }
    let Some(grant) = github_grant::read(user.id).await? else {
        return Ok(None);
    };
    let lasts = grant.expires_at > Timestamp::from(laravel::now()) + 1.minute();

    Ok(lasts.then(|| Token {
        access: grant.access_token.to_string(),
        expires_at: Some(grant.expires_at),
        refresh: None,
        scopes: Vec::new(),
    }))
}
