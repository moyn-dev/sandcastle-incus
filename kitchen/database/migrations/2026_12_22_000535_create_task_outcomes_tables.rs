use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // What GitHub said of the pull requests made for a task, kept after the Box and the status
    // cache are gone (docs/session-insights.md, "Outcomes"). Owner and name are lower case. NULL is
    // what GitHub did not tell.
    tx.schema()
        .create("pull_outcomes", |table| {
            table.id();
            table.string("owner");
            table.string("repo");
            table.big_integer("number");
            table.string("branch").nullable();
            table.string("head_sha").nullable();
            table.string("state");
            table.boolean("checks_green").nullable();
            table.big_integer("changed_lines").nullable();
            table.timestamp("merged_at").nullable();
            table.timestamp("pull_updated_at").nullable();
            table.timestamp("learned_at");

            table.unique(["owner", "repo", "number"]);
        })
        .await?;

    // When the Kitchen's App asks GitHub about a task again. NULL: its state is final, or nothing
    // happened to it for too long.
    tx.schema()
        .create("task_refreshes", |table| {
            table.id();
            table.string("owner");
            table.string("repo");
            table.string("kind");
            table.big_integer("number");
            table.string("branch");
            table.timestamp("launched_at");
            table.timestamp("next_at").nullable();
            table.big_integer("attempts").default(0);

            table.unique(["owner", "repo", "kind", "number"]);
            table.index(["next_at"]);
        })
        .await
}
