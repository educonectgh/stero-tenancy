use laravel::db::Connection;

// Keep domain ownership unique across all tenants. The registry validates
// normalized hostnames and changes ownership inside a fenced transaction.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("tenancy_native_domains", |table| {
            table.string("domain").length(253).primary();
            table.string("identity_hash").length(64);
            table.big_integer("domain_order");
            table.unique(["identity_hash", "domain_order"]);
            table
                .foreign("identity_hash")
                .references("tenancy_native_tenants", "identity_hash");
        })
        .await?;
    Ok(())
}
