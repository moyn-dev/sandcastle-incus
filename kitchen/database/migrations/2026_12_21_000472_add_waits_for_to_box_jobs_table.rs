use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // The build job a Launch waits for while its Dockerfile image is built (#472): the Launch
    // holds no queue worker then, and polls. `NULL` while it holds one, or never waited.
    tx.schema()
        .alter("box_jobs", |table| {
            table.big_integer("waits_for").nullable();
        })
        .await
}
