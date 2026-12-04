use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("cli_tokens", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.text("name");
            table.string("token_hash").unique();
            table.timestamp("created_at");
            table.timestamp("last_used_at").nullable();
        })
        .await?;

    tx.schema()
        .create("cli_sign_ins", |table| {
            table.id();
            table.string("user_code").unique();
            table.string("secret_hash").unique();
            table.text("name");
            // A renewal of this token. Revoking the token ends the renewal with it.
            table
                .foreign_id("cli_token_id")
                .nullable()
                .references("cli_tokens")
                .cascade_on_delete();
            table.foreign_id("user_id").nullable().constrained().cascade_on_delete();
            table.timestamp("approved_at").nullable();
            table.timestamp("expires_at").index();
            table.timestamp("created_at");
        })
        .await
}
