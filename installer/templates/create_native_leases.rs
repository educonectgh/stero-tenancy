use laravel::db::Connection;

// Explicit fresh, experimental native lease schema. A V1 registry is not
// upgraded by creating this table; version activation is separate and never
// automatic. Apply only to a dedicated disposable/reviewed central database.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("tenancy_native_leases", |table| {
            table.string("lease_id").length(36).primary();
            table.string("identity_hash").length(64);
            table.big_integer("revision");
            table.big_integer("kind");
            table.string("parent").length(36);
            table.index(["identity_hash", "revision", "kind"]);
            table
                .foreign("identity_hash")
                .references("tenancy_native_tenants", "identity_hash");
        })
        .await?;
    Ok(())
}
