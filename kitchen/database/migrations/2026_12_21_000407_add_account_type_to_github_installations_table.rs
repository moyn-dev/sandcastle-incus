use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // GitHub's `account.type` of an installation, `organization` or `user` (#407): it decides
    // which settings page an owner accepts a permission on. `NULL` until the next sync.
    tx.schema()
        .alter("github_installations", |table| {
            table.string("account_type").nullable();
        })
        .await
}
