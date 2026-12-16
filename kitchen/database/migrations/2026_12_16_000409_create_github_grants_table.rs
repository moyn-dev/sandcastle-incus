use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // One GitHub grant per person: the user token of their newest sign-in and its refresh token,
    // both encrypted with `APP_KEY` (#409). `generation` counts the writes, so a refresh writes
    // only over the row it read: the ciphertexts cannot be compared.
    tx.schema()
        .create("github_grants", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.unique(["user_id"]);
            table.text("access_token");
            table.text("refresh_token");
            table.timestamp("expires_at");
            table.timestamp("refresh_expires_at").nullable();
            table.big_integer("generation").default(0);
            table.timestamps();
        })
        .await
}
