use super::*;
use crate::persistent_registry::native::{NativeProtection, StoreFormat, fixture};
use crate::{Authority, persistent_registry::TenantMetadata, run_central, run_tenant};
use laravel::config::database::{ConnectionConfig, SqliteOptions};

mod tenants {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/installer/templates/create_tenants.rs"
    ));
}
mod domains {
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

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let a = Authority::new();
    let b = Authority::new();
    let id: TenantId = "native-lease-fixture".parse()?;
    a.activate(&id)?;
    b.activate(&id)?;
    let (first, revision) = run_central(a.grant_central()?, async {
        let (connection, _) = super::super::connect(&config, &[])?;
        // Disposable empty database only. Migration never drops existing data.
        tenants::migrate(&connection).await?;
        domains::migrate(&connection).await?;
        assert!(
            StoreFormat::Leases
                .initialize(&protection, &a.verifier(), &config, &[])
                .await
                .is_err()
        );
        leases::migrate(&connection).await?;
        fixture::grant(&connection).await?;
        let registry = StoreFormat::Leases
            .initialize(&protection, &a.verifier(), &config, &[])
            .await?;
        assert_eq!(registry.driver(), driver);
        assert!(
            StoreFormat::Identity
                .open(&protection, &a.verifier(), &config, &[])
                .await
                .is_err()
        );
        assert!(
            StoreFormat::Leases
                .initialize(&protection, &a.verifier(), &config, &[])
                .await
                .is_err()
        );
        let row = registry.create(&id, &TenantMetadata::default()).await?;
        Ok::<_, laravel::Error>((registry, row.revision().clone()))
    })
    .await??;
    let second = run_central(
        b.grant_central()?,
        StoreFormat::Leases.open(&protection, &b.verifier(), &config, &[]),
    )
    .await??;
    let owner_a = a.verifier().snapshot_tenant(&id)?;
    let owner_b = b.verifier().snapshot_tenant(&id)?;
    let (execution, operation) = run_tenant(a.grant_tenant(owner_a.clone())?, async {
        assert!(
            AdmissionStore::acquire_execution(&first, &owner_a, &revision, Some([1; 32]))
                .await
                .is_err()
        );
        let execution =
            AdmissionStore::acquire_execution(&first, &owner_a, &revision, None).await?;
        let operation = AdmissionStore::acquire_operation(&first, &owner_a, &execution).await?;
        assert!(
            AdmissionStore::read_for_execution(&first, &owner_a, &execution, true)
                .await
                .is_err()
        );
        Ok::<_, laravel::Error>((execution, operation))
    })
    .await??;

    run_tenant(b.grant_tenant(owner_b.clone())?, async {
        // Matching tenant ID is not a matching issuer.
        assert!(
            AdmissionStore::read_for_execution(&second, &owner_b, &execution, false)
                .await
                .is_err()
        );
        assert!(
            AdmissionStore::acquire_operation(&second, &owner_b, &execution)
                .await
                .is_err()
        );
        assert!(
            AdmissionStore::finish_lease(&second, &owner_b, &operation)
                .await
                .is_err()
        );
        assert!(
            AdmissionStore::acquire_execution(&first, &owner_b, &revision, None)
                .await
                .is_err()
        );
        let other = AdmissionStore::acquire_execution(&second, &owner_b, &revision, None).await?;
        AdmissionStore::finish_lease(&second, &owner_b, &other).await
    })
    .await??;
    let rotated = run_central(b.grant_central()?, second.rotate(&revision)).await??;
    run_tenant(a.grant_tenant(owner_a.clone())?, async {
        assert!(
            AdmissionStore::read_for_execution(&first, &owner_a, &execution, false)
                .await
                .is_err()
        );
        assert!(
            AdmissionStore::acquire_operation(&first, &owner_a, &execution)
                .await
                .is_err()
        );
        AdmissionStore::finish_lease(&first, &owner_a, &execution).await
    })
    .await??;
    run_tenant(b.grant_tenant(owner_b.clone())?, async {
        assert_eq!(
            AdmissionStore::acquire_execution(&second, &owner_b, rotated.revision(), None)
                .await
                .err()
                .unwrap()
                .downcast_ref::<RegistryError>(),
            Some(&RegistryError::DrainPending)
        );
    })
    .await?;
    run_tenant(
        a.grant_tenant(owner_a.clone())?,
        AdmissionStore::finish_lease(&first, &owner_a, &operation),
    )
    .await??;
    run_tenant(b.grant_tenant(owner_b.clone())?, async {
        let next =
            AdmissionStore::acquire_execution(&second, &owner_b, rotated.revision(), None).await?;
        AdmissionStore::read_for_execution(&second, &owner_b, &next, true).await?;
        AdmissionStore::finish_lease(&second, &owner_b, &next).await?;
        assert!(
            AdmissionStore::read_for_execution(&second, &owner_b, &next, false)
                .await
                .is_err()
        );
        assert!(
            AdmissionStore::finish_lease(&second, &owner_b, &next)
                .await
                .is_err()
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;

    // Race admission against a real concurrent mutation on another pool.
    let admission = run_tenant(
        a.grant_tenant(owner_a.clone())?,
        AdmissionStore::acquire_execution(&first, &owner_a, rotated.revision(), None),
    );
    let rotation = run_central(b.grant_central()?, second.rotate(rotated.revision()));
    let (admitted, changed) = tokio::join!(admission, rotation);
    let changed = changed??;
    if let Ok(lease) = admitted? {
        let status = run_central(b.grant_central()?, second.drain_status(&id)).await??;
        assert_eq!(status.stale, 1);
        run_tenant(
            a.grant_tenant(owner_a.clone())?,
            AdmissionStore::finish_lease(&first, &owner_a, &lease),
        )
        .await??;
    }
    assert!(
        run_central(b.grant_central()?, second.drain_status(&id))
            .await??
            .is_drained()
    );

    // Cancel only after a durable lease was positively acquired. Dropping
    // the future must not erase it or let a replacement revision admit.
    let (signal, received) = tokio::sync::oneshot::channel();
    let mut work = Box::pin(run_tenant(a.grant_tenant(owner_a.clone())?, async {
        let _lease =
            AdmissionStore::acquire_execution(&first, &owner_a, changed.revision(), None).await?;
        let _ = signal.send(());
        std::future::pending::<()>().await;
        Ok::<_, laravel::Error>(())
    }));
    tokio::select! {
        _ = &mut work => panic!("unexpected execution completion"),
        result = received => result?,
    }
    drop(work);
    let newest = run_central(b.grant_central()?, second.rotate(changed.revision())).await??;
    let reopened = run_central(
        b.grant_central()?,
        StoreFormat::Leases.open(&protection, &b.verifier(), &config, &[]),
    )
    .await??;
    let status = run_central(b.grant_central()?, reopened.drain_status(&id)).await??;
    assert_eq!(status.executions, 1);
    assert_eq!(status.stale, 1);
    run_tenant(b.grant_tenant(owner_b.clone())?, async {
        assert!(
            AdmissionStore::acquire_execution(&reopened, &owner_b, newest.revision(), None)
                .await
                .is_err()
        );
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn native_sqlite_leases() -> laravel::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let file = root.path().join("leases.sqlite");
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

#[tokio::test]
async fn native_sqlite_v1_cannot_be_adopted() -> laravel::Result<()> {
    let trusted = tempfile::tempdir()?;
    let protection = NativeProtection::provision(&trusted.path().join("journal"), None)?;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let file = root.path().join("legacy.sqlite");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?;
    let config = ConnectionConfig::sqlite(SqliteOptions::new().filename(file));
    let issuer = Authority::new();
    run_central(issuer.grant_central()?, async {
        let (db, _) = super::super::connect(&config, &[])?;
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        let registry = StoreFormat::Identity
            .initialize(&protection, &issuer.verifier(), &config, &[])
            .await?;
        let id: TenantId = "kept".parse()?;
        let before = registry.create(&id, &TenantMetadata::default()).await?;
        leases::migrate(&db).await?;
        assert!(
            StoreFormat::Leases
                .open(&protection, &issuer.verifier(), &config, &[])
                .await
                .is_err()
        );
        assert!(
            StoreFormat::Leases
                .initialize(&protection, &issuer.verifier(), &config, &[])
                .await
                .is_err()
        );
        assert!(registry.drain_status(&id).await.is_err());
        let reopened = StoreFormat::Identity
            .open(&protection, &issuer.verifier(), &config, &[])
            .await?;
        assert_eq!(reopened.get(&id).await?, Some(before));
        Ok::<_, laravel::Error>(())
    })
    .await?
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires disposable empty loopback PostgreSQL tenancy_native_leases database"]
async fn native_postgres_leases() -> laravel::Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let config = ConnectionConfig::postgres(
        PostgresOptions::new()
            .host("127.0.0.1")
            .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
            .database("tenancy_native_leases")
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
        .database("tenancy_native_leases")
        .username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
        .ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires disposable empty loopback MySQL tenancy_native_leases database"]
async fn native_mysql_leases() -> laravel::Result<()> {
    exercise(ConnectionConfig::mysql(mysql_options()?), Driver::MySql).await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires disposable empty loopback MariaDB tenancy_native_leases database"]
async fn native_mariadb_leases() -> laravel::Result<()> {
    exercise(ConnectionConfig::mariadb(mysql_options()?), Driver::MariaDb).await
}
