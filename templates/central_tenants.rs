use laravel::db::Connection;

// Application-owned. Add business fields here before first migration or in later migrations.
// Registry authorization and hostname ownership are managed separately.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("tenants", |table| {
            table.string("id").length(36).primary();
        })
        .await?;
    Ok(())
}
