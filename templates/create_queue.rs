use laravel::db::{Connection, Driver};

pub(crate) fn replay_schema(driver: Driver) -> [&'static str; 3] {
    [
        "CREATE TABLE IF NOT EXISTS tenancy_queue_dispatches (
        dispatch VARCHAR(36) PRIMARY KEY, native_job VARCHAR(64) NOT NULL,
        attempt BIGINT NOT NULL, receipt VARCHAR(36) NOT NULL, expires BIGINT NOT NULL,
        state VARCHAR(16) NOT NULL CHECK (state IN ('reserved','running','retryable','released'))
    )",
        match driver {
            Driver::Postgres => {
                "CREATE TABLE IF NOT EXISTS tenancy_queue_unique(fingerprint BYTEA PRIMARY KEY, dispatch VARCHAR(36) NOT NULL, expires BIGINT NOT NULL)"
            }
            Driver::Sqlite => {
                "CREATE TABLE IF NOT EXISTS tenancy_queue_unique(fingerprint BLOB PRIMARY KEY, dispatch VARCHAR(36) NOT NULL, expires BIGINT NOT NULL)"
            }
            _ => {
                "CREATE TABLE IF NOT EXISTS tenancy_queue_unique(fingerprint BINARY(32) PRIMARY KEY, dispatch VARCHAR(36) NOT NULL, expires BIGINT NOT NULL)"
            }
        },
        "CREATE TABLE IF NOT EXISTS tenancy_queue_steps(
        dispatch VARCHAR(36) NOT NULL,step BIGINT NOT NULL,PRIMARY KEY(dispatch,step)
    )",
    ]
}

pub(crate) const TABLES: [&str; 3] = [
    "tenancy_queue_dispatches",
    "tenancy_queue_unique",
    "tenancy_queue_steps",
];

// Run only as the schema owner. Never adopt a partially installed schema.
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    for name in TABLES {
        if db.schema().has_table(name).await? || db.schema().has_view(name).await? {
            return Err(std::io::Error::other(
                "tenancy runtime schema conflict, inspect migration history before retrying",
            )
            .into());
        }
    }
    for sql in replay_schema(db.driver()) {
        db.query(sql).unprepared().await?;
    }
    Ok(())
}
