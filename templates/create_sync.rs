use laravel::db::{Connection, Driver};

pub(crate) const TABLES: [&str; 5] = [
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
