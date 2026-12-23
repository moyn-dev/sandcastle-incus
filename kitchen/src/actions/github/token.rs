use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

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

/// The access token of each person's newest sign-in, by GitHub ID, in this process's memory and
/// nowhere else. It is for work that outlives its request and has no session to read: an open
/// terminal ([`newest_token`]). It holds no refresh token, so it renews nothing. A person's copy
/// goes when they sign out or are cut off ([`forget_newest_token`]), and an expired one when
/// anyone signs in.
static NEWEST: LazyLock<Mutex<HashMap<u64, Token>>> = LazyLock::new(Mutex::default);

/// Keeps the person's token in their session, encrypted with `APP_KEY`, for at most an hour and
/// never past GitHub's own expiry.
pub fn remember_token(session: &Session, user: &User, token: Token) -> laravel::Result<()> {
    let access_only = Token {
        refresh: None,
        ..token.clone()
    };
    let now = Timestamp::from(laravel::now());
    keep(
        &mut NEWEST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
        user.github_id,
        access_only,
        now,
    );

    let mut until = now + 1.hour();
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

/// Drops the copy of the person's token that work without a session asks with. A terminal of
/// theirs that is still open asks with the token it was opened with from then on.
pub fn forget_newest_token(user: &User) {
    NEWEST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&user.github_id);
}

/// Puts a person's token among the newest ones, and drops everyone's that expired by `now`: the
/// people who never signed out.
fn keep(newest: &mut HashMap<u64, Token>, github_id: u64, token: Token, now: Timestamp) {
    newest.retain(|_, token| !expired(token, now));
    newest.insert(github_id, token);
}

fn expired(token: &Token, now: Timestamp) -> bool {
    token.expires_at.is_some_and(|expires_at| expires_at <= now)
}

/// The signed-in person's GitHub token. Without one that is theirs and still fresh, it fails
/// with [`GitHubTokenNeeded`], which sends a browser to GitHub and back to the same page.
pub fn token(session: &Session, user: &User) -> Result<Token, GitHubTokenNeeded> {
    held(session.get::<String>(SESSION_KEY).as_deref(), user).inspect_err(|_| forget_token(session))
}

/// [`token`] from a session's stored attributes, for work that outlives its request and reads
/// the session again: the Dashboard's stream (#567). Nothing is forgotten here.
pub fn token_in(
    attributes: &serde_json::Map<String, serde_json::Value>,
    user: &User,
) -> Result<Token, GitHubTokenNeeded> {
    held(attributes.get(SESSION_KEY).and_then(serde_json::Value::as_str), user)
}

fn held(encrypted: Option<&str>, user: &User) -> Result<Token, GitHubTokenNeeded> {
    let held: Option<HeldToken> = encrypted.and_then(|encrypted| crypt::decrypt(encrypted).ok());

    match held {
        Some(held) if held.github_id == user.github_id && Timestamp::from(laravel::now()) < held.until => {
            Ok(held.token)
        }
        _ => Err(GitHubTokenNeeded),
    }
}

/// The token for work that kept `kept` from the request that started it and still runs: the one
/// of the person's newest sign-in in any browser when that lasts longer, else `kept`. A token
/// GitHub lets expire is not renewed here, since GitHub accepts a refresh token once and that one
/// is the session's or a Launch's. Past its expiry it fails with [`GitHubTokenNeeded`].
pub fn newest_token(user: &User, kept: &Token) -> Result<Token, GitHubTokenNeeded> {
    let newest = recent(user);
    let token = match newest {
        Some(newest) if outlasts(&newest, kept) => newest,
        _ => kept.clone(),
    };
    if expired(&token, Timestamp::from(laravel::now())) {
        return Err(GitHubTokenNeeded);
    }

    Ok(token)
}

pub(super) fn recent(user: &User) -> Option<Token> {
    NEWEST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&user.github_id)
        .filter(|token| !expired(token, Timestamp::from(laravel::now())))
        .cloned()
}

/// A token without an expiry outlasts every other.
fn outlasts(token: &Token, other: &Token) -> bool {
    match (token.expires_at, other.expires_at) {
        (Some(expires_at), Some(other)) => expires_at > other,
        (None, Some(_)) => true,
        (_, None) => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use laravel::auth::social::Token;
    use laravel::time::{Timestamp, ToSpan};

    use super::keep;

    fn token(expires_at: Option<Timestamp>) -> Token {
        Token {
            access: "ghu_someone".to_owned(),
            refresh: None,
            expires_at,
            scopes: Vec::new(),
        }
    }

    #[test]
    fn a_sign_in_drops_the_expired_tokens_of_everyone() {
        let now = Timestamp::now();
        let mut newest = HashMap::from([
            (1, token(Some(now - 1.minute()))),
            (2, token(Some(now + 1.hour()))),
            (3, token(None)),
        ]);

        keep(&mut newest, 4, token(Some(now + 8.hours())), now);

        let mut kept: Vec<u64> = newest.into_keys().collect();
        kept.sort_unstable();
        assert_eq!(kept, [2, 3, 4]);
    }
}
