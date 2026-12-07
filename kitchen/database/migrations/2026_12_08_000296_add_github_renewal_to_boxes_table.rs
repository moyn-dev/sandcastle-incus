use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // All start empty. A Box launched before holds its launcher's refresh token, which the
    // Kitchen no longer renews, so it has no renewal secret until it is launched again.
    tx.schema()
        .alter("boxes", |table| {
            table.string("github_renewal_hash").nullable();
            table.string("github_renewal_next_hash").nullable();
            table.text("github_renewal_next").nullable();
            table.big_integer("github_repository_id").nullable();
        })
        .await?;
    tx.schema()
        .alter("boxes", |table| {
            table.unique(["github_renewal_hash"]);
            table.unique(["github_renewal_next_hash"]);
        })
        .await
}
