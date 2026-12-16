use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use laravel::crypt::Encrypted;
use laravel::db::AnyTransaction;
use sha2::{Digest, Sha256};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("jot_identities", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.unique(["user_id"]);
            table.string("identity_id").unique();
            table.timestamp("linked_at");
        })
        .await?;

    // A Box can still hold an older token after replacement or removal.
    tx.schema()
        .create("jot_box_tokens", |table| {
            table.string("token_hash").primary();
        })
        .await?;
    let existing = tx
        .query("SELECT value FROM jot_tokens UNION ALL SELECT value FROM given_secrets WHERE source = 'jot'")
        .select()
        .await?;
    for row in existing {
        let token: Encrypted<String> = row.try_get("value")?;
        tx.query("INSERT OR IGNORE INTO jot_box_tokens (token_hash) VALUES (?)")
            .bind(URL_SAFE_NO_PAD.encode(Sha256::digest(token.into_inner())))
            .statement()
            .await?;
    }
    Ok(())
}
