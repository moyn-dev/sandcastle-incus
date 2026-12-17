use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // One row per agent session found in an archive or a capture (#436). Every text in it is
    // redacted before it is stored.
    tx.schema()
        .create("agent_sessions", |table| {
            table.id();
            table.foreign_id("archive_id").constrained().cascade_on_delete();
            table.big_integer("box_id").nullable();
            table.string("machine");
            table.string("owner");
            table.string("repo");
            table.string("target_kind");
            table.big_integer("target_number").nullable();
            table.big_integer("user_id");
            table.string("agent");
            table.string("session_key");
            table.string("parent_key").nullable();
            table.text("title").nullable();
            table.text("models").default("[]");
            table.timestamp("started_at").nullable();
            table.timestamp("ended_at").nullable();
            table.big_integer("duration_seconds").default(0);
            table.big_integer("prompts").default(0);
            table.big_integer("tool_calls").default(0);
            table.big_integer("tool_errors").default(0);
            table.big_integer("retries").default(0);
            table.big_integer("input_tokens").default(0);
            table.big_integer("output_tokens").default(0);
            table.double("cost_usd").nullable();
            table.big_integer("errors").default(0);
            table.big_integer("commits").default(0);
            table.boolean("pushed_branch").default(false);
            table.boolean("pull_opened").default(false);
            table.boolean("pull_merged").default(false);
            table.big_integer("first_commit_seconds").nullable();
            table.big_integer("pull_seconds").nullable();
            table.text("member");
            table.integer("rating").nullable();
            table.text("notes").nullable();
            table.big_integer("rated_by").nullable();
            table.timestamp("rated_at").nullable();
            table.text("evaluation").nullable();
            table.string("verdict").nullable();
            table.timestamp("evaluated_at").nullable();
            table.timestamp("indexed_at");

            table.unique(["archive_id", "agent", "session_key"]);
            table.index(["box_id"]);
            table.index(["owner", "repo"]);
            table.index(["started_at"]);
        })
        .await?;

    tx.schema()
        .create("agent_session_prompts", |table| {
            table.id();
            table.foreign_id("agent_session_id").constrained().cascade_on_delete();
            table.integer("ordinal");
            table.timestamp("at").nullable();
            table.text("text");

            table.index(["agent_session_id", "ordinal"]);
        })
        .await?;

    // Full-text search over the prompts, kept in step with the table by triggers.
    for statement in [
        "CREATE VIRTUAL TABLE agent_session_prompts_fts USING fts5(text, content='agent_session_prompts', content_rowid='id', tokenize='unicode61')",
        "CREATE TRIGGER agent_session_prompts_ai AFTER INSERT ON agent_session_prompts BEGIN \
         INSERT INTO agent_session_prompts_fts(rowid, text) VALUES (new.id, new.text); END",
        "CREATE TRIGGER agent_session_prompts_ad AFTER DELETE ON agent_session_prompts BEGIN \
         INSERT INTO agent_session_prompts_fts(agent_session_prompts_fts, rowid, text) VALUES ('delete', old.id, old.text); END",
        "CREATE TRIGGER agent_session_prompts_au AFTER UPDATE ON agent_session_prompts BEGIN \
         INSERT INTO agent_session_prompts_fts(agent_session_prompts_fts, rowid, text) VALUES ('delete', old.id, old.text); \
         INSERT INTO agent_session_prompts_fts(rowid, text) VALUES (new.id, new.text); END",
    ] {
        tx.query(statement).statement().await?;
    }

    Ok(())
}
