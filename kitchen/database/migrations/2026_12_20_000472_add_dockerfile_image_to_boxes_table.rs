use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // The Dockerfile image a Box's Machine was created from (#472): the key's cache alias and the
    // fingerprint it named then. A relaunch compares them with the default branch's key now.
    tx.schema()
        .alter("boxes", |table| {
            table.string("dockerfile_alias").nullable();
            table.string("dockerfile_fingerprint").nullable();
        })
        .await
}
