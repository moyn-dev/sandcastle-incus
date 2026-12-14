use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // `stored` for every row there is: each was a stored value or the model proxy's key, and
    // keeps their lifetime. A value from 1Password is `1password` and stays until the archive
    // expires (ADR-0002, decision 6).
    tx.schema()
        .alter("given_secrets", |table| {
            table.string("source").default("stored");
        })
        .await
}
