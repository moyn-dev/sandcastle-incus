use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // The Kitchen's own GitHub App. The newest row is the App; a setup removes the ones before it.
    tx.schema()
        .create("github_apps", |table| {
            table.id();
            table.big_integer("app_id");
            table.string("slug");
            table.string("name");
            table.string("owner").nullable();
            table.string("html_url").nullable();
            table.string("client_id");
            table.text("client_secret");
            table.text("webhook_secret");
            table.text("private_key");
            table.json("permissions");
            table.json("events");
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("github_installations", |table| {
            table.id();
            table.big_integer("installation_id").unique();
            table.string("account");
            table.string("repository_selection");
            table.json("repositories").nullable();
            table.json("permissions");
            table.boolean("suspended").default(false);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .alter("boxes", |table| {
            table.string("target_state").nullable();
            table.timestamp("target_updated_at").nullable();
        })
        .await
}
