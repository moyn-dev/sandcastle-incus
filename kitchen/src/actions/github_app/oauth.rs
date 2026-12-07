//! GitHub's web flow, with the client given at deploy or the stored App's. The framework's social
//! login reads its client ID and secret from the configuration once, at start, while the stored
//! App appears as the Kitchen runs, and it keeps GitHub's response to itself, so a rate limit
//! would have no reset time. So the Kitchen does the same steps itself: a random state and a PKCE
//! challenge kept in the session, each good for one callback.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use laravel::auth::social::{Error, Token};
use laravel::http::client;
use laravel::session::Session;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::OAuthClient;
use crate::actions::github::{self, Person, RateLimited};

const SESSION_KEY: &str = "github_app.sign_in";

#[derive(Serialize, Deserialize)]
struct PendingSignIn {
    state: String,
    verifier: String,
}

/// Why a callback signed nobody in.
#[derive(Debug, thiserror::Error)]
pub enum CallbackFailed {
    #[error(transparent)]
    Refused(#[from] Error),
    /// GitHub limits the rate of the person's token, or of the token exchange.
    #[error(transparent)]
    RateLimited(#[from] RateLimited),
}

/// What GitHub put in the callback's query.
#[laravel::query]
pub struct Callback {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

fn callback_url() -> String {
    laravel::url::to("/auth/github/callback")
}

fn web_url() -> String {
    laravel::config().social.github_url.trim_end_matches('/').to_owned()
}

/// Where to send the person to authorize the App, having noted the sign-in in their session.
pub fn redirect_url(session: &Session, client: &OAuthClient) -> String {
    let pending = PendingSignIn {
        state: laravel::str::random(40),
        verifier: laravel::str::random(64),
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(pending.verifier.as_bytes()));
    let url = format!(
        "{}/login/oauth/authorize?client_id={}&redirect_uri={}&response_type=code&state={}&code_challenge={challenge}&code_challenge_method=S256",
        web_url(),
        query_encoded(&client.client_id),
        query_encoded(&callback_url()),
        pending.state,
    );
    session.put(SESSION_KEY, &pending);

    url
}

/// The person GitHub sent back, with their token. The callback must carry the state of a sign-in
/// this session started, and each state works once.
pub async fn user(
    session: &Session,
    client: &OAuthClient,
    callback: Callback,
) -> Result<(Person, Token), CallbackFailed> {
    let pending: Option<PendingSignIn> = session.pull(SESSION_KEY);
    if let Some(error) = callback.error {
        if error == "access_denied" {
            return Err(Error::Denied.into());
        }
        return Err(Error::Provider(format!("GitHub returned `{error}` to the callback")).into());
    }
    let pending = pending
        .filter(|pending| {
            callback
                .state
                .as_deref()
                .is_some_and(|state| bool::from(state.as_bytes().ct_eq(pending.state.as_bytes())))
        })
        .ok_or(Error::InvalidState)?;
    let code = callback.code.ok_or(Error::InvalidState)?;

    let token = exchange(client, &code, &pending.verifier).await?;
    let person = person(&token).await?;

    Ok((person, token))
}

async fn exchange(oauth: &OAuthClient, code: &str, verifier: &str) -> Result<Token, CallbackFailed> {
    #[derive(Deserialize)]
    struct Grant {
        access_token: Option<String>,
        refresh_token: Option<String>,
        expires_in: Option<i64>,
        error: Option<String>,
    }

    let response = client::post(format!("{}/login/oauth/access_token", web_url()))
        .form([
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", callback_url().as_str()),
            ("client_id", oauth.client_id.as_str()),
            ("client_secret", oauth.client_secret.as_str()),
            ("code_verifier", verifier),
        ])
        .accept("application/json")
        .await
        .map_err(|error| Error::Provider(format!("couldn't reach GitHub's token endpoint: {error}")))?;
    if let Some(limited) = RateLimited::of(&response) {
        return Err(limited.into());
    }
    let grant: Grant = response.json().map_err(|_| {
        Error::Provider(format!(
            "GitHub answered the token exchange with HTTP {}",
            response.status().as_u16()
        ))
    })?;

    match grant {
        Grant {
            access_token: Some(access),
            refresh_token,
            expires_in,
            ..
        } => Ok(Token {
            access,
            refresh: refresh_token,
            expires_at: expires_in.map(|seconds| Timestamp::from(laravel::now()) + seconds.seconds()),
            scopes: Vec::new(),
        }),
        Grant { error, .. } => Err(Error::Provider(format!(
            "GitHub refused the token exchange with `{}`",
            error.unwrap_or_else(|| "no token".to_owned())
        ))
        .into()),
    }
}

async fn person(token: &Token) -> Result<Person, CallbackFailed> {
    #[derive(Deserialize)]
    struct Profile {
        id: u64,
        login: String,
        name: Option<String>,
        avatar_url: Option<String>,
    }

    let response = client::get(format!("{}/user", github::api_url()))
        .token(&token.access)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await
        .map_err(|error| Error::Provider(format!("couldn't reach GitHub for the profile: {error}")))?;
    if let Some(limited) = RateLimited::of(&response) {
        return Err(limited.into());
    }
    if !response.successful() {
        return Err(Error::Provider(format!(
            "GitHub answered the profile request with HTTP {}",
            response.status().as_u16()
        ))
        .into());
    }
    let profile: Profile = response
        .json()
        .map_err(|_| Error::Provider("GitHub's profile has no ID or login".to_owned()))?;

    Ok(Person {
        id: profile.id,
        login: profile.login,
        name: profile.name,
        avatar_url: profile.avatar_url,
    })
}

fn query_encoded(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
