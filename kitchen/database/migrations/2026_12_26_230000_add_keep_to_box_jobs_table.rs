use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Keep this (#613, ADR-0008 decision 24): what a Keep job kept, on the job itself. Three
    // nullable columns, so no existing row changes. `kept_refs` is written once the bundle is
    // verified and before the push, which is how a second attempt tells its own push apart.
    tx.schema()
        .alter("box_jobs", |table| {
            table.big_integer("kept_repository_id").nullable();
            table.string("kept_repository").nullable();
            table.json("kept_refs").nullable();
        })
        .await
}
