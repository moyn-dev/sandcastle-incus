use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A reading is stored only when it differs from the Box's previous stored one (#427): the
    // threads, tools and failed tool calls of a minute that changed nothing are NULL, which reads
    // as "unchanged since the row before that has them". Rows already stored keep their values.
    tx.schema()
        .alter("box_activity_samples", |table| {
            table.text("threads").nullable().change();
            table.text("tools").nullable().change();
            table.text("errors").nullable().change();
        })
        .await
}
