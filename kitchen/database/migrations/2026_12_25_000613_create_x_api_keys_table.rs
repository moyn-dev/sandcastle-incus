use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // X's app-only key, set by a Kitchen admin (#613, ADR-0009 decision 1): at most one row, the
    // key encrypted with `APP_KEY`, and nothing else of it.
    tx.schema()
        .create("x_api_keys", |table| {
            table.id();
            table.integer("singleton").default(1);
            table.unique(["singleton"]);
            table.text("bearer_token");
            table.string("set_by_login");
            table.timestamp("set_at");
            table.timestamp("checked_at");
        })
        .await
}
