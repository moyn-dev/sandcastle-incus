use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("boxes", |table| {
            table.boolean("personal_jot").default(false);
        })
        .await
}
