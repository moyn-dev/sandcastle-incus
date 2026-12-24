use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Each build of the Box image the Kitchen saw in the Launch Project, with the versions of the
    // tools it was built with (#576), so the Tools page can say what a new Box gets. A build stays
    // for a year after it is gone from the Launch Project. `repository` rows are PR B's.
    tx.schema()
        .create("image_builds", |table| {
            table.id();
            table.string("kind");
            table.string("alias");
            table.string("fingerprint");
            table.unique(["kind", "fingerprint"]);
            table.big_integer("repository_id").nullable();
            table.string("base_fingerprint").nullable();
            table.timestamp("built_at");
            table.text("tools").nullable();
            table.timestamp("first_seen_at");
            table.timestamp("last_seen_at");
            table.timestamp("gone_at").nullable();
        })
        .await
}
