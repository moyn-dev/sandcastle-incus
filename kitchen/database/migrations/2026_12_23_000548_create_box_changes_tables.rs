use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // What a Box last said of its tools, skill packs, skills and files (#548), so a stopped Box
    // shows its last known state with its time. One row per Box record, gone with the record.
    tx.schema()
        .create("box_states", |table| {
            table.id();
            table.foreign_id("box_id").references("boxes").cascade_on_delete();
            table.unique(["box_id"]);
            table.text("state");
            table.timestamp("observed_at");
        })
        .await?;

    // What each Launch of a Box changed on it (#548): the parts before and after, and what the
    // preview at its start expected. Kept for a year, and at most 100 per Box, gone with the record.
    tx.schema()
        .create("box_launch_changes", |table| {
            table.id();
            table.foreign_id("box_id").references("boxes").cascade_on_delete();
            table.big_integer("job_id");
            table.string("machine");
            table.boolean("update_t3").default(false);
            table.string("outcome");
            table.boolean("read_after").default(false);
            table.timestamp("started_at");
            table.timestamp("ended_at");
            table.timestamp("before_at").nullable();
            table.text("changes");
            table.text("expected");
            table.text("differences");
            table.index(["box_id", "ended_at"]);
        })
        .await?;

    // The Kitchen's own skill and instruction files by content (#548), so a preview can show what
    // changed in a file a Box has from an earlier Kitchen. Text only, unused ones go after a year.
    tx.schema()
        .create("kitchen_files", |table| {
            table.id();
            table.string("digest");
            table.unique(["digest"]);
            table.string("path");
            table.text("content");
            table.timestamp("seen_at");
        })
        .await
}
