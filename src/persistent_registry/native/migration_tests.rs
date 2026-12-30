use super::*;
use crate::persistent_registry::native::{NativeProtection, fixture};
use crate::{
    Authority, TenantId,
    persistent_registry::{DatabaseOperation, TenantMetadata},
    run_central,
};
use laravel::{
    config::database::{ConnectionConfig, SqliteOptions},
    str::Uuid,
};

mod tenants {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/installer/templates/create_tenants.rs"
    ));
}
mod domains_migration {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/installer/templates/create_domains.rs"
    ));
}
mod leases {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/installer/templates/create_native_leases.rs"
    ));
}
mod fleet {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/installer/templates/create_native_fleet.rs"
    ));
}
mod receipts {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/installer/templates/create_native_receipts.rs"
    ));
}

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let root = tempfile::tempdir()?;
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    let id = TenantId::from_key("42")?;
    let tombstone = TenantId::from_key(&42_i64)?;
    let metadata = TenantMetadata::parse(r#"{"label":"synthetic","nested":{"value":3}}"#)?;
    run_central(issuer.grant_central()?, async {
        let source =
            SqliteRegistry::create_sqlite(&verifier, root.path().join("legacy.sqlite")).await?;
        let row = source.create(&id, &metadata).await?;
        let row = source
            .replace_domains(
                row.revision(),
                &[
                    "Migration.Example.test",
                    "z-migration.example.test",
                    "a-migration.example.test",
                ],
            )
            .await?;
        let retired = source
            .create(&tombstone, &TenantMetadata::default())
            .await?;
        let retired = source.retire(retired.revision()).await?;
        let (db, _) = super::super::connect(&config, &[])?;
        tenants::migrate(&db).await?;
        domains_migration::migrate(&db).await?;
        leases::migrate(&db).await?;
        fleet::migrate(&db).await?;
        receipts::migrate(&db).await?;
        fixture::grant(&db).await?;
        let target = NativeRegistry::initialize_with_receipts(&protection,&verifier, &config, &[]).await?;
        assert_eq!(target.driver(), driver);

        let extended = SqliteRegistry::create_sqlite(&verifier, root.path().join("extended.sqlite")).await?;
        extended.create(&id, &metadata).await?;
        let before_extension = target.preview_legacy_import(&extended).await?;
        extended.transact(async |tx| {
            tx.query("ALTER TABLE tenancy_registry ADD COLUMN placement TEXT NOT NULL DEFAULT 'synthetic'").statement().await?;
            Ok(())
        }).await?;
        assert!(target.preview_legacy_import(&extended).await.is_err());
        assert!(target.import_legacy_staging(&extended, &before_extension).await.is_err());
        assert!(target.list().await?.is_empty());

        // Even settled historical receipts require explicit history
        // migration, not silent omission from a shadow copy.
        let blocked =
            SqliteRegistry::create_sqlite(&verifier, root.path().join("blocked.sqlite")).await?;
        blocked.install_database_events().await?;
        let blocked_row = blocked.create(&id, &metadata).await?;
        let operation: Uuid = "018f0000-0000-7000-8000-000000000099".parse()?;
        blocked
            .record_database_operation(
                blocked_row.revision(),
                operation,
                DatabaseOperation::Seed,
                async { Ok(()) },
            )
            .await?;
        assert_eq!(
            target
                .preview_legacy_import(&blocked)
                .await
                .err()
                .unwrap()
                .downcast_ref::<LegacyImportError>(),
            Some(&LegacyImportError::UnsupportedSourceState)
        );
        assert!(target.list().await?.is_empty());

        let first = target.preview_legacy_import(&source).await?;
        assert_eq!(
            (
                first.active_count(),
                first.retired_count(),
                first.domain_count()
            ),
            (1, 1, 3)
        );
        let row = source.rotate(row.revision()).await?;
        assert_eq!(
            target
                .import_legacy_staging(&source, &first)
                .await
                .err()
                .unwrap()
                .downcast_ref::<LegacyImportError>(),
            Some(&LegacyImportError::SourceChanged)
        );
        assert!(target.list().await?.is_empty());
        let current = target.preview_legacy_import(&source).await?;
        assert_ne!(first.fingerprint(), current.fingerprint());
        assert!(target.import_legacy_staging(&source, &current).await? == current);
        // Different store ID, unchanged source and exact imported data.
        let copied = target.get(&id).await?.unwrap();
        assert_eq!(source.get(&id).await?, Some(row.clone()));
        assert_eq!(source.get(&tombstone).await?, Some(retired.clone()));
        assert_eq!(copied.revision().number(), row.revision().number());
        assert_eq!(copied.metadata(), row.metadata());
        assert!(copied.is_active());
        assert!(target.verify_current(row.revision()).await.is_err());
        assert_eq!(
            target.domains(copied.revision()).await?,
            source.domains(row.revision()).await?
        );
        let copied_retired = target.get(&tombstone).await?.unwrap();
        assert!(!copied_retired.is_active());
        assert_eq!(
            copied_retired.revision().number(),
            retired.revision().number()
        );
        assert!(target.create(&tombstone, &metadata).await.is_err());
        assert_eq!(
            target
                .preview_legacy_import(&source)
                .await
                .err()
                .unwrap()
                .downcast_ref::<LegacyImportError>(),
            Some(&LegacyImportError::TargetNotEmpty)
        );
        assert!(
            target
                .import_legacy_staging(&source, &current)
                .await
                .is_err()
        );
        let reopened = NativeRegistry::open_with_receipts(&protection,&verifier, &config, &[]).await?;
        assert_eq!(reopened.get(&id).await?, Some(copied));
        Ok::<_, laravel::Error>(())
    })
    .await?
}

#[tokio::test]
async fn native_sqlite_legacy_shadow_import() -> laravel::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let file = root.path().join("shadow.sqlite");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?;
    exercise(
        ConnectionConfig::sqlite(SqliteOptions::new().filename(file)),
        Driver::Sqlite,
    )
    .await
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires disposable empty loopback PostgreSQL tenancy_native_import database"]
async fn native_postgres_legacy_shadow_import() -> laravel::Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let config = ConnectionConfig::postgres(
        PostgresOptions::new()
            .host("127.0.0.1")
            .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
            .database("tenancy_native_import")
            .username("tenancy_native")
            .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
            .ssl_mode(SslMode::Disable),
    );
    exercise(config, Driver::Postgres).await
}

#[cfg(feature = "mysql")]
fn mysql_options() -> laravel::Result<laravel::config::database::MySqlOptions> {
    use laravel::config::database::{MySqlOptions, SslMode};
    Ok(MySqlOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_NATIVE_MYSQL_PORT")?.parse()?)
        .database("tenancy_native_import")
        .username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
        .ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires disposable empty loopback MySQL tenancy_native_import database"]
async fn native_mysql_legacy_shadow_import() -> laravel::Result<()> {
    exercise(ConnectionConfig::mysql(mysql_options()?), Driver::MySql).await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires disposable empty loopback MariaDB tenancy_native_import database"]
async fn native_mariadb_legacy_shadow_import() -> laravel::Result<()> {
    exercise(ConnectionConfig::mariadb(mysql_options()?), Driver::MariaDb).await
}
