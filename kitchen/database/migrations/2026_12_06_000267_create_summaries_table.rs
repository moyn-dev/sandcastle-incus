use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A Summary keeps a copy of what it needs of its archive, because the archive expires and
    // the repository's page in the brain lists every run.
    tx.schema()
        .create("summaries", |table| {
            table.id();
            table.big_integer("archive_id").unique();
            table.string("machine");
            table.string("owner");
            table.string("repo");
            table.string("kind");
            table.big_integer("number").nullable();
            table.string("login");
            table.string("title").nullable();
            table.timestamp("deleted_at");
            table.string("state");
            table.string("slug").nullable();
            table.string("error").nullable();
            table.integer("tries").default(0);
            table.timestamps();

            table.index(["owner", "repo"]);
        })
        .await
}
