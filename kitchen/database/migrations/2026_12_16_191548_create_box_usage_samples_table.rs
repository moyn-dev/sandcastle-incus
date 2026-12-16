use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("box_usage_samples", |table| {
            table.id();
            table.text("machine");
            table.timestamp("sampled_at");
            table.big_integer("cpu_ns");
            table.big_integer("cpu_allowance_ns");
            table.big_integer("memory_bytes");
            table.big_integer("memory_limit_bytes");
            table.index(["machine", "sampled_at"]);
        })
        .await
}
