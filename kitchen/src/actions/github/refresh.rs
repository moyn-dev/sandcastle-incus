use laravel::http::client;
use laravel::time::Timestamp;
use serde::Deserialize;

use crate::actions::github_app;
use crate::config::github::GitHub;

/// A user token GitHub issued for a refresh token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renewed {
    pub access_token: String,
    pub refresh_token: String,
    /// Seconds since 1970.
    pub expires_at: i64,
}

/// GitHub did not renew the token. The reason is GitHub's `error` word, such as
/// `bad_refresh_token` for one that was used or has expired.
#[derive(Debug, thiserror::Error)]
#[error("GitHub did not renew the token ({reason}).")]
pub struct RefreshRefused {
    pub reason: String,
}

/// What simulated GitHub hands a Box as its refresh token, and accepts back.
pub(super) const SIMULATED_REFRESH_TOKEN: &str = "simulated_refresh_token";

/// Where a Box renews its GitHub token: the Kitchen's own address, from `APP_URL`.
pub fn refresh_url() -> String {
    format!("{}/api/github-token", laravel::config().app.url.trim_end_matches('/'))
}

/// Trades a Box's refresh token for a new user token. The refresh token is the credential; the
/// GitHub App's client secret, which GitHub also asks for, never leaves the Kitchen. Nothing is
/// stored.
pub async fn refresh(refresh_token: &str) -> laravel::Result<Result<Renewed, RefreshRefused>> {
    let now = Timestamp::from(laravel::now()).as_second();
    let config = laravel::config();
    if config.section::<GitHub>().simulate_token.is_some() {
        if refresh_token != SIMULATED_REFRESH_TOKEN {
            return Ok(Err(RefreshRefused {
                reason: "bad_refresh_token".to_owned(),
            }));
        }
        return Ok(Ok(Renewed {
            access_token: format!("simulated_{now}"),
            refresh_token: SIMULATED_REFRESH_TOKEN.to_owned(),
            expires_at: now + 8 * 3600,
        }));
    }

    #[derive(Deserialize)]
    struct Grant {
        access_token: Option<String>,
        refresh_token: Option<String>,
        expires_in: Option<i64>,
        error: Option<String>,
    }

    let Some(app) = github_app::oauth_client().await? else {
        return Err(laravel::Error::msg(
            "the Kitchen has no GitHub App, and no client ID and secret were given at deploy",
        ));
    };
    let response = client::post(format!(
        "{}/login/oauth/access_token",
        config.social.github_url.trim_end_matches('/')
    ))
    .form([
        ("client_id", app.client_id.as_str()),
        ("client_secret", app.client_secret.as_str()),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ])
    .accept("application/json")
    .await?;
    let grant: Option<Grant> = response.json().ok();

    Ok(match grant {
        Some(Grant {
            access_token: Some(access_token),
            refresh_token: Some(refresh_token),
            expires_in: Some(expires_in),
            ..
        }) if token_shaped(&access_token) && token_shaped(&refresh_token) => Ok(Renewed {
            access_token,
            refresh_token,
            expires_at: now + expires_in,
        }),
        grant => {
            let reason: String = grant
                .and_then(|grant| grant.error)
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_lowercase() || *c == '_')
                .collect();
            Err(RefreshRefused {
                reason: if reason.is_empty() {
                    "no answer".to_owned()
                } else {
                    reason
                },
            })
        }
    })
}

/// What `images/box/github-token.sh` accepts as a token.
fn token_shaped(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
