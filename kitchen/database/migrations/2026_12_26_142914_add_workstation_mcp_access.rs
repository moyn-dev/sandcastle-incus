use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A Workstation's MCP access (ADR-0009, decisions 2, 18 and 19): its token's SHA-256, the
    // launch switch, the limit of running or launching Boxes, and `launch_seq`, which a launch
    // writes first so that launches at once take turns.
    tx.schema()
        .alter("workstations", |table| {
            table.string("mcp_token_hash").nullable();
            table.timestamp("mcp_token_created_at").nullable();
            table.timestamp("mcp_token_last_used_at").nullable();
            table.boolean("mcp_launch").default(true);
            table.integer("box_limit").default(5);
            table.integer("launch_seq").default(0);
        })
        .await?;
    // SQLite adds no column with a `UNIQUE` constraint; an index holds it, and counts each `NULL`
    // apart.
    tx.query("CREATE UNIQUE INDEX workstations_mcp_token_hash_unique ON workstations (mcp_token_hash)")
        .statement()
        .await?;

    // A Launch a Workstation's MCP access started: its job fails once that Workstation is gone
    // (`NULL`) or its launching is switched off. The schema builder would rebuild `box_jobs` for
    // the foreign key, so it is added in place, as `boxes.link_workstation_id` was.
    tx.schema()
        .alter("box_jobs", |table| {
            table.boolean("via_workstation").default(false);
        })
        .await?;
    tx.query(
        "ALTER TABLE box_jobs ADD COLUMN workstation_id INTEGER NULL \
         REFERENCES workstations (id) ON DELETE SET NULL",
    )
    .statement()
    .await?;

    Ok(())
}
