use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A Box for a link (#613, ADR-0008 decisions 5 and 11): `kind` is `link`, `owner` and `repo`
    // are empty, and the link and the hash of its read secret are new nullable columns, so no
    // existing row changes. An archive copies the link, to show it after the Box is gone.
    tx.schema()
        .alter("boxes", |table| {
            table.string("link_url").nullable();
            table.string("read_secret_hash").nullable();
            table.unique(["read_secret_hash"]);
            // One Box per person and link: two launches at once come to the same one. A
            // repository's Box has no link, and SQLite counts no `NULL` as equal to another.
            table.unique(["user_id", "link_url"]);
        })
        .await?;
    tx.schema()
        .alter("archives", |table| {
            table.string("link_url").nullable();
        })
        .await
}
