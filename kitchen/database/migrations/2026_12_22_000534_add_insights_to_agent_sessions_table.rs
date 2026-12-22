use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // What happened in each session (docs/session-insights.md). NULL is what its agent does not
    // record, and every row until the index reads its archive again.
    tx.schema()
        .alter("agent_sessions", |table| {
            table.string("via").nullable();
            table.string("effort").nullable();
            table.string("permission_mode").nullable();
            table.boolean("plan_mode").nullable();
            table.string("cli_version").nullable();
            table.big_integer("model_seconds").nullable();
            table.big_integer("tool_seconds").nullable();
            table.big_integer("waiting_seconds").nullable();
            table.big_integer("interruptions").nullable();
            table.string("tested").nullable();
            table.big_integer("loops").nullable();
        })
        .await?;

    tx.schema()
        .create("agent_session_insights", |table| {
            table.id();
            table.foreign_id("agent_session_id").constrained().cascade_on_delete();
            table.json("document");

            table.unique(["agent_session_id"]);
        })
        .await
}
