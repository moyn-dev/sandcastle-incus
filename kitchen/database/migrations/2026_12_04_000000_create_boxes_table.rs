use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("boxes", |table| {
            table.id();
            table.string("machine").unique();
            table.foreign_id("user_id").constrained();
            table.string("owner");
            table.string("repo");
            table.string("kind");
            table.big_integer("number").nullable();
            table.string("branch");
            table.string("title").nullable();
            table.timestamp("launched_at");
            table.string("last_launch").nullable();
            table.timestamp("paired_at").nullable();
            table.timestamps();

            table.index(["owner", "repo"]);
        })
        .await?;

    // `jobs` is the queue's table, so the Kitchen's jobs are `box_jobs`.
    tx.schema()
        .create("box_jobs", |table| {
            table.id();
            table.string("kind");
            table.string("machine").index();
            table.foreign_id("user_id").constrained();
            table.string("owner");
            table.string("repo");
            table.string("state");
            table.big_integer("exit").nullable();
            table.text("failure").nullable();
            table.timestamp("started_at").nullable();
            table.timestamp("ended_at").nullable();
            table.timestamps();
        })
        .await?;

    // One launch or delete at a time per Box. The web server and the queue worker are separate
    // processes, so the rule lives here and not in either of them.
    tx.query("CREATE UNIQUE INDEX box_jobs_one_unfinished_per_machine ON box_jobs (machine) WHERE state IN ('queued', 'running')")
        .statement()
        .await?;

    tx.schema()
        .create("job_phases", |table| {
            table.id();
            table.foreign_id("job_id").references("box_jobs").cascade_on_delete();
            table.integer("number");
            table.string("name");
            table.string("outcome").nullable();
            table.timestamp("started_at");
            table.timestamp("ended_at").nullable();
        })
        .await?;

    tx.schema()
        .create("job_lines", |table| {
            table.id();
            table.foreign_id("job_id").references("box_jobs").cascade_on_delete();
            table.big_integer("job_phase_id").nullable();
            table.text("text");

            table.index(["job_id", "id"]);
        })
        .await
}
