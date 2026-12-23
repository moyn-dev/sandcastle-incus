use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Since which turn a session's context is large, without a break (`Metrics::large_since_turn`,
    // #551): a large context's occurrence, which a compaction ends.
    tx.schema()
        .alter("agent_sessions", |table| {
            table.big_integer("large_since_turn").nullable();
        })
        .await
}
