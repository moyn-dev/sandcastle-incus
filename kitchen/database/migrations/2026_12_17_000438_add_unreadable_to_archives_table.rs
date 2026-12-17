use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // `unreadable`: why a capture's stored file could not be read when a newer snapshot was to be
    // merged into it. The row is set aside, kept as it is and no longer the Box's capture.
    tx.schema()
        .alter("archives", |table| {
            table.text("unreadable").nullable();
        })
        .await
}
