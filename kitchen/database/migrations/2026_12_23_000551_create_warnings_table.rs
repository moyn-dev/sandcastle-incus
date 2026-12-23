use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // One row per occurrence of a warning (#551), written by the background tick `warnings` alone.
    // A row is open until the tick saw its condition clear; a condition that comes back opens a new
    // row, so a dismissal (`dismissed_at`) covers one occurrence. A pull request's row is no one
    // Box's, so its `box_id` is `NULL`.
    tx.schema()
        .create("warnings", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table
                .foreign_id("box_id")
                .nullable()
                .references("boxes")
                .cascade_on_delete();
            table.string("kind");
            table.string("subject");
            table.string("marker").nullable();
            table.timestamp("opened_at");
            table.timestamp("last_seen_at");
            table.timestamp("closed_at").nullable();
            table.timestamp("dismissed_at").nullable();
            table.index(["user_id", "closed_at"]);
        })
        .await?;

    // At most one open occurrence per condition: a thread's per Box, since two Boxes' T3s may name
    // their threads alike; a pull request's per person. Two indexes, as SQLite counts every `NULL`
    // `box_id` as distinct. The tick inserts with them as its guard.
    tx.query(
        "CREATE UNIQUE INDEX warnings_one_open_per_box ON warnings (user_id, box_id, kind, subject) \
         WHERE closed_at IS NULL AND box_id IS NOT NULL",
    )
    .statement()
    .await?;
    tx.query(
        "CREATE UNIQUE INDEX warnings_one_open_per_person ON warnings (user_id, kind, subject) \
         WHERE closed_at IS NULL AND box_id IS NULL",
    )
    .statement()
    .await?;

    Ok(())
}
