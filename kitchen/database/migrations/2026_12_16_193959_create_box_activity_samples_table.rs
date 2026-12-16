use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("box_activity_samples", |table| {
            table.id();
            table.text("machine");
            table.timestamp("sampled_at");
            table.big_integer("input_tokens");
            table.big_integer("output_tokens");
            table.big_integer("tool_calls");
            table.big_integer("tool_errors");
            table.big_integer("prompts");
            table.text("agents");
            table.timestamp("last_prompt_at").nullable();
            table.text("last_prompt").nullable();
            table.timestamp("last_tool_at").nullable();
            table.text("last_tool_kind").nullable();
            table.text("last_tool").nullable();
            table.boolean("last_tool_failed").default(false);
            table.index(["machine", "sampled_at"]);
        })
        .await
}
