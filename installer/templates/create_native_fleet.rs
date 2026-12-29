use laravel::db::Connection;

// Stage only on a fresh native fleet registry. Existing V1/V2 stores are not
// upgraded by publishing or running this migration.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("tenancy_native_pending", |table| {
            table.string("identity_hash").length(64).primary();
            table.long_text("identity_hex");
            table.string("request_id").length(36).unique();
            table.string("binding").length(64);
            table.long_text("profile");
            table.big_integer("revision");
            table.big_integer("stage");
        })
        .await?;
    db.schema()
        .create("tenancy_native_maintenance", |table| {
            table.string("identity_hash").length(64).primary();
            table.big_integer("enabled");
            table
                .foreign("identity_hash")
                .references("tenancy_native_tenants", "identity_hash");
        })
        .await?;
    Ok(())
}
