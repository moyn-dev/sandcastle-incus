use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("repository_secrets", |table| {
            table.id();
            table.string("owner");
            table.string("repo");
            table.string("name");
            table.text("value");
            table.foreign_id("set_by").references("users");
            table.timestamp("set_at");

            table.unique(["owner", "repo", "name"]);
        })
        .await
}
