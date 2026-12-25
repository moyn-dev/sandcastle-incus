//! The Workstation key (ADR-0009, decision 1): `scws_` and 48 random characters, kept as its
//! SHA-256. Only the `WorkstationKeys` guard and the `/api/workstation` handlers read it.

use laravel::model::update;
use laravel::prelude::*;
use laravel::str;
use laravel::time::{Timestamp, ToSpan};

use crate::actions::cli::hash;
use crate::models::{SecretHash, Workstation};

/// What every Workstation key starts with. The CLI and jot guards refuse a bearer with it.
pub const PREFIX: &str = "scws_";

/// What the Workstation's MCP access will start with (decision 2). Refused by the jot guard too.
pub const MCP_PREFIX: &str = "scwa_";

/// A key nobody used for this long stops working. The Workstation stays, marked "key expired".
pub const UNUSED_DAYS: i64 = 90;

/// How often a key's use is written down, at most: the long poll asks again at once.
const NOTED_EVERY_SECONDS: i64 = 60;

pub fn new_key() -> String {
    format!("{PREFIX}{}", str::random(48))
}

/// Whether a bearer is one of a Workstation's secrets, which no other guard may send anywhere.
pub fn is_workstation_secret(bearer: &str) -> bool {
    bearer.starts_with(PREFIX) || bearer.starts_with(MCP_PREFIX)
}

/// The Workstation whose key is in `Authorization: Bearer`, looked up by its hash on every
/// request. A key unused for [`UNUSED_DAYS`] is none.
pub async fn presented(request: &Request) -> laravel::Result<Option<Workstation>> {
    let Some(bearer) = request.bearer_token().filter(|bearer| bearer.starts_with(PREFIX)) else {
        return Ok(None);
    };
    let Some(workstation) = Workstation::first_where(Workstation::key_hash.eq(SecretHash(hash(bearer)))).await? else {
        return Ok(None);
    };
    if is_expired(&workstation) {
        return Ok(None);
    }

    Ok(Some(workstation))
}

/// The Workstation of a request the guard let in. It is read again, so a Workstation removed
/// since the guard ran answers `401`.
pub async fn current(request: &Request) -> laravel::Result<Workstation> {
    presented(request).await?.ok_or_else(|| laravel::abort(401))
}

pub fn is_expired(workstation: &Workstation) -> bool {
    let used = workstation.last_used_at.unwrap_or(workstation.created_at);

    used + (UNUSED_DAYS * 24).hours() <= Timestamp::from(laravel::now())
}

/// Notes that the key was used, at most once in [`NOTED_EVERY_SECONDS`]. A note that cannot be
/// written is logged and the request goes on, as a CLI token's is.
pub async fn used(mut workstation: Workstation) {
    let now = Timestamp::from(laravel::now());
    if workstation
        .last_used_at
        .is_some_and(|noted| now < noted + NOTED_EVERY_SECONDS.seconds())
    {
        return;
    }

    let noted = update!(workstation {
        last_used_at: laravel::now(),
    })
    .await;
    if let Err(error) = noted {
        tracing::warn!(workstation = workstation.id, %error, "a Workstation key's last use was not noted");
    }
}
