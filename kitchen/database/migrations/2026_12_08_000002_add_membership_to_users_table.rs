use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Both start empty: nobody was asked about yet, so each person's next request with a CLI
    // token asks GitHub. A stamp made up here would let a person who left in for its time.
    tx.schema()
        .alter("users", |table| {
            table.timestamp("membership_confirmed_at").nullable();
            table.timestamp("membership_asked_at").nullable();
        })
        .await
}
