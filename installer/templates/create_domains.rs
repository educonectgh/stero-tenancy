use laravel::db::Connection;

// Keep domain ownership unique across all tenants. The registry validates
// normalized hostnames and changes ownership inside a fenced transaction.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    // The first migration may already be recorded. Check again before DDL.
    for name in [
        "tenancy_native_meta",
        "tenancy_native_tenants",
        "tenancy_native_domains",
        "tenancy_registry_meta",
        "tenancy_registry",
        "domains",
    ] {
        if db.schema().has_table(name).await? || db.schema().has_view(name).await? {
            return Err(std::io::Error::other(
                "central registry schema conflict: preserve existing tables and review migration history before retrying",
            )
            .into());
        }
    }
    if !db.schema().has_table("tenancy_meta").await? || !db.schema().has_table("tenants").await? {
        return Err(std::io::Error::other("central registry tenant migration is missing").into());
    }
    if db.query("SELECT COUNT(*) FROM tenancy_meta").scalar::<i64>().await? != Some(0)
        || db.query("SELECT COUNT(*) FROM tenants").scalar::<i64>().await? != Some(0)
    {
        return Err(std::io::Error::other(
            "central registry is not empty; preserve existing data and review migration history before retrying",
        )
        .into());
    }
    db.schema()
        .create("domains", |table| {
            table.string("domain").length(253).primary();
            table.string("identity_hash").length(64);
            table.big_integer("domain_order");
            table.unique(["identity_hash", "domain_order"]);
            table
                .foreign("identity_hash")
                .references("tenants", "identity_hash");
        })
        .await?;
    Ok(())
}
