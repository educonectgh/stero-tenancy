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

pub(crate) const TABLES: [&str; 8] = [
    "tenancy_queue_dispatches",
    "tenancy_queue_unique",
    "tenancy_queue_steps",
    "tenancy_sync_master",
    "tenancy_sync_links",
    "tenancy_sync_events",
    "tenancy_sync_claims",
    "tenancy_sync_failures",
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
    macro_rules! schema {
        ($key:literal,$identity:literal,$fields:literal) => {[
            concat!("CREATE TABLE tenancy_sync_master(kind VARCHAR(64) NOT NULL,global_id ",$key,",version BIGINT NOT NULL,state VARCHAR(16) NOT NULL,fields ",$fields," NOT NULL,PRIMARY KEY(kind,global_id))"),
            concat!("CREATE TABLE tenancy_sync_links(kind VARCHAR(64) NOT NULL,global_id ",$key,",identity ",$identity,",revision BIGINT NOT NULL,local_id BIGINT NOT NULL,attached BIGINT NOT NULL,applied BIGINT NOT NULL,detach_version BIGINT,PRIMARY KEY(kind,global_id,identity),UNIQUE(kind,identity,local_id))"),
            concat!("CREATE TABLE tenancy_sync_events(kind VARCHAR(64) NOT NULL,global_id ",$key,",version BIGINT NOT NULL,source ",$identity,",action VARCHAR(16) NOT NULL,PRIMARY KEY(kind,global_id,version))"),
            concat!("CREATE TABLE tenancy_sync_claims(kind VARCHAR(64) NOT NULL,global_id ",$key,",identity ",$identity,",revision BIGINT NOT NULL,version BIGINT NOT NULL,PRIMARY KEY(kind,global_id,identity))"),
            concat!("CREATE TABLE tenancy_sync_failures(kind VARCHAR(64) NOT NULL,global_id ",$key,",identity ",$identity,",version BIGINT NOT NULL,phase VARCHAR(16) NOT NULL,evidence BIGINT)")
        ]}
    }
    let statements = match db.driver() {
        Driver::Sqlite => schema!("BLOB NOT NULL", "BLOB NOT NULL", "TEXT"),
        Driver::Postgres => schema!("BYTEA NOT NULL", "BYTEA NOT NULL", "TEXT"),
        Driver::MySql | Driver::MariaDb => schema!(
            "BINARY(16) NOT NULL",
            "VARBINARY(399) NOT NULL",
            "MEDIUMTEXT"
        ),
    };
    for sql in statements {
        db.query(sql).unprepared().await?;
    }
    Ok(())
}
