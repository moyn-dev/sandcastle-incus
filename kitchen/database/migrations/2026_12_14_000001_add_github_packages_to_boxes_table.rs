use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Empty for the Boxes there are: their repositories said nothing of packages, so each renews
    // with the default, packages: read where the App's installation has granted it.
    tx.schema()
        .alter("boxes", |table| {
            table.text("github_packages").nullable();
        })
        .await
}
