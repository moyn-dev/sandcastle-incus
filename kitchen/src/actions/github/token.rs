use laravel::auth::social::Token;
use laravel::crypt;
use laravel::errors::Status;
use laravel::session::Session;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::models::User;

const SESSION_KEY: &str = "github_token";

/// The signed-in person's GitHub token, kept encrypted in their session and nowhere else.
#[derive(Serialize, Deserialize)]
struct HeldToken {
    github_id: u64,
    token: Token,
    until: Timestamp,
}

/// The signed-in person has no usable GitHub token. A browser is sent through GitHub again,
/// which answers without asking when the person already authorized the GitHub App.
#[derive(Debug, thiserror::Error, Status)]
#[error("Sign in with GitHub again to continue.")]
#[status(401)]
pub struct GitHubTokenNeeded;

/// Keeps the person's token in their session, encrypted with `APP_KEY`, for at most an hour and
/// never past GitHub's own expiry.
pub fn remember_token(session: &Session, user: &User, token: Token) -> laravel::Result<()> {
    let mut until = Timestamp::from(laravel::now()) + 1.hour();
    if let Some(expires_at) = token.expires_at {
        until = until.min(expires_at - 1.minute());
    }

    let held = HeldToken {
        github_id: user.github_id,
        token,
        until,
    };
    session.put(SESSION_KEY, crypt::encrypt(held)?);

    Ok(())
}

pub fn forget_token(session: &Session) {
    session.forget(SESSION_KEY);
}

/// The signed-in person's GitHub token. Without one that is theirs and still fresh, it fails
/// with [`GitHubTokenNeeded`], which sends a browser to GitHub and back to the same page.
pub fn token(session: &Session, user: &User) -> Result<Token, GitHubTokenNeeded> {
    let held: Option<HeldToken> = session
        .get::<String>(SESSION_KEY)
        .and_then(|encrypted| crypt::decrypt(&encrypted).ok());

    match held {
        Some(held) if held.github_id == user.github_id && Timestamp::from(laravel::now()) < held.until => {
            Ok(held.token)
        }
        _ => {
            forget_token(session);
            Err(GitHubTokenNeeded)
        }
    }
}
