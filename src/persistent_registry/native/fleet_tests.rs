use super::*;
use crate::persistent_registry::native::{NativeProtection, StoreFormat, fixture};
use crate::{Authority, persistent_registry::AdmissionStore, run_central, run_tenant};
use laravel::config::database::{ConnectionConfig, SqliteOptions};

mod tenants {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/templates/create_tenants.rs"
    ));
}
mod domains {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/templates/create_domains.rs"
    ));
}
mod leases {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/templates/create_native_leases.rs"
    ));
}
mod fleet {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/templates/create_native_fleet.rs"
    ));
}

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let issuer = Authority::new();
    let pending: TenantId = "pending-native".parse()?;
    let other: TenantId = "other-native".parse()?;
    let active: TenantId = "active-native".parse()?;
    issuer.activate(&active)?;
    let request: Uuid = "018f0000-0000-7000-8000-000000000001".parse()?;
    let next_request: Uuid = "018f0000-0000-7000-8000-000000000002".parse()?;
    let profile = TenantMetadata::parse(r#"{"plan":"synthetic"}"#)?;
    let (registry, record) = run_central(issuer.grant_central()?, async {
        let (db, _) = super::super::connect(&config, &[])?;
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        leases::migrate(&db).await?;
        assert!(
            StoreFormat::Fleet
                .initialize(&protection, &issuer.verifier(), &config, &[])
                .await
                .is_err()
        );
        fleet::migrate(&db).await?;
        fixture::grant(&db).await?;
        let registry = StoreFormat::Fleet
            .initialize(&protection, &issuer.verifier(), &config, &[])
            .await?;
        assert_eq!(registry.driver(), driver);
        assert!(
            StoreFormat::Leases
                .open(&protection, &issuer.verifier(), &config, &[])
                .await
                .is_err()
        );
        let row = registry.create(&active, &profile).await?;
        Ok::<_, laravel::Error>((registry, row))
    })
    .await??;
    let second = run_central(
        issuer.grant_central()?,
        StoreFormat::Fleet.open(&protection, &issuer.verifier(), &config, &[]),
    )
    .await??;
    assert!(
        registry
            .reserve_pending(&pending, request, [1; 32], &profile)
            .await
            .is_err()
    );
    run_central(issuer.grant_central()?, async {
        // Competing reservations may return one identical committed row, or
        // a storage error; they must not duplicate the allocation.
        let (left, right) = tokio::join!(
            registry.reserve_pending(&pending, request, [1; 32], &profile),
            second.reserve_pending(&pending, request, [1; 32], &profile)
        );
        let row = left.or(right)?;
        assert_eq!(row.state(), NativePendingState::Reserved);
        assert!(registry.get(&pending).await?.is_none());
        assert!(registry.create(&pending, &profile).await.is_err());
        assert!(
            second
                .reserve_pending(&other, request, [1; 32], &profile)
                .await
                .is_err()
        );
        assert!(
            second
                .reserve_pending(&pending, next_request, [1; 32], &profile)
                .await
                .is_err()
        );
        assert!(
            second
                .reserve_pending(&pending, request, [2; 32], &profile)
                .await
                .is_err()
        );
        assert_eq!(registry.pending_tenants().await?.len(), 1);
        let cancelled = second.cancel_pending(&row).await?;
        assert_eq!(cancelled.state(), NativePendingState::Cancelled);
        assert!(registry.cancel_pending(&row).await.is_err());
        assert!(registry.create(&pending, &profile).await.is_err());
        assert!(
            registry
                .reserve_pending(&pending, request, [1; 32], &profile)
                .await?
                == cancelled
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let owner = issuer.verifier().snapshot_tenant(&active)?;
    let execution = run_tenant(
        issuer.grant_tenant(owner.clone())?,
        AdmissionStore::acquire_execution(&registry, &owner, record.revision(), None),
    )
    .await??;
    use crate::events::{TenantMaintenanceModeDisabled, TenantMaintenanceModeEnabled};
    use laravel::{Application, config::Env, event::Event};
    use std::sync::{Arc, Mutex};
    let changes = Arc::new(Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let changes = changes.clone();
            move |events, _| {
                let down = changes.clone();
                events.listen(move |event: Event<TenantMaintenanceModeEnabled>| {
                    let down = down.clone();
                    async move {
                        down.lock()
                            .unwrap()
                            .push((true, event.tenant.clone(), event.revision));
                    }
                });
                events.listen(move |event: Event<TenantMaintenanceModeDisabled>| {
                    let changes = changes.clone();
                    async move {
                        changes
                            .lock()
                            .unwrap()
                            .push((false, event.tenant.clone(), event.revision));
                    }
                });
            }
        })
        .create();
    let on = run_central(
        issuer.grant_central()?,
        app.scope(async || second.set_maintenance(record.revision(), true).await),
    )
    .await??;
    assert_eq!(on.revision().number(), record.revision().number() + 1);
    run_tenant(issuer.grant_tenant(owner.clone())?, async {
        assert!(
            AdmissionStore::acquire_operation(&registry, &owner, &execution)
                .await
                .is_err()
        );
        AdmissionStore::finish_lease(&registry, &owner, &execution).await?;
        assert!(
            AdmissionStore::acquire_execution(&registry, &owner, on.revision(), None)
                .await
                .is_err()
        );
        assert!(
            AdmissionStore::acquire_execution(&registry, &owner, on.revision(), Some([1; 32]))
                .await
                .is_err()
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let off = run_central(
        issuer.grant_central()?,
        app.scope(async || {
            assert!(registry.in_maintenance(&active).await?);
            assert!(
                registry
                    .set_maintenance(record.revision(), false)
                    .await
                    .is_err()
            );
            assert_eq!(registry.set_maintenance(on.revision(), true).await?, on);
            second.set_maintenance(on.revision(), false).await
        }),
    )
    .await??;
    assert_eq!(
        *changes.lock().unwrap(),
        [
            (true, active.clone(), on.revision().number()),
            (false, active.clone(), off.revision().number()),
        ]
    );
    run_tenant(issuer.grant_tenant(owner.clone())?, async {
        let lease =
            AdmissionStore::acquire_execution(&registry, &owner, off.revision(), None).await?;
        AdmissionStore::finish_lease(&registry, &owner, &lease).await
    })
    .await??;
    run_central(issuer.grant_central()?, async {
        let reopened = StoreFormat::Fleet.open(&protection,&issuer.verifier(), &config, &[]).await?;
        assert_eq!(
            reopened.pending_tenants().await?[0].state(),
            NativePendingState::Cancelled
        );
        assert!(!reopened.in_maintenance(&active).await?);
        assert!(reopened.drain_status(&active).await?.is_drained());
        // A damaged stage must not revive a retained cancellation on replay.
        let (db, _) = super::super::connect(&config, &[])?;
        db.query("UPDATE tenancy_native_pending SET stage=0 WHERE revision=2").update().await?;
        assert!(registry.pending_tenants().await.is_err());
        assert!(second.reserve_pending(&pending, request, [1; 32], &profile).await.is_err());
        db.query("UPDATE tenancy_native_pending SET stage=1, binding='0000000000000000000000000000000000000000000000000000000000000000' WHERE revision=2").update().await?;
        assert!(registry.pending_tenants().await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await?
}

#[tokio::test]
async fn native_sqlite_fleet() -> laravel::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let file = root.path().join("fleet.sqlite");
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
#[ignore = "requires empty disposable loopback PostgreSQL tenancy_native_fleet database"]
async fn native_postgres_fleet() -> laravel::Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let config = ConnectionConfig::postgres(
        PostgresOptions::new()
            .host("127.0.0.1")
            .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
            .database("tenancy_native_fleet")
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
        .database("tenancy_native_fleet")
        .username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
        .ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires empty disposable loopback MySQL tenancy_native_fleet database"]
async fn native_mysql_fleet() -> laravel::Result<()> {
    exercise(ConnectionConfig::mysql(mysql_options()?), Driver::MySql).await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires empty disposable loopback MariaDB tenancy_native_fleet database"]
async fn native_mariadb_fleet() -> laravel::Result<()> {
    exercise(ConnectionConfig::mariadb(mysql_options()?), Driver::MariaDb).await
}
