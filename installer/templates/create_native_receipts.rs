use laravel::db::Connection;

// Fresh native V4 experiment. Installing this table does not upgrade a V1–V3
// marker, authorize an operation or release an unresolved receipt.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("tenancy_native_receipts", |table| {
            table.string("operation_id").length(36).primary();
            table.string("identity_hash").length(64);
            table.long_text("identity_hex");
            table.big_integer("revision");
            table.big_integer("operation");
            table.big_integer("outcome");
            table.big_integer("evidence");
            table.index(["identity_hash", "outcome"]);
            table
                .foreign("identity_hash")
                .references("tenancy_native_tenants", "identity_hash");
        })
        .await?;
    Ok(())
}
