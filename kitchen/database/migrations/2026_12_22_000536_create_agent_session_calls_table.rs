use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // How often each call of a session failed, by its tool or its command's first words.
    tx.schema()
        .create("agent_session_calls", |table| {
            table.id();
            table.foreign_id("agent_session_id").constrained().cascade_on_delete();
            table.string("name");
            table.big_integer("calls");
            table.big_integer("failures");

            table.unique(["agent_session_id", "name"]);
        })
        .await
}
