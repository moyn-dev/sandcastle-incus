use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A secret belongs to the repository GitHub numbers, not to the name it has (#325). A row
    // from before has no id: nobody was asked which repository its name meant. It gets one the
    // first time GitHub answers for a repository of that name (`repository_secrets::claim`).
    //
    // The old key goes, because a renamed repository and a new one under its old name may both
    // hold a secret of one name, and a row without an id is not in the new key: SQLite and
    // PostgreSQL count each NULL as its own value.
    tx.schema()
        .alter("repository_secrets", |table| {
            table.big_integer("repository_id").nullable();
            table.drop_unique(["owner", "repo", "name"]);
            table.unique(["repository_id", "name"]);
            table.index(["owner", "repo"]);
        })
        .await
}
