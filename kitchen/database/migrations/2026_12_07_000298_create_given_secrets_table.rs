use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // What each Box was given at its Launches, until its summary is done. Not in `boxes`: a
    // Launch adds rows and never replaces one, and the rows outlive the Box's record.
    tx.schema()
        .create("given_secrets", |table| {
            table.id();
            table.string("machine");
            table.big_integer("archive_id").nullable();
            table.text("value");
            table.timestamp("created_at");

            table.index(["machine", "archive_id"]);
            table.index("archive_id");
        })
        .await
}
