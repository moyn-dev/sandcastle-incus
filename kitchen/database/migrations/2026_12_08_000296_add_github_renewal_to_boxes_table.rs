use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Both start empty. A Box launched before holds its launcher's refresh token, which the
    // Kitchen no longer renews, so it has no renewal secret until it is launched again.
    tx.schema()
        .alter("boxes", |table| {
            table.string("github_renewal_hash").nullable();
            table.string("github_access").nullable();
        })
        .await?;
    tx.schema()
        .alter("boxes", |table| {
            table.unique(["github_renewal_hash"]);
        })
        .await
}
