use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Empty for the jobs there are: one of them that is unfinished counts from its creation, as
    // before, until its next attempt begins.
    tx.schema()
        .alter("box_jobs", |table| {
            table.timestamp("attempt_started_at").nullable();
        })
        .await
}
