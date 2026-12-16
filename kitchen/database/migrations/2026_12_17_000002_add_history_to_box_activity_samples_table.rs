use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // As for the usage samples (#427). The four JSON columns hold what `activity.py` printed of
    // models, threads, tools and failed tool calls, the texts redacted.
    tx.schema()
        .alter("box_activity_samples", |table| {
            table.big_integer("box_id").nullable();
            table.big_integer("minutes").default(1);
            table.text("models").default("{}");
            table.text("threads").default("{}");
            table.text("tools").default("{}");
            table.text("errors").default("[]");
            table.index(["box_id", "sampled_at"]);
        })
        .await?;
    tx.query(
        "UPDATE box_activity_samples SET box_id = \
         (SELECT boxes.id FROM boxes WHERE boxes.machine = box_activity_samples.machine)",
    )
    .statement()
    .await?;

    Ok(())
}
