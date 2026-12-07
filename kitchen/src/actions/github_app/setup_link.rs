//! The one-time link that lets the operator set up the GitHub App before anyone can sign in.
//! `kitchen github-app:setup-link` mints it on the Kitchen's own host, so only someone who can
//! run commands there, or who is shown its output by `sc-adm kitchen deploy`, has it. The
//! Kitchen keeps a hash of the token, never the token.

use laravel::cache;
use laravel::time::ToSpan;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// The console command writes the link and the server reads it, so it goes to the `database`
/// store whatever `CACHE_STORE` says.
const STORE: &str = "database";
const KEY: &str = "github-app:setup-link";
pub const VALID_HOURS: i64 = 24;

/// Makes a new setup link and ends the one before it.
pub async fn mint() -> laravel::Result<String> {
    let token = laravel::str::random(48);
    cache::store(STORE)?.put(KEY, hash(&token), VALID_HOURS.hours()).await?;

    Ok(laravel::url::to(&format!("/setup/github-app?token={token}")))
}

/// Whether `token` is the current link's. A link is taken once: the right token ends it. A wrong
/// one leaves it, so a stranger's guess does not lock the operator out.
pub async fn redeem(token: &str) -> laravel::Result<bool> {
    let store = cache::store(STORE)?;
    let Some(expected) = store.get::<String>(KEY).await? else {
        return Ok(false);
    };
    if !bool::from(hash(token).as_bytes().ct_eq(expected.as_bytes())) {
        return Ok(false);
    }
    store.forget(KEY).await?;

    Ok(true)
}

pub async fn forget() -> laravel::Result<()> {
    cache::store(STORE)?.forget(KEY).await?;

    Ok(())
}

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
