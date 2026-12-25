//! X's app-only key (#613, `docs/adr/0010-x-key-page.md`): the key a Kitchen admin saved on
//! `/admin/x-key`, else `KITCHEN_X_BEARER_TOKEN`. [`x_key`] is its one reader, [`x_source`] says
//! where it comes from without decrypting it, and [`request`] is the only way it is sent: to
//! `KITCHEN_X_API_URL`, with no redirect followed and no retry.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use laravel::db;
use laravel::http::client::{self, PendingRequest, reqwest};
use laravel::model::row;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::redact;
use crate::config::links::Links;
use crate::models::{User, XApiKey};

/// The key's value. Its `Debug` prints a placeholder, so no log line or error holds it.
#[derive(Clone, PartialEq, Eq, Deserialize, Newtype)]
pub struct XKey(String);

impl std::fmt::Debug for XKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("XKey(..)")
    }
}

impl XKey {
    /// What an admin pasted, trimmed. Empty, or with whitespace or a control character inside,
    /// is refused without asking X. Nothing else is: X's keys hold escapes such as `%3D`, so the
    /// value is never URL-decoded.
    pub fn parse(pasted: &str) -> Result<Self, &'static str> {
        let key = pasted.trim();
        if key.is_empty() {
            return Err("Paste X's Bearer Token.");
        }
        if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("X's Bearer Token has no spaces, line breaks or control characters inside. Paste it again.");
        }

        Ok(Self(key.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// Where the key the Kitchen uses comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum XSource {
    /// A Kitchen admin saved it on the page. It wins over the deploy setting.
    Page,
    DeploySetting,
    None,
}

/// The saved key cannot be decrypted, which is what an `APP_KEY` change without
/// `APP_PREVIOUS_KEYS` leaves behind. The deploy setting is not used in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "The Kitchen cannot decrypt the X key saved on /admin/x-key, so it reads no X posts. That is what a changed \
     APP_KEY leaves behind: an operator puts the key it was written with into APP_PREVIOUS_KEYS, or a Kitchen admin \
     rotates the key at X and saves it again, or deletes it."
)]
pub struct XKeyUnreadable;

/// The key the Kitchen uses: the saved one, else `KITCHEN_X_BEARER_TOKEN`, else `None`. A saved
/// key that cannot be decrypted is the error [`XKeyUnreadable`]. Read each time: no process keeps
/// it.
pub async fn x_key() -> laravel::Result<Option<XKey>> {
    match stored().await? {
        Ok(Some(key)) => Ok(Some(key)),
        Ok(None) => Ok(deploy_setting()),
        Err(unreadable) => Err(unreadable.into()),
    }
}

/// Where the key comes from: whether a row exists, beside the deploy setting. Decrypts nothing.
pub async fn x_source() -> laravel::Result<XSource> {
    if XApiKey::query().exists().await? {
        return Ok(XSource::Page);
    }

    Ok(match deploy_setting() {
        Some(_) => XSource::DeploySetting,
        None => XSource::None,
    })
}

/// Every X key redaction must know: the deploy setting and the saved key, whichever is in effect,
/// each also as an agent that URL-decodes it would print it (`%2F` as `/`). A saved key that
/// cannot be decrypted is left out, and the X key shape in `redact` stands in for it (ADR-0010
/// decision 7): one warning, at most once an hour per process, never the value.
pub async fn known() -> laravel::Result<Vec<String>> {
    let mut keys: Vec<String> = deploy_setting().map(|key| key.0).into_iter().collect();
    match stored().await? {
        Ok(Some(key)) => keys.push(key.0),
        Ok(None) => {}
        Err(_) => warn_unreadable(),
    }
    let decoded: Vec<String> = keys.iter().filter_map(|key| percent_decoded(key)).collect();
    keys.extend(decoded);

    Ok(keys)
}

/// `key` with each `%XX` escape decoded, when it has one and decodes to UTF-8.
fn percent_decoded(key: &str) -> Option<String> {
    let bytes = key.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|pair| std::str::from_utf8(pair).ok());
        match (bytes[i], hex.and_then(|pair| u8::from_str_radix(pair, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }

    String::from_utf8(out).ok().filter(|decoded| decoded != key)
}

/// Whether a saved key can be decrypted. The page asks this to say so; the value is dropped here.
pub async fn readable() -> laravel::Result<bool> {
    Ok(stored().await?.is_ok())
}

/// What the page shows of a saved key: its plain columns, never the key.
#[derive(Debug, db::FromRow)]
pub struct Saved {
    pub set_by_login: String,
    pub set_at: Timestamp,
    pub checked_at: Timestamp,
}

pub async fn saved() -> laravel::Result<Option<Saved>> {
    db::table("x_api_keys")
        .select(["set_by_login", "set_at", "checked_at"])
        .first::<Saved>()
        .await
}

/// Whether `KITCHEN_X_BEARER_TOKEN` is set, whatever the page holds.
pub fn deploy_setting_set() -> bool {
    deploy_setting().is_some()
}

/// A `GET` to X's API with the key, within 10 seconds. It follows no redirect and is never
/// retried, so the key reaches `KITCHEN_X_API_URL` alone.
pub fn request(url: &str, key: &XKey) -> PendingRequest {
    client::get(url)
        .token(key.expose())
        .timeout(10.seconds())
        .configure_transport(|transport| {
            transport
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
        })
}

/// X's answer to a key, at a save (ADR-0010 decision 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    Accepted,
    NoCredit,
    Refused,
    RefusedOrNoV2,
    Wait,
    NoAnswer,
}

impl Checked {
    fn of(status: Option<u16>) -> Self {
        match status {
            Some(200) => Self::Accepted,
            Some(402) => Self::NoCredit,
            Some(401) => Self::Refused,
            Some(403) => Self::RefusedOrNoV2,
            Some(429) => Self::Wait,
            _ => Self::NoAnswer,
        }
    }

    pub fn stores(self) -> bool {
        matches!(self, Self::Accepted | Self::NoCredit)
    }

    /// What the page says.
    pub fn sentence(self) -> &'static str {
        match self {
            Self::Accepted => "The key is saved.",
            Self::NoCredit => "Saved, but X says the app has no credit left, so previews fail until it has.",
            Self::Refused => "X refused the key.",
            Self::RefusedOrNoV2 => "X refused the key, or this X app may not use X's API v2.",
            Self::Wait => "X asks to wait; try again in a few minutes.",
            Self::NoAnswer => "X did not answer; try again.",
        }
    }

    /// The log line's outcome.
    fn outcome(self) -> &'static str {
        match self {
            Self::Accepted => "stored",
            Self::NoCredit => "stored without credit",
            Self::Refused | Self::RefusedOrNoV2 => "refused by X",
            Self::Wait => "X asks to wait",
            Self::NoAnswer => "X did not answer",
        }
    }
}

/// Asks X with `key` (its usage endpoint, which reads no post) and stores it when X accepts it. An
/// upsert on `singleton`: of two saves at once, the last wins. X's answer body is neither kept nor
/// logged.
pub async fn save(admin: &User, key: &XKey) -> laravel::Result<Checked> {
    let api = laravel::config()
        .section::<Links>()
        .x_api_url
        .trim_end_matches('/')
        .to_owned();
    let answer = request(&format!("{api}/2/usage/tweets"), key).await;
    let checked = Checked::of(answer.ok().map(|response| response.status().as_u16()));
    let checked_at = laravel::now();

    if checked.stores() {
        XApiKey::upsert(
            row!([XApiKey {
                singleton: 1_i64,
                bearer_token: key.expose(),
                set_by_login: admin.login.as_str(),
                set_at: checked_at.clone(),
                checked_at: checked_at,
            }]),
            [XApiKey::singleton],
            (
                XApiKey::bearer_token,
                XApiKey::set_by_login,
                XApiKey::set_at,
                XApiKey::checked_at,
            ),
        )
        .await?;
    }
    tracing::info!(admin = %admin.login, outcome = checked.outcome(), "a Kitchen admin changed the X key");

    Ok(checked)
}

/// Removes the saved key with a query that never loads the row, so it works when the key is
/// unreadable.
pub async fn remove(admin: &User) -> laravel::Result<()> {
    XApiKey::query().delete().await?;
    tracing::info!(admin = %admin.login, outcome = "deleted", "a Kitchen admin changed the X key");

    Ok(())
}

async fn stored() -> laravel::Result<Result<Option<XKey>, XKeyUnreadable>> {
    match XApiKey::query().first().await {
        Ok(row) => Ok(Ok(row.map(|row| XKey(row.bearer_token.into_inner())))),
        Err(error) if redact::undecryptable(&error) => Ok(Err(XKeyUnreadable)),
        Err(error) => Err(error),
    }
}

fn deploy_setting() -> Option<XKey> {
    let config = laravel::config();
    let key = config.section::<Links>().x_bearer_token.as_deref()?.trim();

    (!key.is_empty()).then(|| XKey(key.to_owned()))
}

fn warn_unreadable() {
    static WARNED: Mutex<Option<Instant>> = Mutex::new(None);
    const EVERY: Duration = Duration::from_secs(60 * 60);

    let mut warned = WARNED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if warned.is_some_and(|at| at.elapsed() < EVERY) {
        return;
    }
    *warned = Some(Instant::now());
    tracing::warn!("{XKeyUnreadable} Redaction knows X keys by their shape alone until then.");
}
