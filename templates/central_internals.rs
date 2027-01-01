use laravel::db::Connection;

pub async fn migrate(db: &Connection) -> laravel::Result<()> {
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
    leases::migrate(db).await?;
    fleet::migrate(db).await?;
    receipts::migrate(db).await?;
    runtime::migrate(db).await
}
