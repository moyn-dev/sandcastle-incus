use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // False for every row there is: the daily bake then waits for a writer's next Launch.
    tx.schema()
        .alter("box_jobs", |table| {
            table.boolean("by_writer").default(false);
        })
        .await
}
