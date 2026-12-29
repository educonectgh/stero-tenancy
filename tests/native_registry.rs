#![cfg(feature = "sqlite")]

use laravel::{config::database::{ConnectionConfig, Database, SqliteOptions}, db::{Connection, DatabaseManager, Driver}};
use rust_tenancy_lab::{Authority, TenantId, TenantRegistry, persistent_registry::{RegistryError, TenantIdGenerator, TenantMetadata, native::NativeRegistry}, run_central};

#[path = "../installer/templates/create_tenants.rs"]
mod tenants;
#[path = "../installer/templates/create_domains.rs"]
mod domains;

fn connect(config: ConnectionConfig) -> laravel::Result<Connection> {
    DatabaseManager::new(&Database::default(), ".").connect(config)
}

struct Fixed(TenantId);
impl TenantIdGenerator for Fixed {
    fn generate(&self) -> Result<TenantId, RegistryError> { Ok(self.0.clone()) }
}

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    let connection = connect(config.clone())?;
    // All fixtures must be new empty disposable databases. Never drop or
    // overwrite existing tables to make a test pass.
    let (registry, second) = run_central(issuer.grant_central()?, async {
        tenants::migrate(&connection).await?;
        domains::migrate(&connection).await?;
        let registry = NativeRegistry::initialize(&verifier, connection.clone()).await?;
        assert_eq!(registry.driver(), driver);
        assert!(NativeRegistry::initialize(&verifier, connection.clone()).await.is_err());
        let second = NativeRegistry::open(&verifier, connect(config)?).await?;
        Ok::<_, laravel::Error>((registry, second))
    }).await??;
    let a: TenantId = "42".parse()?;
    let b = TenantId::from_key(&42_i64)?;
    assert_ne!(a, b);
    assert!(registry.get(&a).await.is_err());
    assert!(registry.create(&a, &TenantMetadata::default()).await.is_err());

    run_central(issuer.grant_central()?, async {
        let metadata = TenantMetadata::default();
        let a0 = registry.create(&a, &metadata).await?;
        let b0 = second.create(&b, &metadata).await?;
        assert_eq!(registry.list().await?.len(), 2);
        assert_eq!(second.find(&a).await?, Some(a.clone()));
        assert_eq!(registry.create_generated(&Fixed(a.clone()), None, &metadata, 2).await.unwrap_err().downcast_ref::<RegistryError>(), Some(&RegistryError::CollisionLimit));
        let a1 = registry.replace_domains(a0.revision(), &["A.Example.test", "alias.example.test"]).await?;
        assert_eq!(second.resolve_domain("a.example.test").await?.unwrap().tenant_id(), &a);
        assert!(second.verify_current(a0.revision()).await.is_err());
        assert!(second.replace_domains(b0.revision(), &["a.example.test"]).await.is_err());
        assert_eq!(second.domains(b0.revision()).await?, Vec::<String>::new());
        assert_eq!(second.domains(a1.revision()).await?, vec!["a.example.test", "alias.example.test"]);
        let (a2, b1) = second.transfer_domain("a.example.test", a1.revision(), b0.revision()).await?;
        assert_eq!(registry.domains(a2.revision()).await?, vec!["alias.example.test"]);
        assert_eq!(registry.resolve_domain("a.example.test").await?.unwrap().tenant_id(), &b);
        assert_eq!(registry.domains(b1.revision()).await?, vec!["a.example.test"]);
        let (first, next) = tokio::join!(registry.rotate(a2.revision()), second.rotate(a2.revision()));
        assert_ne!(first.is_ok(), next.is_ok());
        let current = registry.get(&a).await?.unwrap();
        let removed = registry.retire(current.revision()).await?;
        assert!(!removed.is_active());
        assert!(registry.find(&a).await?.is_none());
        assert!(registry.resolve_domain("alias.example.test").await?.is_none());
        assert!(second.create(&a, &metadata).await.is_err());
        Ok::<_, laravel::Error>(())
    }).await??;
    Ok(())
}

#[tokio::test]
async fn native_sqlite_registry() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let options = SqliteOptions::new().filename(root.path().join("native.sqlite")).create_if_missing(true);
    exercise(ConnectionConfig::sqlite(options), Driver::Sqlite).await
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL tenancy_native_registry database on loopback"]
async fn native_postgres_registry() -> laravel::Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let port = std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?;
    let options = PostgresOptions::new().host("127.0.0.1").port(port)
        .database("tenancy_native_registry").username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?).ssl_mode(SslMode::Disable);
    exercise(ConnectionConfig::postgres(options), Driver::Postgres).await
}

#[cfg(feature = "mysql")]
fn mysql_options() -> laravel::Result<laravel::config::database::MySqlOptions> {
    use laravel::config::database::{MySqlOptions, SslMode};
    Ok(MySqlOptions::new().host("127.0.0.1")
        .port(std::env::var("TENANCY_NATIVE_MYSQL_PORT")?.parse()?)
        .database("tenancy_native_registry").username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?).ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires an empty disposable MySQL tenancy_native_registry database on loopback"]
async fn native_mysql_registry() -> laravel::Result<()> {
    exercise(ConnectionConfig::mysql(mysql_options()?), Driver::MySql).await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires an empty disposable MariaDB tenancy_native_registry database on loopback"]
async fn native_mariadb_registry() -> laravel::Result<()> {
    exercise(ConnectionConfig::mariadb(mysql_options()?), Driver::MariaDb).await
}
