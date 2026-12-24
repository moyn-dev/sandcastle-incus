use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // The tools a Launch tried to move and that stayed at their old version, with why (#576, part 5),
    // read from the Launch's own `!!` lines. JSON, `[]` for a Launch before this column.
    tx.schema()
        .alter("box_launch_changes", |table| {
            table.text("failed_updates").default("[]");
        })
        .await
}
