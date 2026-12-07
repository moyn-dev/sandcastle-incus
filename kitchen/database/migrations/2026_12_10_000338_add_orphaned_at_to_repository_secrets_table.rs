use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A row without an id whose name GitHub has no repository under is given to nobody (#338). It
    // notes here when `kitchen secrets:backfill` asked, so no later run asks again and hands the
    // row to a repository that was renamed into the name since.
    tx.schema()
        .alter("repository_secrets", |table| {
            table.timestamp("orphaned_at").nullable();
        })
        .await
}
