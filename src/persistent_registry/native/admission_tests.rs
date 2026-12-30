use super::*;
use crate::persistent_registry::native::{NativeProtection, fixture};

const WORKER_FILE: &str = "TENANCY_TEST_EXIT_DURING_NATIVE_WRITE";

async fn crash_worker(config: ConnectionConfig, path: std::path::PathBuf) -> laravel::Result<()> {
    use crate::{
        database::TenantDatabases,
        durable::{NativeAdmission, run_durable_tenant},
    };
    let protection = NativeProtection::load(
        std::path::Path::new(&std::env::var_os("TENANCY_TEST_JOURNAL").unwrap()),
        fixture::writer(&config)?,
    )?;
    let issuer = Authority::new();
    let tenant = TenantId::from_key(&77_i64)?;
    issuer.activate(&tenant)?;
    let (catalog, grant) = run_central(issuer.grant_central()?, async {
        let store =
            NativeRegistry::open_for_admission(&protection, &issuer.verifier(), &config, &[])
                .await?;
        let admission = NativeAdmission::new(issuer.clone(), std::sync::Arc::new(store))?;
        let grant = admission.authorize(admission.observe(&tenant).await?)?;
        let catalog =
            TenantDatabases::sqlite_native_writable(&admission, [(tenant, "second".into(), path)])
                .await?;
        Ok::<_, laravel::Error>((catalog, grant))
    })
    .await??;
    run_durable_tenant(grant, async {
        catalog
            .current()?
            .transaction(async |db| {
                assert_eq!(
                    db.update_text("records", 1, "marker", "uncommitted")
                        .await?,
                    1
                );
                // Exit without polling commit or dropping the scope and transaction.
                std::process::exit(73);
            })
            .await
    })
    .await
}

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    if let Some(path) = std::env::var_os(WORKER_FILE) {
        return Box::pin(crash_worker(config, path.into())).await;
    }
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let a = Authority::new();
    let tenant: TenantId = "pending-receipt".parse()?;
    a.activate(&tenant)?;
    let registry = run_central(a.grant_central()?, async {
        let (db, _) = super::super::super::connect(&config, &[])?;
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        leases::migrate(&db).await?;
        fleet::migrate(&db).await?;
        receipts::migrate(&db).await?;
        fixture::grant(&db).await?;
        let registry =
            NativeRegistry::initialize_for_admission(&protection, &a.verifier(), &config, &[])
                .await?;
        assert_eq!(registry.driver(), driver);
        assert!(
            NativeRegistry::open_with_receipts(&protection, &a.verifier(), &config, &[])
                .await
                .is_err()
        );
        let row = registry.create(&tenant, &TenantMetadata::default()).await?;
        let result = registry
            .record_trusted_database_operation(
                row.revision(),
                "018f0000-0000-7000-8000-000000000014".parse()?,
                DatabaseOperation::Seed,
                async { Err::<(), _>(RegistryError::InvalidStore.into()) },
            )
            .await;
        assert!(result.is_err());
        assert_eq!(
            registry.database_events(&tenant).await?[0].outcome,
            DatabaseOutcome::Unconfirmed
        );
        Ok::<_, laravel::Error>(registry)
    })
    .await??;
    Box::pin(exercise_admission(
        protection, slot, a, registry, &config, &tenant,
    ))
    .await
}

async fn exercise_admission(
    protection: NativeProtection,
    slot: std::path::PathBuf,
    issuer: Authority,
    registry: NativeRegistry,
    config: &ConnectionConfig,
    quarantined: &TenantId,
) -> laravel::Result<()> {
    use crate::{
        database::TenantDatabases,
        durable::{NativeAdmission, run_durable_tenant},
    };
    use std::sync::Arc;
    #[derive(FromRow)]
    struct Marker {
        marker: String,
    }

    let root = tempfile::tempdir()?;
    let one = TenantId::from_key("77")?;
    let two = TenantId::from_key(&77_i64)?;
    let mut files = Vec::new();
    for (id, name) in [(&one, "first"), (&two, "second")] {
        issuer.activate(id)?;
        let path = root.path().join(name);
        let db = laravel::db::DatabaseManager::new(&Database::default(), root.path()).connect(
            ConnectionConfig::sqlite(SqliteOptions::new().filename(&path).create_if_missing(true)),
        )?;
        db.query("CREATE TABLE records(id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
            .statement()
            .await?;
        db.query("INSERT INTO records VALUES(1, ?)")
            .bind(name)
            .statement()
            .await?;
        db.close().await;
        files.push((id.clone(), name.to_owned(), path));
    }
    let registry = Arc::new(registry);
    assert!(NativeAdmission::new(issuer.clone(), registry.clone()).is_err());
    let (admission, catalog, peer, revision) = run_central(issuer.grant_central()?, async {
        assert!(NativeAdmission::new(Authority::new(), registry.clone()).is_err());
        let admission = NativeAdmission::new(issuer.clone(), registry.clone())?;
        let first = registry.create(&one, &TenantMetadata::default()).await?;
        registry.create(&two, &TenantMetadata::default()).await?;
        let peer = Arc::new(
            NativeRegistry::open_for_admission(&protection, &issuer.verifier(), config, &[])
                .await?,
        );
        let independent = NativeAdmission::new(issuer.clone(), peer.clone())?;
        assert!(
            independent
                .authorize(admission.observe(&one).await?)
                .is_err()
        );
        if let laravel::config::database::Source::Sqlite(options) = &config.source {
            assert!(
                TenantDatabases::sqlite_native(
                    &admission,
                    [(one.clone(), "central".into(), options.filename.clone())]
                )
                .await
                .is_err()
            );
        }
        let catalog = TenantDatabases::sqlite_native_writable(&admission, files.clone()).await?;
        Ok::<_, laravel::Error>((admission, catalog, peer, first.revision().clone()))
    })
    .await??;
    let grant = async |id: &TenantId| {
        run_central(issuer.grant_central()?, async {
            Ok::<_, laravel::Error>(admission.authorize(admission.observe(id).await?)?)
        })
        .await?
    };
    let denied: laravel::Result<()> = run_durable_tenant(grant(quarantined).await?, async {
        panic!("quarantined handler polled")
    })
    .await;
    assert!(denied.is_err());
    let stale = grant(&one).await?;
    let nested = grant(&one).await?;
    let (start, started) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    let work = run_durable_tenant(grant(&one).await?, async {
        let nested_result: laravel::Result<()> =
            run_durable_tenant(nested, async { panic!("nested handler polled") }).await;
        assert!(nested_result.is_err());
        assert!(catalog.connection("second").is_err());
        let db = catalog.current()?;
        assert_eq!(
            db.find::<Marker>("records", 1).await?.unwrap().marker,
            "first"
        );
        assert_eq!(db.update_text("records", 1, "marker", "updated").await?, 1);
        start.send(()).unwrap();
        resumed.await?;
        assert!(db.find::<Marker>("records", 1).await.is_err());
        Ok(db)
    });
    let rotation = async {
        started.await?;
        let rotated = run_central(issuer.grant_central()?, peer.rotate(&revision)).await??;
        let denied: laravel::Result<()> = run_durable_tenant(grant(&one).await?, async {
            panic!("replacement polled before drain")
        })
        .await;
        assert!(denied.is_err());
        resume.send(()).unwrap();
        Ok::<_, laravel::Error>(rotated)
    };
    let (retained, rotated) = tokio::join!(work, rotation);
    let retained = retained?;
    let rotated = rotated?;
    assert!(retained.find::<Marker>("records", 1).await.is_err());
    let denied: laravel::Result<()> =
        run_durable_tenant(stale, async { panic!("stale handler polled") }).await;
    assert!(denied.is_err());
    let fresh = run_central(
        issuer.grant_central()?,
        TenantDatabases::sqlite_native(&admission, files),
    )
    .await??;
    run_durable_tenant(grant(&one).await?, async {
        assert!(catalog.current().is_err());
        assert_eq!(
            fresh
                .current()?
                .find::<Marker>("records", 1)
                .await?
                .unwrap()
                .marker,
            "updated"
        );
        Ok(())
    })
    .await?;
    run_durable_tenant(grant(&two).await?, async {
        assert_eq!(
            fresh
                .current()?
                .find::<Marker>("records", 1)
                .await?
                .unwrap()
                .marker,
            "second"
        );
        Ok(())
    })
    .await?;
    let (send, receive) = tokio::sync::oneshot::channel();
    let mut cancelled = Box::pin(run_durable_tenant(grant(&one).await?, async {
        fresh
            .current()?
            .transaction(async |_| {
                send.send(()).unwrap();
                std::future::pending::<laravel::Result<()>>().await
            })
            .await
    }));
    tokio::select! {
        _ = &mut cancelled => panic!("transaction did not suspend"),
        result = receive => result?,
    }
    drop(cancelled);
    run_central(issuer.grant_central()?, async {
        peer.rotate(rotated.revision()).await?;
        let status = peer.drain_status(&one).await?;
        assert_eq!(
            (status.executions, status.operations, status.stale),
            (1, 1, 2)
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let denied: laravel::Result<()> = run_durable_tenant(grant(&one).await?, async {
        panic!("cancelled work lost its fence")
    })
    .await;
    assert!(denied.is_err());
    let path = root.path().join("second");
    let mut worker = std::process::Command::new(std::env::current_exe()?);
    worker
        .args([
            "--include-ignored",
            "--exact",
            std::thread::current().name().unwrap(),
        ])
        .env(WORKER_FILE, &path)
        .env("TENANCY_TEST_JOURNAL", slot);
    if let laravel::config::database::Source::Sqlite(options) = &config.source {
        worker.env("TENANCY_TEST_NATIVE_CENTRAL", &options.filename);
    }
    assert_eq!(worker.status()?.code(), Some(73));
    let inspect = laravel::db::DatabaseManager::new(&Database::default(), root.path()).connect(
        ConnectionConfig::sqlite(SqliteOptions::new().filename(&path)),
    )?;
    assert_eq!(
        inspect
            .query("SELECT marker FROM records WHERE id=1")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("second")
    );
    inspect.close().await;
    run_central(issuer.grant_central()?, async {
        let reopened =
            NativeRegistry::open_for_admission(&protection, &issuer.verifier(), config, &[])
                .await?;
        let current = reopened.get(&two).await?.unwrap();
        reopened.rotate(current.revision()).await?;
        let drain = reopened.drain_status(&two).await?;
        assert_eq!((drain.executions, drain.operations, drain.stale), (1, 1, 2));
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let blocked: laravel::Result<()> = run_durable_tenant(grant(&two).await?, async {
        panic!("worker exit lost its fence")
    })
    .await;
    assert!(blocked.is_err());
    Ok(())
}

#[tokio::test]
async fn native_sqlite_admission() -> laravel::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if std::env::var_os(WORKER_FILE).is_some() {
        let file = std::env::var("TENANCY_TEST_NATIVE_CENTRAL")?;
        return exercise(
            ConnectionConfig::sqlite(SqliteOptions::new().filename(file)),
            Driver::Sqlite,
        )
        .await;
    }
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let file = root.path().join("receipts.sqlite");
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
#[ignore = "requires empty disposable loopback PostgreSQL tenancy_native_admission database"]
async fn native_postgres_admission() -> laravel::Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let config = ConnectionConfig::postgres(
        PostgresOptions::new()
            .host("127.0.0.1")
            .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
            .database("tenancy_native_admission")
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
        .database("tenancy_native_admission")
        .username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
        .ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires empty disposable loopback MySQL tenancy_native_admission database"]
async fn native_mysql_admission() -> laravel::Result<()> {
    exercise(ConnectionConfig::mysql(mysql_options()?), Driver::MySql).await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires empty disposable loopback MariaDB tenancy_native_admission database"]
async fn native_mariadb_admission() -> laravel::Result<()> {
    exercise(ConnectionConfig::mariadb(mysql_options()?), Driver::MariaDb).await
}
