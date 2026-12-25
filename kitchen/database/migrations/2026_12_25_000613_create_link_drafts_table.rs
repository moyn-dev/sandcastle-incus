use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A Link preview kept for its person (#613, ADR-0008 decision 18): the post as X gave it, the
    // summary and the prompt the person edits. One per person and link; it holds no secret and no
    // token. A Launch, seven days, a cut-off or a deleted person ends it.
    tx.schema()
        .create("link_drafts", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("url");
            table.unique(["user_id", "url"]);
            table.string("source");
            table.text("thread");
            table.string("summary_state");
            table.string("summary_note").nullable();
            table.string("title").nullable();
            table.text("summary").nullable();
            table.text("repositories");
            table.string("action");
            table.text("prompt");
            table.boolean("edited").default(false);
            table.timestamps();
            table.index(["user_id", "updated_at"]);
        })
        .await
}
