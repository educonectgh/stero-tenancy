use super::*;
use crate::persistent_registry::native::{NativeProtection, StoreFormat, fixture};
use crate::{
    Authority, TenantDomain, TenantKeyKind, TenantModel,
    persistent_registry::{AdmissionStore, BuiltinIdGenerator, TenantMetadata},
    provider::{DatabaseAdapter, IdGeneration, TenancyProfile},
    run_central, run_tenant,
};
use laravel::config::database::ConnectionConfig;
#[cfg(feature = "sqlite")]
use laravel::config::database::SqliteOptions;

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
mod receipts {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/templates/create_native_receipts.rs"
    ));
}

#[path = "admission_tests.rs"]
mod admission;

struct FixtureModel(String);
impl TenantModel for FixtureModel {
    type Key = String;
    fn tenant_key(&self) -> &String {
        &self.0
    }
}
impl TenantDomain for FixtureModel {
    type Key = String;
    fn tenant_key(&self) -> &String {
        &self.0
    }
    fn domain(&self) -> &str {
        "native-config.example.test"
    }
}

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let a = Authority::new();
    let b = Authority::new();
    let tenant: TenantId = "receipt-tenant".parse()?;
    let other: TenantId = "other-receipt-tenant".parse()?;
    let failed: TenantId = "failure-tenant".parse()?;
    a.activate(&tenant)?;
    b.activate(&tenant)?;
    let first_id: Uuid = "018f0000-0000-7000-8000-000000000011".parse()?;
    let pending_id: Uuid = "018f0000-0000-7000-8000-000000000012".parse()?;
    let failed_id: Uuid = "018f0000-0000-7000-8000-000000000013".parse()?;
    let (registry, record, another, failed_row) = run_central(a.grant_central()?, async {
        let (db, _) = super::super::connect(&config, &[])?;
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        leases::migrate(&db).await?;
        fleet::migrate(&db).await?;
        assert!(
            StoreFormat::Receipts
                .initialize(&protection, &a.verifier(), &config, &[])
                .await
                .is_err()
        );
        receipts::migrate(&db).await?;
        fixture::grant(&db).await?;
        let registry = StoreFormat::Receipts
            .initialize(&protection, &a.verifier(), &config, &[])
            .await?;
        assert_eq!(registry.driver(), driver);
        assert!(
            StoreFormat::Admission
                .open(&protection, &a.verifier(), &config, &[])
                .await
                .is_err()
        );
        assert!(
            StoreFormat::Admission
                .initialize(&protection, &a.verifier(), &config, &[])
                .await
                .is_err()
        );
        let record = registry.create(&tenant, &TenantMetadata::default()).await?;
        let another = registry.create(&other, &TenantMetadata::default()).await?;
        let failed_row = registry.create(&failed, &TenantMetadata::default()).await?;
        Ok::<_, laravel::Error>((registry, record, another, failed_row))
    })
    .await??;
    let profile = TenancyProfile::new::<FixtureModel, FixtureModel>(
        match driver {
            Driver::Sqlite => DatabaseAdapter::Sqlite,
            Driver::Postgres => DatabaseAdapter::Postgres,
            Driver::MySql => DatabaseAdapter::MySql,
            Driver::MariaDb => DatabaseAdapter::MariaDb,
        },
        TenantKeyKind::Text,
        IdGeneration::Builtin(BuiltinIdGenerator::RandomHex { bytes: 16 }),
    );
    let verifier = b.verifier();
    let reopen = || StoreFormat::Receipts.open(&protection, &verifier, &config, &[]);
    assert!(reopen().await.is_err());
    let second = run_central(b.grant_central()?, reopen()).await??;
    assert_eq!(second.driver(), driver);
    run_central(b.grant_central()?, async {
        let generated = profile
            .create_generated(&second, &TenantMetadata::default(), 3)
            .await?;
        assert_eq!(generated.tenant_id().key_kind(), &TenantKeyKind::Text);
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let owner = a.verifier().snapshot_tenant(&tenant)?;
    let lease = run_tenant(
        a.grant_tenant(owner.clone())?,
        AdmissionStore::acquire_execution(&registry, &owner, record.revision(), None),
    )
    .await??;
    run_central(b.grant_central()?, async {
        let denied: laravel::Result<Recorded<()>> = second
            .record_trusted_database_operation(
                record.revision(),
                first_id,
                DatabaseOperation::Migrate,
                async { panic!("effect polled while lease exists") },
            )
            .await;
        assert!(denied.is_err());
    })
    .await?;
    run_tenant(
        a.grant_tenant(owner.clone())?,
        AdmissionStore::finish_lease(&registry, &owner, &lease),
    )
    .await??;

    run_central(a.grant_central()?, async {
        use crate::{
            database::maintenance::{Change, Report},
            events::{DatabaseMigrated, DatabaseTarget, MigratingDatabase},
        };
        use laravel::{Application, config::Env, event::Event};
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        let log = Arc::new(Mutex::new(Vec::new()));
        let reject = Arc::new(AtomicBool::new(true));
        let app = Application::configure()
            .replace_env(Env::default())
            .with_events({
                let log = log.clone();
                move |events, _| {
                    let before = log.clone();
                    events.listen(move |event: Event<MigratingDatabase>| {
                        let before = before.clone();
                        let reject = reject.clone();
                        async move {
                            before.lock().unwrap().push((false, event.target));
                            if reject.swap(false, Ordering::SeqCst) {
                                return Err(std::io::Error::other("veto").into());
                            }
                            Ok::<_, laravel::Error>(())
                        }
                    });
                    events.listen_at_dispatch(move |event: Event<DatabaseMigrated>| {
                        let log = log.clone();
                        async move {
                            log.lock().unwrap().push((true, event.target));
                            Err::<(), laravel::Error>(std::io::Error::other("after commit").into())
                        }
                    });
                }
            })
            .create();
        let target = DatabaseTarget::Registered {
            revision: record.revision().number(),
            operation_id: Some(first_id),
        };
        app.scope(async || {
            let perform = async |apply: bool| {
                registry
                    .record_effect(
                        record.revision(),
                        first_id,
                        DatabaseOperation::Migrate,
                        async {
                            assert!(apply, "rejected or completed operation was polled");
                            Ok(Report {
                                tenant: tenant.clone(),
                                applied: true,
                                changes: vec![Change::Migrate("sample")],
                            })
                        },
                    )
                    .await
            };
            assert!(perform(false).await.is_err());
            assert!(registry.database_events(&tenant).await?.is_empty());
            assert!(matches!(perform(true).await?, Recorded::Completed(_)));
            assert_eq!(perform(false).await?, Recorded::AlreadyCompleted);
            Ok::<_, laravel::Error>(())
        })
        .await?;
        assert_eq!(
            *log.lock().unwrap(),
            [(false, target), (false, target), (true, target)]
        );
        assert_eq!(
            registry.database_events(&tenant).await?[0].outcome,
            DatabaseOutcome::Succeeded
        );
        let (db, _) = super::super::connect(&config, &[])?;
        db.query("UPDATE tenancy_native_receipts SET revision=2")
            .update()
            .await?;
        assert!(registry.database_events(&tenant).await.is_err());
        assert!(second.rotate(record.revision()).await.is_err());
        db.query("UPDATE tenancy_native_receipts SET revision=1, operation=5")
            .update()
            .await?;
        assert!(registry.database_events(&tenant).await.is_err());
        assert!(registry.retire(record.revision()).await.is_err());
        db.query("UPDATE tenancy_native_receipts SET operation=1")
            .update()
            .await?;
        assert!(
            registry
                .record_trusted_database_operation(
                    another.revision(),
                    first_id,
                    DatabaseOperation::Migrate,
                    async { Ok(()) }
                )
                .await
                .is_err()
        );
        let failure = registry
            .record_trusted_database_operation(
                failed_row.revision(),
                failed_id,
                DatabaseOperation::Seed,
                async { Err::<(), laravel::Error>(RegistryError::InvalidStore.into()) },
            )
            .await;
        assert!(failure.is_err());
        assert_eq!(
            registry.database_events(&failed).await?[0].outcome,
            DatabaseOutcome::Unconfirmed
        );
        assert!(registry.rotate(failed_row.revision()).await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await??;

    // Stop precisely after the committed reservation starts polling the
    // effect. It must retain pending evidence across reopen.
    let (signal, received) = tokio::sync::oneshot::channel();
    let mut work = Box::pin(run_central(
        a.grant_central()?,
        registry.record_trusted_database_operation(
            record.revision(),
            pending_id,
            DatabaseOperation::Seed,
            async {
                let _ = signal.send(());
                std::future::pending::<laravel::Result<()>>().await
            },
        ),
    ));
    tokio::select! {
        _=&mut work=>panic!("unexpected effect completion"),
        result=received=>result?,
    }
    let owner_b = b.verifier().snapshot_tenant(&tenant)?;
    run_tenant(b.grant_tenant(owner_b.clone())?, async {
        assert!(
            AdmissionStore::acquire_execution(&second, &owner_b, record.revision(), None)
                .await
                .is_err()
        );
    })
    .await?;
    run_central(b.grant_central()?, async {
        assert!(second.rotate(record.revision()).await.is_err());
        assert!(
            second
                .record_trusted_database_operation(
                    record.revision(),
                    pending_id,
                    DatabaseOperation::Seed,
                    async { Ok(()) }
                )
                .await
                .is_err()
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    drop(work);
    run_central(b.grant_central()?, async {
        let reopened = StoreFormat::Receipts
            .open(&protection, &b.verifier(), &config, &[])
            .await?;
        let rows = reopened.database_events(&tenant).await?;
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().any(
                |row| row.operation_id == pending_id && row.outcome == DatabaseOutcome::Pending
            )
        );
        assert!(reopened.rotate(record.revision()).await.is_err());
        assert!(reopened.database_events(&other).await?.is_empty());
        let (db, _) = super::super::connect(&config, &[])?;
        let serial = db
            .query("SELECT serial FROM tenancy_meta")
            .scalar::<i64>()
            .await?
            .unwrap();
        // Simulate both crash windows. No new handle or worker may infer
        // commit from the SQL serial alone or release the pending receipt.
        for committed in [false, true] {
            let mut journal = protection.lock().await?;
            journal.reserve(serial + 1)?;
            if committed {
                db.query("UPDATE tenancy_meta SET serial=serial+1")
                    .update()
                    .await?;
            }
            drop(journal);
            assert!(reopen().await.is_err());
            let incident = protection.incident(&b.verifier()).await?.unwrap();
            assert_eq!(incident.confirmed, Some(serial));
            assert_eq!(incident.pending, Some(serial + 1));
            let proven = serial + i64::from(committed);
            assert!(
                protection
                    .reconcile(
                        &b.verifier(),
                        &config,
                        &[],
                        &incident,
                        serial + i64::from(!committed)
                    )
                    .await
                    .is_err()
            );
            protection
                .reconcile(&b.verifier(), &config, &[], &incident, proven)
                .await?;
            assert!(reopened.get(&tenant).await.is_err());
            reopen().await?;
        }
        let active = reopen().await?;
        assert!(active.rotate(record.revision()).await.is_err());
        assert!(
            active
                .database_events(&tenant)
                .await?
                .iter()
                .any(|event| event.operation_id == pending_id
                    && event.outcome == DatabaseOutcome::Pending)
        );
        db.query("UPDATE tenancy_meta SET schema_version=5")
            .update()
            .await?;
        assert!(
            StoreFormat::Admission
                .open(&protection, &b.verifier(), &config, &[])
                .await
                .is_err()
        );
        assert!(reopen().await.is_err());
        db.query("UPDATE tenancy_meta SET schema_version=4")
            .update()
            .await?;
        assert!(reopen().await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await?
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn native_sqlite_receipts() -> laravel::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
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
#[ignore = "requires empty disposable loopback PostgreSQL tenancy_native_receipts database"]
async fn native_postgres_receipts() -> laravel::Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let config = ConnectionConfig::postgres(
        PostgresOptions::new()
            .host("127.0.0.1")
            .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
            .database("tenancy_native_receipts")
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
        .database("tenancy_native_receipts")
        .username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
        .ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires empty disposable loopback MySQL tenancy_native_receipts database"]
async fn native_mysql_receipts() -> laravel::Result<()> {
    exercise(ConnectionConfig::mysql(mysql_options()?), Driver::MySql).await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires empty disposable loopback MariaDB tenancy_native_receipts database"]
async fn native_mariadb_receipts() -> laravel::Result<()> {
    exercise(ConnectionConfig::mariadb(mysql_options()?), Driver::MariaDb).await
}
