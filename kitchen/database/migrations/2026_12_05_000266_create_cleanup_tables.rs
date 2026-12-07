use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // What a Kitchen admin set in a page. A row wins over the deploy's value of the same name.
    tx.schema()
        .create("kitchen_settings", |table| {
            table.id();
            table.string("name").unique();
            table.string("value");
            table.big_integer("user_id").nullable();
            table.timestamps();
        })
        .await?;

    // What Cleanup last read of a Box. Not in `boxes`: a watch is Cleanup's alone.
    tx.schema()
        .create("box_watches", |table| {
            table.id();
            table.string("machine").unique();
            table.boolean("running");
            table.string("activity");
            table.timestamp("active_at").nullable();
            table.text("note").nullable();
            table.timestamp("seen_running_at").nullable();
            table.string("target_state").nullable();
            table.timestamp("observed_at");
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("cleanup_runs", |table| {
            table.id();
            table.string("mode");
            // Who started it from the page. None: the scheduler.
            table.big_integer("user_id").nullable();
            table.string("state");
            table.text("summary").nullable();
            table.timestamp("started_at");
            table.timestamp("ended_at").nullable();
            table.timestamps();
        })
        .await?;

    // One run at a time. The web server, the scheduler and the queue worker are separate
    // processes, so the rule lives here.
    tx.query("CREATE UNIQUE INDEX cleanup_runs_one_running ON cleanup_runs (state) WHERE state = 'running'")
        .statement()
        .await?;

    tx.schema()
        .create("cleanup_notes", |table| {
            table.id();
            table.foreign_id("cleanup_run_id").references("cleanup_runs").cascade_on_delete();
            table.string("machine");
            table.string("owner");
            table.string("repo");
            table.string("what");
            table.text("why");
            table.timestamp("created_at");

            table.index(["cleanup_run_id", "id"]);
        })
        .await
}
