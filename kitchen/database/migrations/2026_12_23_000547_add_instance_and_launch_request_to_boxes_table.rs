use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Another Box for a target a person has a Box for (#547). `instance` is its number, 2 and up,
    // and `NULL` for the first Box, whose name has no suffix. `launch_request` is the key the
    // request for it carried, so a retry with the same key finds the Box it made.
    tx.schema()
        .alter("boxes", |table| {
            table.integer("instance").nullable();
            table.string("launch_request").nullable();
            table.unique(["user_id", "launch_request"]);
        })
        .await
}
