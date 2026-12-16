use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A sample belongs to the Box record it was taken for (#427): a machine name is reused when
    // an issue is launched again. `minutes` is the span a row stands for, 1 until the retention
    // compacts a day-old bucket into one row of 15. The new readings are absent where `sc stats`
    // did not know them.
    tx.schema()
        .alter("box_usage_samples", |table| {
            table.big_integer("box_id").nullable();
            table.big_integer("minutes").default(1);
            table.big_integer("memory_min_bytes").nullable();
            table.big_integer("memory_max_bytes").nullable();
            table.big_integer("memory_peak_bytes").nullable();
            table.big_integer("processes").nullable();
            table.big_integer("disk_read_bytes").nullable();
            table.big_integer("disk_write_bytes").nullable();
            table.big_integer("net_rx_bytes").nullable();
            table.big_integer("net_tx_bytes").nullable();
            table.index(["box_id", "sampled_at"]);
        })
        .await?;
    tx.query(
        "UPDATE box_usage_samples SET box_id = \
         (SELECT boxes.id FROM boxes WHERE boxes.machine = box_usage_samples.machine)",
    )
    .statement()
    .await?;

    Ok(())
}
