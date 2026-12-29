use laravel::db::Connection;

// Staged central registry schema. Run only through an authorized native
// central migration plan after selecting the native registry implementation.
// Keep MySQL/MariaDB DDL outside transaction assumptions.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("tenancy_native_meta", |table| {
            table.big_integer("singleton").primary();
            table.string("store_id").length(36);
            table.big_integer("schema_version");
            table.big_integer("serial");
        })
        .await?;
    db.schema()
        .create("tenancy_native_tenants", |table| {
            table.string("identity_hash").length(64).primary();
            table.long_text("identity_hex");
            table.big_integer("revision");
            table.big_integer("active");
            table.long_text("metadata");
        })
        .await?;
    Ok(())
}
