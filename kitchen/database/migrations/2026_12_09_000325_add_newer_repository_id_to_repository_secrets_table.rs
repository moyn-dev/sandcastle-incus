use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A row without an id is not given to a repository that was created after its value was set
    // (#325). It notes that repository's id here, so an operator can find the rows nobody got
    // (`kitchen secrets:leftovers`).
    tx.schema()
        .alter("repository_secrets", |table| {
            table.big_integer("newer_repository_id").nullable();
        })
        .await
}
