//! A person's GitHub grant (#409): the GitHub App user token of their newest sign-in and its
//! refresh token, kept in the Kitchen encrypted with `APP_KEY`. In `launcher` mode a Box gets the
//! grant's access token and renews it here; the refresh token never leaves the Kitchen.
//!
//! GitHub ends the old access token and the old refresh token when it refreshes, and all of a
//! person's Boxes share the one grant. So a refresh is one at a time per person: a lock in the
//! `database` cache store, which the server and the queue worker share, lets one caller ask
//! GitHub while the others wait and then read what it wrote. The write is conditional as well:
//! it lands only while the row still has the `generation` the refresh read, so a sign-in that
//! wrote a newer pair in between wins, and the refresh reads again. A refresh whose write fails
//! after GitHub answered loses the grant: the person signs in again.

use std::fmt;

use laravel::auth::social::Token;
use laravel::cache::{self, LockTimeout};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;

use crate::actions::github;
use crate::actions::github_app::{self, InstallationToken};
use crate::models::{GitHubGrant, User};

/// A grant's access token is refreshed when it ends within this many minutes. `github-token.sh`
/// renews within ten minutes of the end too, so every Box of a person moves to the new token at
/// about the same time.
const REFRESH_AHEAD_MINUTES: i64 = 10;

/// The store whose locks the server and the queue worker share.
const LOCK_STORE: &str = "database";

/// How long a refresh may hold the person's lock, and how long another caller waits for it.
const LOCK_SECONDS: i64 = 30;
const WAIT_SECONDS: i64 = 15;

/// How often a refresh reads the grant again when a sign-in wrote over it meanwhile.
const TRIES: u32 = 3;

/// How long simulated GitHub's user tokens live, as GitHub's own do.
const SIMULATED_HOURS: i64 = 8;

/// The access token of a person's grant and when GitHub ends it. Never the refresh token.
#[derive(Clone)]
pub struct GrantToken {
    access: String,
    pub expires_at: Timestamp,
}

impl GrantToken {
    pub fn secret(&self) -> &str {
        &self.access
    }
}

impl fmt::Debug for GrantToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GrantToken([redacted])")
    }
}

/// Why the grant gives no token now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRefused {
    /// The Kitchen holds no grant of the person's, or GitHub ended it. The person signs in again.
    Gone,
    /// GitHub did not answer the refresh, answered `5xx`, or another refresh held the person's
    /// lock too long. Asking again may give a token.
    GitHubFailed,
}

/// Keeps the token of a sign-in as the person's grant, in the place of any before it. A token
/// without a refresh token or an end, or not shaped like a user token, is not kept. With
/// simulated GitHub the grant is a simulated user token that reaches nothing.
pub async fn keep(user: &User, token: &Token) -> laravel::Result<()> {
    let (Some(refresh), Some(expires_at)) = (&token.refresh, token.expires_at) else {
        tracing::warn!(
            user = user.id,
            "a sign-in's GitHub token has no refresh token or no end, so no grant is kept and launcher-mode Launches stop: the sign-in client must be a GitHub App that expires user tokens"
        );
        return Ok(());
    };
    let pair = if github::is_simulated() {
        Pair::simulated(expires_at)
    } else if InstallationToken::shaped(&token.access) {
        Pair {
            access: token.access.clone(),
            refresh: refresh.clone(),
            expires_at,
            refresh_expires_at: None,
        }
    } else {
        tracing::warn!(
            user = user.id,
            "a sign-in's GitHub token is not a user token and is not kept"
        );
        return Ok(());
    };

    let written = update!(GitHubGrant::query().filter(GitHubGrant::user_id.eq(user.id)) {
        access_token: &pair.access,
        refresh_token: &pair.refresh,
        expires_at: pair.expires_at,
        refresh_expires_at: pair.refresh_expires_at,
        generation += 1,
    })
    .await?;
    if written == 0 {
        create!(GitHubGrant {
            user_id: user.id,
            access_token: &pair.access,
            refresh_token: &pair.refresh,
            expires_at: pair.expires_at,
            refresh_expires_at: pair.refresh_expires_at,
            // Never a generation an earlier row of the person had: a refresh that read a row
            // which was then forgotten must not write over the next sign-in's row.
            generation: first_generation(),
        })
        .await?;
    }

    Ok(())
}

/// The person's grant goes: sign-out, a cut-off, a CLI token that ends.
pub async fn forget(user_id: u64) -> laravel::Result<()> {
    GitHubGrant::query()
        .filter(GitHubGrant::user_id.eq(user_id))
        .delete()
        .await?;

    Ok(())
}

/// The grant's access token, refreshed first when it ends within [`REFRESH_AHEAD_MINUTES`].
/// Never a token that has ended.
pub async fn current(user: &User) -> laravel::Result<Result<GrantToken, GrantRefused>> {
    let Some(grant) = read(user.id).await? else {
        return Ok(Err(GrantRefused::Gone));
    };
    if !due(&grant) {
        return Ok(Ok(token_of(&grant)));
    }

    let name = format!("github-grant:refresh:{}", user.id);
    let lock = cache::store(LOCK_STORE)?.lock(&name, LOCK_SECONDS.seconds());
    match lock.block(WAIT_SECONDS.seconds()).get(|| refresh(user.id)).await {
        Ok(answer) => Ok(answer),
        Err(error) if error.is::<LockTimeout>() => {
            tracing::warn!(
                user = user.id,
                "another refresh of a GitHub grant held its lock too long"
            );
            Ok(Err(GrantRefused::GitHubFailed))
        }
        Err(error) => Err(error),
    }
}

/// Under the person's lock. A caller that waited for it finds the token the one before it
/// wrote, and asks GitHub nothing.
async fn refresh(user_id: u64) -> laravel::Result<Result<GrantToken, GrantRefused>> {
    for _ in 0..TRIES {
        let Some(grant) = read(user_id).await? else {
            return Ok(Err(GrantRefused::Gone));
        };
        if !due(&grant) {
            return Ok(Ok(token_of(&grant)));
        }
        if let Some(answer) = refresh_as_read(&grant).await? {
            return Ok(answer);
        }
    }

    Err(laravel::Error::msg(format!(
        "the GitHub grant of user {user_id} kept changing while it was refreshed"
    )))
}

/// One refresh of the grant as `read` held it. `None`, and nothing written, when the row is no
/// longer the one `read` was: a sign-in wrote a newer pair while GitHub was asked, and the
/// caller reads again.
pub async fn refresh_as_read(read: &GitHubGrant) -> laravel::Result<Option<Result<GrantToken, GrantRefused>>> {
    Ok(match refreshed(read).await? {
        Refreshed::Pair(pair) => write_over(read, &pair).await?.then(|| Ok(pair.token())),
        Refreshed::Gone => forget_as_read(read).await?.then_some(Err(GrantRefused::Gone)),
        Refreshed::Failed => Some(Err(GrantRefused::GitHubFailed)),
    })
}

/// The person's grant as it is stored. A test hands [`refresh_as_read`] a row read before
/// another writer ran.
pub async fn read(user_id: u64) -> laravel::Result<Option<GitHubGrant>> {
    GitHubGrant::first_where(GitHubGrant::user_id.eq(user_id)).await
}

fn first_generation() -> u64 {
    u64::try_from(Timestamp::from(laravel::now()).as_microsecond()).unwrap_or_default()
}

fn due(grant: &GitHubGrant) -> bool {
    Timestamp::from(laravel::now()) + REFRESH_AHEAD_MINUTES.minutes() >= grant.expires_at
}

fn token_of(grant: &GitHubGrant) -> GrantToken {
    GrantToken {
        access: grant.access_token.to_string(),
        expires_at: grant.expires_at,
    }
}

/// Writes a refreshed pair while the row is the one the refresh read.
async fn write_over(read: &GitHubGrant, pair: &Pair) -> laravel::Result<bool> {
    let grants = GitHubGrant::query()
        .filter(GitHubGrant::user_id.eq(read.user_id) & GitHubGrant::generation.eq(read.generation));
    let written = update!(grants {
        access_token: &pair.access,
        refresh_token: &pair.refresh,
        expires_at: pair.expires_at,
        refresh_expires_at: pair.refresh_expires_at,
        generation += 1,
    })
    .await?;

    Ok(written == 1)
}

/// GitHub refused the refresh token the refresh read. When a sign-in wrote a newer pair
/// meanwhile, that one stays.
async fn forget_as_read(read: &GitHubGrant) -> laravel::Result<bool> {
    let forgotten = GitHubGrant::query()
        .filter(GitHubGrant::user_id.eq(read.user_id) & GitHubGrant::generation.eq(read.generation))
        .delete()
        .await?;

    Ok(forgotten == 1)
}

/// An access token with its refresh token, as GitHub or simulated GitHub gave them.
struct Pair {
    access: String,
    refresh: String,
    expires_at: Timestamp,
    refresh_expires_at: Option<Timestamp>,
}

impl Pair {
    /// A user token that reaches nothing, of GitHub's shape.
    fn simulated(expires_at: Timestamp) -> Self {
        Self {
            access: format!("ghu_{}", laravel::str::random(36)),
            refresh: format!("ghr_{}", laravel::str::random(76)),
            expires_at,
            refresh_expires_at: None,
        }
    }

    fn token(&self) -> GrantToken {
        GrantToken {
            access: self.access.clone(),
            expires_at: self.expires_at,
        }
    }
}

enum Refreshed {
    Pair(Pair),
    /// GitHub refused the refresh token: it was used, revoked or has ended.
    Gone,
    /// No answer GitHub meant: no response, a `5xx`, a rate limit, or something unreadable.
    Failed,
}

/// GitHub's answer to a refresh with the grant's refresh token. A refresh token whose own end
/// has passed is not sent.
async fn refreshed(grant: &GitHubGrant) -> laravel::Result<Refreshed> {
    #[derive(Deserialize)]
    struct Answer {
        access_token: Option<String>,
        refresh_token: Option<String>,
        expires_in: Option<i64>,
        refresh_token_expires_in: Option<i64>,
        error: Option<String>,
    }

    let now = Timestamp::from(laravel::now());
    if grant.refresh_expires_at.is_some_and(|ends| ends <= now) {
        return Ok(Refreshed::Gone);
    }
    if github::is_simulated() {
        return Ok(Refreshed::Pair(Pair::simulated(now + SIMULATED_HOURS.hours())));
    }
    let Some(oauth) = github_app::oauth_client().await? else {
        tracing::warn!(
            user = grant.user_id,
            "a GitHub grant cannot be refreshed: the Kitchen has no client"
        );
        return Ok(Refreshed::Failed);
    };

    let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();
    let sent = client::post(format!("{web}/login/oauth/access_token"))
        .form([
            ("grant_type", "refresh_token"),
            ("refresh_token", grant.refresh_token.as_str()),
            ("client_id", oauth.client_id.as_str()),
            ("client_secret", oauth.client_secret.as_str()),
        ])
        .accept("application/json")
        .timeout(10.seconds())
        .await;
    let response = match sent {
        Ok(response) if response.successful() => response,
        Ok(response) => {
            tracing::warn!(user = grant.user_id, status = %response.status(), "GitHub refused to refresh a grant");
            return Ok(Refreshed::Failed);
        }
        Err(error) => {
            tracing::warn!(user = grant.user_id, %error, "GitHub could not be asked to refresh a grant");
            return Ok(Refreshed::Failed);
        }
    };
    let Ok(answer) = response.json::<Answer>() else {
        tracing::warn!(
            user = grant.user_id,
            "GitHub answered a grant's refresh with something unreadable"
        );
        return Ok(Refreshed::Failed);
    };

    Ok(match answer {
        Answer {
            access_token: Some(access),
            refresh_token: Some(refresh),
            expires_in: Some(seconds),
            refresh_token_expires_in,
            ..
        } if InstallationToken::shaped(&access) => Refreshed::Pair(Pair {
            access,
            refresh,
            expires_at: now + seconds.seconds(),
            refresh_expires_at: refresh_token_expires_in.map(|seconds| now + seconds.seconds()),
        }),
        Answer { error: Some(error), .. } if error == "bad_refresh_token" || error == "invalid_grant" => {
            Refreshed::Gone
        }
        Answer { error, .. } => {
            tracing::warn!(
                user = grant.user_id,
                error = error.as_deref().unwrap_or("no token"),
                "GitHub answered a grant's refresh without a user token"
            );
            Refreshed::Failed
        }
    })
}
