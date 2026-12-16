use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // False for the Boxes there are: each holds the Kitchen's App token (#409).
    tx.schema()
        .alter("boxes", |table| {
            table.boolean("launcher_token").default(false);
        })
        .await
}
