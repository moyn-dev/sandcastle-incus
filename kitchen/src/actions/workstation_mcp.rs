//! A Workstation's MCP access (ADR-0009, decisions 2 and 18): `scwa_` and 48 random characters,
//! kept as its SHA-256 in `workstations.mcp_token_hash`. Only the person makes it, in Settings,
//! and it is shown once. It is accepted on `POST /mcp` alone.

use laravel::model::update;
use laravel::prelude::*;
use laravel::str;
use laravel::time::{Timestamp, ToSpan};

use crate::actions::cli::hash;
use crate::actions::workstation_keys::{MCP_PREFIX, UNUSED_DAYS};
use crate::models::{SecretHash, Workstation};

/// The most Boxes a person may let one Workstation's MCP access run or launch at once.
pub const MOST_BOXES: i64 = 20;

/// How often a token's use is written down, at most.
const NOTED_EVERY_SECONDS: i64 = 60;

/// Makes the Workstation a new token, in the place of the one it had, which stops at its next
/// request. The plaintext is only in the answer.
pub async fn make(workstation: &Workstation) -> laravel::Result<String> {
    let token = format!("{MCP_PREFIX}{}", str::random(48));
    let mut workstation = workstation.clone();
    update!(workstation {
        mcp_token_hash: Some(SecretHash(hash(&token))),
        mcp_token_created_at: Some(Timestamp::from(laravel::now())),
        mcp_token_last_used_at: None::<Timestamp>,
    })
    .await?;

    Ok(token)
}

/// Removes the Workstation's token: it stops at its next request.
pub async fn remove(workstation: &Workstation) -> laravel::Result<()> {
    let mut workstation = workstation.clone();
    update!(workstation {
        mcp_token_hash: None::<SecretHash>,
        mcp_token_created_at: None::<Timestamp>,
        mcp_token_last_used_at: None::<Timestamp>,
    })
    .await?;

    Ok(())
}

/// The Workstation whose MCP token is in `Authorization: Bearer`, looked up by its hash on every
/// request. A token unused for [`UNUSED_DAYS`] is none.
pub async fn presented(request: &Request) -> laravel::Result<Option<Workstation>> {
    let Some(bearer) = request.bearer_token().filter(|bearer| bearer.starts_with(MCP_PREFIX)) else {
        return Ok(None);
    };
    let Some(workstation) = Workstation::first_where(Workstation::mcp_token_hash.eq(SecretHash(hash(bearer)))).await?
    else {
        return Ok(None);
    };
    if is_expired(&workstation) {
        return Ok(None);
    }

    Ok(Some(workstation))
}

/// Whether the Workstation has a token that nobody used for [`UNUSED_DAYS`]. Settings marks it
/// "expired" until the person makes a new one or removes it.
pub fn is_expired(workstation: &Workstation) -> bool {
    let Some(made) = workstation.mcp_token_created_at else {
        return false;
    };
    let used = workstation.mcp_token_last_used_at.unwrap_or(made);

    used + (UNUSED_DAYS * 24).hours() <= Timestamp::from(laravel::now())
}

/// Notes that the token was used, at most once in [`NOTED_EVERY_SECONDS`]. A note that cannot be
/// written is logged and the request goes on.
pub async fn used(workstation: &Workstation) {
    let now = Timestamp::from(laravel::now());
    if workstation
        .mcp_token_last_used_at
        .is_some_and(|noted| now < noted + NOTED_EVERY_SECONDS.seconds())
    {
        return;
    }

    let noted = update!(Workstation::query().filter(Workstation::id.eq(workstation.id)) {
        mcp_token_last_used_at: Some(now),
    })
    .await;
    if let Err(error) = noted {
        tracing::warn!(workstation = workstation.id, %error, "a Workstation's MCP token's last use was not noted");
    }
}
