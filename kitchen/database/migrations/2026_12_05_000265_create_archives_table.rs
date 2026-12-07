use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // What `sc stop` through the Kitchen last found on the Box: `clean` or `not_pushed`.
    tx.schema()
        .alter("boxes", |table| {
            table.string("work").nullable();
            table.timestamp("work_checked_at").nullable();
        })
        .await?;

    // An Archive keeps a copy of its Box's record, because the record goes with the Box.
    tx.schema()
        .create("archives", |table| {
            table.id();
            table.string("file").unique();
            table.string("machine").index();
            table.foreign_id("user_id").constrained();
            table.string("owner");
            table.string("repo");
            table.string("kind");
            table.big_integer("number").nullable();
            table.string("branch");
            table.string("title").nullable();
            table.timestamp("launched_at");
            table.big_integer("bytes");
            table.string("tar_sha256");
            table.big_integer("tar_bytes");
            table.timestamp("deleted_at").nullable();
            table.timestamps();

            table.index(["owner", "repo"]);
        })
        .await
}
