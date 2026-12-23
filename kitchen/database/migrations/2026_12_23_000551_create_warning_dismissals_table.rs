use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // The warnings a person dismissed (#551), one row per occurrence by its key. The background
    // removes a row once the warning's condition has cleared, so a warning that comes back is new.
    // A pull request's warning is no one Box's, so its row has no `box_id`.
    tx.schema()
        .create("warning_dismissals", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table
                .foreign_id("box_id")
                .nullable()
                .references("boxes")
                .cascade_on_delete();
            table.string("key");
            table.unique(["user_id", "key"]);
            table.timestamp("dismissed_at");
        })
        .await?;
    // Since which turn a session's context is large, without a break (`Metrics::large_since_turn`):
    // a large context's occurrence, which a compaction ends.
    tx.schema()
        .alter("agent_sessions", |table| {
            table.big_integer("large_since_turn").nullable();
        })
        .await
}
