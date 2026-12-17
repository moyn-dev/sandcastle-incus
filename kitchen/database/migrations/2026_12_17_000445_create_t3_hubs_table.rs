use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A person's T3 hub (#445): one of their own Boxes, which the Kitchen links their other Boxes
    // into. The links themselves live in the hub's T3, never here. Deleting the hub's record
    // deletes the choice.
    tx.schema()
        .create("t3_hubs", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.unique(["user_id"]);
            table.foreign_id("box_id").references("boxes").cascade_on_delete();
            table.boolean("auto_link").default(true);
            table.string("access").default("auto_accept_edits");
            table.timestamps();
        })
        .await
}
