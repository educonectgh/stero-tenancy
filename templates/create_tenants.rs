use laravel::db::Connection;

// Central-only migration. Run Laravel migrate on the reviewed central
// connection; this creates schema, not registry identity or authority.
// MySQL/MariaDB DDL is not atomic: inspect any interrupted migration.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    // Preflight before the first DDL statement. Never create a second set of
    // registry tables or adopt application tables with conventional names.
    for name in [
        "tenancy_native_meta",
        "tenancy_native_tenants",
        "tenancy_native_domains",
        "tenancy_registry_meta",
        "tenancy_registry",
        "tenancy_meta",
        "tenancy_identities",
        "tenancy_host_ownership",
    ] {
        if db.schema().has_table(name).await? || db.schema().has_view(name).await? {
            return Err(std::io::Error::other(
                "central registry schema conflict: preserve existing tables and review migration history before retrying",
            )
            .into());
        }
    }
    // PACKAGE-OWNED INTERNAL METADATA: this visible table is required.
    // Application developers must never edit, seed, rename, drop, or otherwise
    // manage it. Do not expose it through a model or application write path.
    // The package alone initializes and updates it; use authorized package
    // upgrade and recovery procedures for any schema change.
    db.schema()
        .create("tenancy_meta", |table| {
            table.big_integer("singleton").primary();
            table.string("store_id").length(36);
            table.big_integer("schema_version");
            table.big_integer("serial");
        })
        .await?;
    db.schema()
        .create("tenancy_identities", |table| {
            table.string("identity_hash").length(64).primary();
            table.long_text("identity_hex");
            table.big_integer("revision");
            table.big_integer("active");
            table.long_text("metadata");
        })
        .await?;
    Ok(())
}
