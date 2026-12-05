use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // How often in a row Cleanup's delete started the Box and could not read its activity.
    tx.schema()
        .alter("box_watches", |table| {
            table.integer("unreadable_count").default(0);
            table.text("unreadable_why").nullable();
            table.timestamp("unreadable_at").nullable();
        })
        .await
}
