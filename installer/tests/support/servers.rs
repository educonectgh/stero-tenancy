use super::*;
use laravel::config::database::{MySqlOptions, PostgresOptions, SslMode};
use rust_tenancy_lab::database::{
    MySqlFlavor, MySqlProvisioner, PostgresProvisioner, ServerAllocation,
};

pub fn adapter() -> DatabaseAdapter {
    match std::env::var("TENANCY_DRIVER").unwrap().as_str() {
        "postgres" => DatabaseAdapter::Postgres,
        "mysql" => DatabaseAdapter::MySql,
        "mariadb" => DatabaseAdapter::MariaDb,
        _ => panic!("unsupported fixture"),
    }
}
fn port() -> u16 {
    std::env::var("TENANCY_PORT").unwrap().parse().unwrap()
}
fn pg() -> PostgresOptions {
    PostgresOptions::new()
        .host("127.0.0.1")
        .port(port())
        .username("postgres")
        .password("fixture-admin")
        .database("postgres")
        .ssl_mode(SslMode::Disable)
}
fn mysql() -> MySqlOptions {
    MySqlOptions::new()
        .host("127.0.0.1")
        .port(port())
        .password("fixture-admin")
        .ssl_mode(SslMode::Disable)
}
fn connection(name: &str, report: bool) -> ConnectionConfig {
    if adapter() == DatabaseAdapter::Postgres {
        let mut options = pg().database(name);
        if report {
            options = options.username("school75_a").password("fixture-report");
        }
        return ConnectionConfig::postgres(options);
    }
    let mut options = mysql().database(name);
    if report {
        options = options.username("school75_a").password("fixture-report");
    }
    if adapter() == DatabaseAdapter::MySql {
        ConnectionConfig::mysql(options)
    } else {
        ConnectionConfig::mariadb(options)
    }
}
pub fn databases() -> [ConnectionConfig; 3] {
    ["school75_central", "school75_a_db", "school75_b_db"].map(|name| connection(name, false))
}
pub fn configure(tenancy: &mut TenancyConfig) -> ConnectionConfig {
    tenancy.servers.tenants = vec![(A.into(), connection("school75_a_db", true))];
    connection("school75_central", false)
}
fn allocations() -> [ServerAllocation; 2] {
    [(A, "a", 751), (B, "b", 752)].map(|(value, name, key)| ServerAllocation {
        tenant: id(value),
        database_component: name.into(),
        runtime_role: format!("school75_{name}"),
        allocation_id: Uuid::from_u128(key),
    })
}
fn postgres(registry: Arc<SqliteRegistry>) -> Result<PostgresProvisioner> {
    PostgresProvisioner::new(registry, pg(), "school75_", "_db", allocations())
}
fn compatible(registry: Arc<SqliteRegistry>) -> Result<MySqlProvisioner> {
    let flavor = if adapter() == DatabaseAdapter::MySql {
        MySqlFlavor::MySql
    } else {
        MySqlFlavor::MariaDb
    };
    MySqlProvisioner::new(
        registry,
        flavor,
        mysql().database("mysql"),
        "school75_",
        "_db",
        allocations(),
    )
}
pub fn operations(registry: Arc<SqliteRegistry>, fleet: FleetConsole) -> Result<FleetConsole> {
    if adapter() == DatabaseAdapter::Postgres {
        fleet.with_postgres_lifecycle(Arc::new(postgres(registry)?), tenant_files(), vec![])
    } else {
        fleet.with_mysql_lifecycle(Arc::new(compatible(registry)?), tenant_files(), vec![])
    }
}
fn admin(name: &str) -> Result<laravel::db::Connection> {
    DatabaseManager::new(&Database::default(), ".").connect(connection(name, false))
}
pub async fn prepare(registry: Arc<SqliteRegistry>) -> Result<()> {
    let pg = adapter() == DatabaseAdapter::Postgres;
    let db = admin(if pg { "postgres" } else { "mysql" })?;
    db.query("CREATE DATABASE school75_central")
        .unprepared()
        .await?;
    db.close().await;
    registry.install_database_events().await?;
    for value in [A, B] {
        let record = registry
            .create(&id(value), &TenantMetadata::default())
            .await?;
        if pg {
            let provisioner = postgres(registry.clone())?;
            provisioner.prepare_runtime_login(record.revision()).await?;
            provisioner.create(record.revision()).await?;
        } else {
            let provisioner = compatible(registry.clone())?;
            provisioner.prepare_runtime_login(record.revision()).await?;
            provisioner.create(record.revision()).await?;
        }
    }
    Ok(())
}
#[tokio::test]
async fn before_migrations() -> Result<()> {
    let db = admin("school75_central")?;
    for table in ["migrations", "tenancy_meta", "tenancy_fields"] {
        assert!(!db.schema().has_table(table).await?);
    }
    db.close().await;
    Ok(())
}
#[tokio::test]
async fn enable_report() -> Result<()> {
    let db = admin("school75_a_db")?;
    if adapter() == DatabaseAdapter::Postgres {
        db.query("GRANT SELECT ON public.records TO school75_a")
            .unprepared()
            .await?;
        db.query("ALTER ROLE school75_a LOGIN PASSWORD 'fixture-report'")
            .unprepared()
            .await?;
    } else {
        db.query("GRANT SELECT ON school75_a_db.records TO 'school75_a'@'%'")
            .unprepared()
            .await?;
        db.query("ALTER USER 'school75_a'@'%' IDENTIFIED BY 'fixture-report' ACCOUNT UNLOCK")
            .unprepared()
            .await?;
    }
    Ok(())
}
