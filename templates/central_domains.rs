use laravel::db::Connection;

// Application-owned. Add business fields here before first migration or in later migrations.
// Registry authorization and hostname ownership are managed separately.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("domains", |table| {
            table.id();
            table.uuid("tenant_id");
            table.string("domain").length(253).unique();
            table.foreign("tenant_id").references("tenants", "id");
        })
        .await?;
    Ok(())
}
