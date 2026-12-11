use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // False for every row there is: none is of a Box that asked for a sibling repository, so each
    // is seen by whoever saw it before.
    tx.schema()
        .alter("archives", |table| {
            table.boolean("launcher_alone").default(false);
        })
        .await
}
