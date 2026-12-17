use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // `fingerprint`: what the Box last said of its session files when a capture fetched them, so an
    // unchanged Box is not fetched again. `captured_at`: when the newest snapshot was kept.
    // `lost`: the Box's Machine went outside the Kitchen, and its last capture became its archive.
    // `missing_since`: the first of the listings in a row that lacked the capture's Machine.
    // `index_version` and `indexed_sha256`: what the session index last read of the file.
    tx.schema()
        .alter("archives", |table| {
            table.string("fingerprint").nullable();
            table.timestamp("captured_at").nullable();
            table.boolean("lost").default(false);
            table.timestamp("missing_since").nullable();
            table.integer("index_version").default(0);
            table.string("indexed_sha256").nullable();
            table.index(["box_id", "deleted_at"]);
        })
        .await
}
