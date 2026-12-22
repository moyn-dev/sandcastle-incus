use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Each session's turns (#524): context size, cache use and cost per model call, and the turns
    // that built the cache again. `native_key` is, for a T3 thread, the session key of its active
    // Claude Code or Codex session in the same archive.
    tx.schema()
        .alter("agent_sessions", |table| {
            table.big_integer("turns").default(0);
            table.big_integer("context_tokens").default(0);
            table.big_integer("peak_context_tokens").default(0);
            table.big_integer("cache_read_tokens").default(0);
            table.big_integer("cache_write_tokens").default(0);
            table.big_integer("rebuilds").default(0);
            table.double("last_turn_cost_usd").nullable();
            table.double("turn_cost_usd").nullable();
            table.double("over_200k_share").nullable();
            table.string("native_key").nullable();
            table.index(["peak_context_tokens"]);
        })
        .await?;

    tx.schema()
        .create("agent_session_rebuilds", |table| {
            table.id();
            table.foreign_id("agent_session_id").constrained().cascade_on_delete();
            table.timestamp("at").nullable();
            table.big_integer("context_tokens");
            table.big_integer("cache_write_tokens");
            table.big_integer("seconds_since_previous").nullable();

            table.index(["agent_session_id"]);
        })
        .await
}
