use laravel::db::{Connection, Driver};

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
        "tenancy_host_ownership",
    ] {
        if db.schema().has_table(name).await? || db.schema().has_view(name).await? {
            return Err(std::io::Error::other(
                "central registry schema conflict: preserve existing tables and review migration history before retrying",
            )
            .into());
        }
    }
    if !db.schema().has_table("tenancy_meta").await?
        || !db.schema().has_table("tenancy_identities").await?
    {
        return Err(std::io::Error::other("central registry tenant migration is missing").into());
    }
    // Laravel may already have recorded 0001. Empty application tables
    // must not become the target of a registry foreign key.
    for (table, expected) in [
        (
            "tenancy_meta",
            &[
                ("singleton", 0),
                ("store_id", 36),
                ("schema_version", 0),
                ("serial", 0),
            ][..],
        ),
        (
            "tenancy_identities",
            &[
                ("identity_hash", 64),
                ("identity_hex", 1),
                ("revision", 0),
                ("active", 0),
                ("metadata", 1),
            ][..],
        ),
    ] {
        let columns = db.schema().columns(table).await?;
        let indexes = db.schema().indexes(table).await?;
        if columns.len() != expected.len()
            || columns.iter().zip(expected).any(|(column, &(name, size))| {
                let kind = match (db.driver(), size) {
                    (Driver::Sqlite, 0) => "integer".to_owned(),
                    (Driver::MariaDb, 0) => "bigint(20)".to_owned(),
                    (_, 0) => "bigint".to_owned(),
                    (Driver::MySql | Driver::MariaDb, 1) => "longtext".to_owned(),
                    (_, 1) => "text".to_owned(),
                    (Driver::Sqlite, _) => "varchar".to_owned(),
                    (Driver::Postgres, n) => format!("character varying({n})"),
                    (_, n) => format!("varchar({n})"),
                };
                column.name != name
                    || column.nullable
                    || column.auto_increment
                    || column.default.is_some()
                    || !column.type_name.eq_ignore_ascii_case(&kind)
            })
            || indexes.iter().filter(|i| i.unique).count() != 1
            || !indexes
                .iter()
                .any(|i| i.primary && i.unique && i.columns == [expected[0].0])
            || !db.schema().foreign_keys(table).await?.is_empty()
        {
            return Err(std::io::Error::other(format!(
                "unexpected {table} schema; review the central tenant migration before creating domains"
            )).into());
        }
    }
    if db
        .query("SELECT COUNT(*) FROM tenancy_meta")
        .scalar::<i64>()
        .await?
        != Some(0)
        || db
            .query("SELECT COUNT(*) FROM tenancy_identities")
            .scalar::<i64>()
            .await?
            != Some(0)
    {
        return Err(std::io::Error::other(
            "central registry is not empty; preserve existing data and review migration history before retrying",
        )
        .into());
    }
    db.schema()
        .create("tenancy_host_ownership", |table| {
            table.string("domain").length(253).primary();
            table.string("identity_hash").length(64);
            table.big_integer("domain_order");
            table.unique(["identity_hash", "domain_order"]);
            table
                .foreign("identity_hash")
                .references("tenancy_identities", "identity_hash");
        })
        .await?;
    Ok(())
}
