use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Empty for the Boxes there are: none asked for a sibling repository, so each renews for its
    // one repository with the requests it sent before.
    tx.schema()
        .alter("boxes", |table| {
            table.text("github_siblings").nullable();
        })
        .await
}
