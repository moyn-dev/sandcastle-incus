use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // The id of the Box record a job or an archive was for: the Box's visible ID (#421) outlives
    // the record. Rows written before this have none, and show none.
    tx.schema()
        .alter("box_jobs", |table| {
            table.big_integer("box_id").nullable();
        })
        .await?;
    tx.schema()
        .alter("archives", |table| {
            table.big_integer("box_id").nullable();
        })
        .await
}
