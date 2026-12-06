use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Two Boxes of one name deleted on one day were given one slug, and the later page replaced
    // the earlier one in the brain. The summary written last keeps the slug; an earlier one has
    // no page any more and says so.
    tx.query(
        "UPDATE summaries SET state = 'failed', slug = NULL, \
         error = 'a Box of the same name deleted on the same day replaced this page in the brain' \
         WHERE slug IS NOT NULL AND EXISTS (SELECT 1 FROM summaries AS later WHERE later.slug = summaries.slug \
         AND (later.updated_at > summaries.updated_at \
         OR (later.updated_at = summaries.updated_at AND later.id > summaries.id)))",
    )
    .statement()
    .await?;

    // No two summaries share a page, whoever assigns the slugs and however close together.
    tx.schema()
        .alter("summaries", |table| {
            table.unique(["slug"]);
        })
        .await
}
