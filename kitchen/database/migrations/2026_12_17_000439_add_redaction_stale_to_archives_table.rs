use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // `redaction_stale`: the Kitchen learned a value the archive's stored prompts may hold since the
    // index stored them, counted up on each such write. While it is above 0 the search leaves the
    // archive's prompts out, and the index reads the archive again first.
    tx.schema()
        .alter("archives", |table| {
            table.integer("redaction_stale").default(0);
        })
        .await
}
