use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Workstations (ADR-0009, #612): a person's own machines with T3, which link their Boxes
    // themselves. The Kitchen keeps only the SHA-256 of a Workstation's key.
    tx.schema()
        .create("workstations", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.text("name");
            table.string("key_hash").unique();
            table.string("access").default("auto");
            table.text("hostname");
            table.text("t3_version");
            table.text("source_ip");
            table.timestamp("created_at");
            table.timestamp("last_used_at").nullable();
        })
        .await?;

    // A sign-up waiting for its person to type the user code. The secret the machine polls with is
    // kept as its SHA-256. `user_id`, `name` and `access` are set by the approval.
    tx.schema()
        .create("workstation_sign_ups", |table| {
            table.id();
            table.string("user_code").unique();
            table.string("secret_hash").unique();
            table.text("hostname");
            table.text("t3_version");
            table.text("source_ip");
            table.foreign_id("user_id").nullable().constrained().cascade_on_delete();
            table.text("name").nullable();
            table.string("access").nullable();
            table.timestamp("approved_at").nullable();
            table.timestamp("expires_at").index();
            table.timestamp("created_at");
        })
        .await?;

    // A person's rules (decision 6). A removed Workstation leaves its rules as Don't link
    // (`NULL`), never deleted, so a Box does not fall through to a broader rule (decision 8).
    tx.schema()
        .create("workstation_rules", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("scope");
            table.string("subject");
            table.big_integer("repository_id").nullable();
            table
                .foreign_id("workstation_id")
                .nullable()
                .references("workstations")
                .null_on_delete();
            table.timestamps();
            table.unique(["user_id", "scope", "subject"]);
        })
        .await?;

    // One row per pairing code handed out (decision 10), never replaced. A removed Workstation's
    // rows stay, with `was_workstation`, until the reconcile has revoked their sessions.
    tx.schema()
        .create("workstation_links", |table| {
            table.id();
            table
                .foreign_id("workstation_id")
                .nullable()
                .references("workstations")
                .null_on_delete();
            table.big_integer("was_workstation");
            table.big_integer("user_id");
            table.foreign_id("box_id").references("boxes").cascade_on_delete();
            table.string("pairing_id");
            table.text("scopes");
            table.timestamp("window_start");
            table.timestamp("window_end");
            table.text("session_ids").nullable();
            table.timestamp("recorded_at").nullable();
            table.timestamp("link_until").nullable();
            table.string("last_result").nullable();
            table.text("last_message").nullable();
            table.timestamp("reported_at").nullable();
            table.timestamp("created_at");
            table.index(["box_id"]);
        })
        .await?;

    // A Box's own Link to (decision 5). The schema builder would rebuild `boxes` for a foreign key,
    // which SQLite cannot do in the migration's transaction while other tables reference it.
    // `add column` takes a reference whose default is `NULL` in place.
    tx.schema()
        .alter("boxes", |table| {
            table.string("link_choice").default("auto");
        })
        .await?;
    tx.query(
        "ALTER TABLE boxes ADD COLUMN link_workstation_id INTEGER NULL \
         REFERENCES workstations (id) ON DELETE SET NULL",
    )
    .statement()
    .await?;

    Ok(())
}
