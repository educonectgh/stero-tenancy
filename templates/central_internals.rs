use laravel::db::Connection;

pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    // Laravel runs Connection migrations without a transaction. Detect conflicts
    // anywhere in the grouped migration before issuing its first DDL statement.
    for name in [
        "tenancy_meta",
        "tenancy_identities",
        "tenancy_host_ownership",
        "tenancy_native_leases",
        "tenancy_native_pending",
        "tenancy_native_maintenance",
        "tenancy_native_receipts",
    ]
    .into_iter()
    .chain(runtime::TABLES)
    {
        if db.schema().has_table(name).await? || db.schema().has_view(name).await? {
            return Err(std::io::Error::other(format!(
                "central tenancy schema conflict: {name} already exists; review migration history and schema before retrying"
            ))
            .into());
        }
    }

    identities::migrate(db).await?;
    host_ownership::migrate(db).await?;
    leases::migrate(db).await?;
    fleet::migrate(db).await?;
    receipts::migrate(db).await?;
    runtime::migrate(db).await
}
