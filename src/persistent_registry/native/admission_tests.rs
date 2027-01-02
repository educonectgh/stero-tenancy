use super::*;
#[cfg(not(feature = "sqlite"))]
#[path = "server_runtime.rs"]
mod server;
#[cfg(feature = "sqlite")]
use crate::persistent_registry::fleet::{NativePool, SqliteFiles, SqliteTemplate};
use crate::provider::TenancyConfig;
use laravel::config::database::Database;
use std::sync::Arc;

#[cfg(feature = "sqlite")]
#[derive(Default)]
struct Template {
    pause: Option<Arc<tokio::sync::Notify>>,
    fail: bool,
}
#[cfg(feature = "sqlite")]
impl SqliteTemplate for Template {
    async fn seed(&self, tx: &mut Transaction<'_>, _: &TenantMetadata) -> laravel::Result<()> {
        tx.query("CREATE TABLE sample (id INTEGER PRIMARY KEY)")
            .statement()
            .await?;
        Ok(())
    }
    async fn personalize(
        &self,
        tx: &mut Transaction<'_>,
        _: &TenantMetadata,
    ) -> laravel::Result<()> {
        tx.query("INSERT INTO sample VALUES(1)").statement().await?;
        if self.fail {
            return Err(RegistryError::InvalidGenerator.into());
        }
        if let Some(signal) = &self.pause {
            signal.notify_one();
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}
use crate::persistent_registry::native::{NativeProtection, fixture};

const WORKER_FILE: &str = "TENANCY_TEST_EXIT_DURING_NATIVE_WRITE";
const APPLICATION: &str = "TENANCY_TEST_NATIVE_APPLICATION";
const RECOVERY_WORKER: &str = "TENANCY_TEST_NATIVE_RECOVERY_WORKER";

fn child(_config: &ConnectionConfig) -> laravel::Result<std::process::Command> {
    let mut worker = std::process::Command::new(std::env::current_exe()?);
    worker.args([
        "--include-ignored",
        "--exact",
        std::thread::current().name().unwrap(),
    ]);
    #[cfg(feature = "sqlite")]
    if let laravel::config::database::Source::Sqlite(options) = &_config.source {
        worker.env("TENANCY_TEST_NATIVE_CENTRAL", &options.filename);
    }
    Ok(worker)
}

async fn crash_worker(config: ConnectionConfig, path: std::path::PathBuf) -> laravel::Result<()> {
    use crate::durable::{NativeAdmission, run_durable_tenant};
    let protection = NativeProtection::load(
        std::path::Path::new(&std::env::var_os("TENANCY_TEST_JOURNAL").unwrap()),
        fixture::writer(&config)?,
    )?;
    let issuer = Authority::new();
    let tenant = TenantId::from_key(&77_i64)?;
    issuer.activate(&tenant)?;
    let (catalog, grant) = run_central(issuer.grant_central()?, async {
        let store = StoreFormat::Admission
            .open(&protection, &issuer.verifier(), &config, &[])
            .await?;
        // This child has not registered yet. The other process alone must block review.
        let stale = store.get(&TenantId::from_key("77")?).await?.unwrap();
        let review = crate::persistent_registry::Reconciliation {
            operator: 1,
            evidence: 2,
        };
        assert_eq!(
            store
                .reconcile_stopped_workers(stale.revision(), review)
                .await
                .unwrap_err()
                .downcast_ref::<RegistryError>(),
            Some(&RegistryError::DrainPending)
        );
        let admission = NativeAdmission::new(issuer.clone(), Arc::new(store))?;
        let grant = admission.authorize(admission.observe(&tenant).await?)?;
        let catalog = bind(&admission, vec![(tenant, "second".into(), path)], false).await?;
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
                println!("transaction open");
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                assert_eq!(line, "exit\n");
                // Exit without polling commit or dropping the scope and transaction.
                std::process::exit(73);
            })
            .await
    })
    .await
}

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    #[cfg(not(feature = "sqlite"))]
    server::check_driver(&config, driver).await?;
    if let Some(path) = std::env::var_os(WORKER_FILE) {
        return Box::pin(crash_worker(config, path.into())).await;
    }
    let Some(root) = std::env::var_os(APPLICATION) else {
        let trusted = tempfile::tempdir()?;
        let status = child(&config)?.env(APPLICATION, trusted.path()).status()?;
        assert_eq!(status.code(), Some(74));
        return Box::pin(recover(&config, trusted.path())).await;
    };
    let slot = std::path::PathBuf::from(root).join("journal");
    if std::env::var_os(RECOVERY_WORKER).is_some() {
        return Box::pin(hold_recovery_worker(&config, &slot)).await;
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
        if driver == Driver::Sqlite {
            db.query("CREATE TABLE tenancy_queue_steps(dispatch TEXT)")
                .unprepared()
                .await?;
            assert!(
                StoreFormat::Admission
                    .initialize(&protection, &a.verifier(), &config, &[])
                    .await
                    .is_err()
            );
            db.query("DROP TABLE tenancy_queue_steps")
                .unprepared()
                .await?;
        }
        crate::queue::replay::runtime::migrate(&db).await?;
        if driver == Driver::Sqlite {
            assert!(crate::queue::replay::runtime::migrate(&db).await.is_err());
            db.query("INSERT INTO tenancy_queue_steps VALUES ('prior-installation', 1)")
                .statement()
                .await?;
            for format in [StoreFormat::Receipts, StoreFormat::Admission] {
                assert!(
                    format
                        .initialize(&protection, &a.verifier(), &config, &[])
                        .await
                        .is_err()
                );
            }
            db.query("DELETE FROM tenancy_queue_steps WHERE dispatch='prior-installation'")
                .statement()
                .await?;
        }
        fixture::grant(&db).await?;
        let registry = StoreFormat::Admission
            .initialize(&protection, &a.verifier(), &config, &[])
            .await?;
        assert_eq!(registry.driver(), driver);
        assert!(
            StoreFormat::Receipts
                .open(&protection, &a.verifier(), &config, &[])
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
    #[cfg(feature = "sqlite")]
    Box::pin(provisioning(&a, &registry, &protection, &config)).await?;
    Box::pin(exercise_admission(
        protection.clone(),
        slot.clone(),
        a.clone(),
        registry,
        &config,
        &tenant,
    ))
    .await?;
    run_central(a.grant_central()?, async {
        let registry = StoreFormat::Admission
            .open(&protection, &a.verifier(), &config, &[])
            .await?;
        let row = registry
            .create(&"applied".parse()?, &TenantMetadata::default())
            .await?;
        registry
            .record_trusted_database_operation::<()>(
                row.revision(),
                "018f0000-0000-7000-8000-000000000018".parse()?,
                DatabaseOperation::Seed,
                async {
                    std::fs::write(slot.with_extension("effect"), b"once")?;
                    std::process::exit(74)
                },
            )
            .await?;
        Ok::<_, laravel::Error>(())
    })
    .await?
}

async fn hold_recovery_worker(
    config: &ConnectionConfig,
    slot: &std::path::Path,
) -> laravel::Result<()> {
    use std::io::Write;
    let issuer = Authority::new();
    let protection = NativeProtection::load(slot, fixture::writer(config)?)?;
    run_central(issuer.grant_central()?, async {
        StoreFormat::Admission
            .open(&protection, &issuer.verifier(), config, &[])
            .await?
            .register_worker()
    })
    .await??;
    writeln!(std::io::stdout(), "recovery worker registered")?;
    std::io::stdout().flush()?;
    assert_eq!(std::io::stdin().read_line(&mut String::new())?, 0);
    Ok(())
}

async fn journal_reconciliation_after_worker_exit(
    config: &ConnectionConfig,
    root: &std::path::Path,
    protection: &NativeProtection,
    verifier: &crate::AuthorityVerifier,
    previous: NativeRegistry,
    tenant: &TenantId,
) -> laravel::Result<NativeRegistry> {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let mut worker = child(config)?
        .arg("--nocapture")
        .env(APPLICATION, root)
        .env(RECOVERY_WORKER, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdin = worker.stdin.take().unwrap();
    let mut output = BufReader::new(worker.stdout.take().unwrap());
    let mut line = String::new();
    while !line.ends_with("recovery worker registered\n") {
        line.clear();
        assert_ne!(output.read_line(&mut line)?, 0, "worker did not register");
    }

    let attempt = async {
        protection.lock().await?.quarantine()?;
        let incident = protection.incident(verifier).await?.unwrap();
        let serial = incident.confirmed.unwrap();
        let result = protection
            .reconcile(verifier, config, &[], &incident, serial)
            .await;
        Ok::<_, laravel::Error>((incident, serial, result))
    }
    .await;
    drop(stdin);
    assert!(worker.wait()?.success());
    let (incident, serial, result) = attempt?;
    assert_eq!(
        result.unwrap_err().downcast_ref::<RegistryError>(),
        Some(&RegistryError::DrainPending)
    );
    assert_eq!(protection.incident(verifier).await?, Some(incident.clone()));
    protection
        .reconcile(verifier, config, &[], &incident, serial)
        .await?;
    assert!(protection.incident(verifier).await?.is_none());
    assert_eq!(
        previous
            .get(tenant)
            .await
            .unwrap_err()
            .downcast_ref::<RegistryError>(),
        Some(&RegistryError::InvalidStore)
    );
    let reopened = StoreFormat::Admission
        .open(protection, verifier, config, &[])
        .await?;
    assert!(reopened.get(tenant).await?.is_some());
    Ok(reopened)
}

async fn recover(config: &ConnectionConfig, root: &std::path::Path) -> laravel::Result<()> {
    use crate::durable::{NativeAdmission, run_durable_tenant};
    use crate::persistent_registry::Reconciliation;
    #[cfg(feature = "sqlite")]
    use crate::persistent_registry::native::NativePendingState;
    use crate::persistent_registry::sync::GlobalId;
    let issuer = Authority::new();
    let one = TenantId::from_key("77")?;
    let two = TenantId::from_key(&77_i64)?;
    issuer.activate(&one)?;
    let protection = NativeProtection::load(&root.join("journal"), fixture::writer(config)?)?;
    let review = Reconciliation {
        operator: 7,
        evidence: 81,
    };
    let (catalog, grant) = run_central(issuer.grant_central()?, async {
        let verifier = issuer.verifier();
        let previous = StoreFormat::Admission
            .open(&protection, &verifier, config, &[])
            .await?;
        let registry = Arc::new(
            Box::pin(journal_reconciliation_after_worker_exit(
                config,
                root,
                &protection,
                &verifier,
                previous,
                &one,
            ))
            .await?,
        );
        let sync_key = GlobalId::new("recovery_profile", 42)?;
        let evidence = 81.try_into()?;
        for id in [&one, &two] {
            let row = registry.get(id).await?.unwrap();
            let claim = registry.sync_claim(sync_key, row.revision()).await?.unwrap();
            assert_eq!(claim.version(), 3);
            assert!(claim.revision() < row.revision().number());
            // The process has stopped, but unresolved execution leases still
            // prohibit clearing the claim until an operator reconciles them.
            assert_eq!(
                registry.review_sync_claim(sync_key, row.revision(), &claim, evidence)
                    .await.unwrap_err().downcast_ref::<RegistryError>(),
                Some(&RegistryError::DrainPending)
            );
            assert_eq!(registry.drain_status(id).await?.stale, 2);
            assert!(
                registry
                    .reconcile_stopped_workers(
                        row.revision(),
                        Reconciliation {
                            operator: 0,
                            ..review
                        }
                    )
                    .await
                    .is_err()
            );
            assert_eq!(
                registry
                    .reconcile_stopped_workers(row.revision(), review)
                    .await?,
                2
            );
            assert!(
                registry
                    .reconcile_stopped_workers(row.revision(), review)
                    .await
                    .is_err()
            );
            assert_eq!(registry.drain_status(id).await?.stale, 0);
            if id == &one {
                let receipt: laravel::str::Uuid = "018f0000-0000-7000-8000-000000000084".parse()?;
                registry.transact(true, async |tx| {
                    tx.query(match tx.driver() {
                        Driver::Postgres => "INSERT INTO tenancy_native_receipts(operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence) VALUES($1,$2,$3,$4,$5,0,0)",
                        _ => "INSERT INTO tenancy_native_receipts(operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence) VALUES(?,?,?,?,?,0,0)",
                    }).bind(receipt.to_string()).bind(key(id)).bind(hex(&id.canonical_bytes()))
                        .bind(row.revision().number()).bind(DatabaseOperation::Seed as i64).statement().await?;
                    Ok(())
                }).await?;
                assert_eq!(
                    registry.review_sync_claim(sync_key, row.revision(), &claim, evidence)
                        .await.unwrap_err().downcast_ref::<DatabaseEventError>(),
                    Some(&DatabaseEventError::PendingReview)
                );
                assert_eq!(registry.sync_claim(sync_key, row.revision()).await?.as_ref(), Some(&claim));
                registry.review_database_event(row.revision(), receipt, ReviewedOutcome::NoEffect, evidence).await?;
            }
            let stale = RegistryRevision { revision: claim.revision(), ..row.revision().clone() };
            assert!(registry.sync_claim(sync_key, &stale).await.is_err());
            assert!(registry.review_sync_claim(sync_key, &stale, &claim, evidence).await.is_err());
            let foreign = RegistryRevision { registry_id: "foreign-store".into(), ..row.revision().clone() };
            assert!(registry.sync_claim(sync_key, &foreign).await.is_err());
            assert!(registry.review_sync_claim(sync_key, &foreign, &claim, evidence).await.is_err());
            assert_eq!(registry.sync_claim(sync_key, row.revision()).await?.as_ref(), Some(&claim));
            if id == &one {
                assert!(registry.rebind_sync(sync_key, row.revision(), |_, _| true).await.is_err());
            }
            registry.review_sync_claim(sync_key, row.revision(), &claim, evidence).await?;
            assert_eq!(registry.sync_claim(sync_key, row.revision()).await?, None);
            assert!(registry.review_sync_claim(sync_key, row.revision(), &claim, evidence).await.is_err());
            // Reviewing one destination cannot clear the other destination's claim.
            if id == &one {
                let other = registry.get(&two).await?.unwrap();
                let other_claim = registry.sync_claim(sync_key, other.revision()).await?.unwrap();
                assert_eq!(other_claim.version(), 3);
                assert!(registry.review_sync_claim(sync_key, other.revision(), &claim, evidence).await.is_err());
                assert_eq!(registry.sync_claim(sync_key, other.revision()).await?.as_ref(), Some(&other_claim));
            }
            let reviewed = registry.transact(true, async |tx| {
                tx.query(match tx.driver() {
                    Driver::Postgres => "SELECT evidence FROM tenancy_sync_failures WHERE kind=$1 AND identity=$2 AND phase='reviewed'",
                    _ => "SELECT evidence FROM tenancy_sync_failures WHERE kind=? AND identity=? AND phase='reviewed'",
                }).bind(sync_key.kind()).bind(id.canonical_bytes()).scalar::<i64>().await
            }).await?;
            assert_eq!(reviewed, Some(81));
        }
        assert!(registry.in_maintenance(&one).await?);
        let row = registry.get(&one).await?.unwrap();
        registry.set_maintenance(row.revision(), false).await?;
        let row = registry.get(&one).await?.unwrap();
        assert!(registry.rebind_sync(sync_key, row.revision(), |_, _| false).await.is_err());
        registry.rebind_sync(sync_key, row.revision(), |_, local| local == 1).await?;
        // A recovery decision did not acknowledge a write or replay application
        // code. A freshly authorized destination still needs idempotent delivery.
        let pending_sync = registry.reconcile_sync(sync_key, row.revision(), |_, _| true).await?.unwrap();
        assert_eq!((pending_sync.version, pending_sync.local_id), (3, 1));
        #[cfg(feature = "sqlite")]
        let (pending, failed) = {
            let pending = registry.allocation(&"interrupted-pool".parse()?).await?;
            assert_eq!(pending.state(), NativePendingState::Personalizing);
            let failed = registry.reconcile_pending(&pending, review).await?;
            assert_eq!(failed.state(), NativePendingState::Failed);
            assert!(registry.reconcile_pending(&pending, review).await.is_err());
            assert!(registry.get(pending.tenant_id()).await?.is_none());
            (pending, failed)
        };
        assert_eq!(std::fs::read(root.join("journal.effect"))?, b"once");
        for (name, before, decision) in [
            (
                "pending-receipt",
                DatabaseOutcome::Unconfirmed,
                ReviewedOutcome::NoEffect,
            ),
            (
                "applied",
                DatabaseOutcome::Pending,
                ReviewedOutcome::Applied,
            ),
        ] {
            let id = name.parse()?;
            let row = registry.get(&id).await?.unwrap();
            let event = registry.database_events(&id).await?.pop().unwrap();
            assert_eq!(event.outcome, before);
            assert!(registry.rotate(row.revision()).await.is_err());
            registry
                .review_database_event(row.revision(), event.operation_id, decision, 81.try_into()?)
                .await?;
            assert!(
                registry
                    .review_database_event(
                        row.revision(),
                        event.operation_id,
                        decision,
                        81.try_into()?
                    )
                    .await
                    .is_err()
            );
            assert_eq!(
                registry.database_events(&id).await?[0].review_evidence,
                Some(81)
            );
        }
        let admission = NativeAdmission::new(issuer.clone(), registry.clone())?;
        assert!(admission.observe(&two).await.is_err());
        #[cfg(feature = "sqlite")]
        {
            let directory = root.join("pool");
            let pool = NativePool::open(
                &admission,
                SqliteFiles::native(&admission, &directory, "v1", Template::default())?,
            )?;
            pool.prune(&failed).await?;
            assert_eq!(
                registry.allocation(pending.tenant_id()).await?.state(),
                NativePendingState::Cleaned
            );
            assert_eq!(directory.read_dir()?.count(), 0);
        }
        for name in ["pending-receipt", "applied"] {
            let id = name.parse()?;
            let row = registry.get(&id).await?.unwrap();
            let event = registry.database_events(&id).await?.pop().unwrap();
            let replay = registry
                .record_trusted_database_operation::<()>(
                    row.revision(),
                    event.operation_id,
                    event.operation,
                    async { panic!("review replayed an effect") },
                )
                .await;
            if name == "applied" {
                assert_eq!(replay?, Recorded::AlreadyCompleted);
            } else {
                assert_eq!(
                    replay.unwrap_err().downcast_ref::<DatabaseEventError>(),
                    Some(&DatabaseEventError::ReusedId)
                );
            }
        }
        let catalog = bind(
            &admission,
            vec![(one.clone(), "first".into(), root.join("first"))],
            false,
        )
        .await?;
        let grant = admission.authorize(admission.observe(&one).await?)?;
        Ok::<_, laravel::Error>((catalog, grant))
    })
    .await??;
    run_durable_tenant(grant, async {
        assert_eq!(
            catalog
                .current()?
                .find::<Marker>("records", 1)
                .await?
                .unwrap()
                .marker,
            "updated"
        );
        Ok(())
    })
    .await
}

#[cfg(feature = "sqlite")]
async fn provisioning(
    issuer: &Authority,
    initial: &NativeRegistry,
    protection: &NativeProtection,
    config: &ConnectionConfig,
) -> laravel::Result<()> {
    use crate::{
        database::maintenance::{Migration, TenantMigrations},
        durable::NativeAdmission,
        persistent_registry::native::NativePendingState,
    };
    let root = std::path::PathBuf::from(std::env::var_os(APPLICATION).unwrap()).join("pool");
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&root)?;
    let id: TenantId = "native-pool".parse()?;
    let spare: TenantId = "spare-pool".parse()?;
    issuer.activate(&id)?;
    let second: TenantId = "second-pool".parse()?;
    issuer.activate(&second)?;
    use crate::events::*;
    use laravel::event::Event;
    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let host = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_events({
            let observed = observed.clone();
            move |events, _| {
                macro_rules! watch {
                    ($($kind:ident),+) => {$({
                        let log = observed.clone();
                        events.listen(move |event: Event<$kind>| {
                            let log = log.clone();
                            async move {
                                log.lock().unwrap().push((stringify!($kind), event.tenant.clone()));
                            }
                        });
                    })+};
                }
                watch!(
                    CreatingPendingTenant,
                    PendingTenantCreated,
                    CreatingDatabase,
                    DatabaseCreated,
                    PullingPendingTenant,
                    PendingTenantPulled,
                    SavingTenant,
                    CreatingTenant,
                    TenantCreated,
                    TenantSaved,
                    DeletingDatabase,
                    DatabaseDeleted
                );
                let reject = Arc::new(std::sync::atomic::AtomicBool::new(true));
                events.listen(move |_: Event<CreatingTenant>| {
                    let reject = reject.clone();
                    async move {
                        if reject.swap(false, std::sync::atomic::Ordering::SeqCst) {
                            return Err(std::io::Error::other("reject first claim").into());
                        }
                        Ok::<_, laravel::Error>(())
                    }
                });
                let log = observed.clone();
                events.listen(move |_: Event<DomainCreated>| {
                    let log = log.clone();
                    async move {
                        log.lock()
                            .unwrap()
                            .push(("unexpected domain", "unexpected".parse().unwrap()));
                    }
                });
            }
        })
        .create();
    let check = |expected: &[&'static str]| {
        let actual = std::mem::take(&mut *observed.lock().unwrap());
        assert_eq!(
            actual,
            expected
                .iter()
                .map(|&name| (name, id.clone()))
                .collect::<Vec<_>>()
        );
    };
    let reopen = async || -> laravel::Result<NativeAdmission> {
        let store = StoreFormat::Admission
            .open(protection, &issuer.verifier(), config, &[])
            .await?;
        NativeAdmission::new(issuer.clone(), Arc::new(store))
    };
    let (maintenance,other)=run_central(issuer.grant_central()?,async{
        let request = "018f0000-0000-7000-8000-000000000101".parse()?;
        {
            let admission = reopen().await?;
            let signal = Arc::new(tokio::sync::Notify::new());
            let pool = NativePool::open(
                &admission,
                SqliteFiles::native(&admission, &root, "v1", Template {
                    pause: Some(signal.clone()),
                    fail: false,
                })?,
            )?;
            let ready = host.scope(async || pool.replenish(&id, request).await).await?;
            assert!(host.scope(async || pool.replenish(&id, request).await).await? == ready);
            check(&["CreatingPendingTenant", "CreatingDatabase", "DatabaseCreated", "PendingTenantCreated"]);
            assert!(admission.observe(&id).await.is_err());
            assert!(pool.catalog(&id).await.is_err());
            let idle = pool
                .replenish(&spare, "018f0000-0000-7000-8000-000000000102".parse()?)
                .await?;
            pool.prune(&idle).await?;
            assert!(pool.claim(&idle, &TenantMetadata::default()).await.is_err());
            let interrupted = pool
                .replenish(
                    &"interrupted-pool".parse()?,
                    "018f0000-0000-7000-8000-000000000103".parse()?,
                )
                .await?;
            let profile = TenantMetadata::default();
            tokio::select! {
                _ = signal.notified() => (),
                _ = pool.claim(&interrupted, &profile) => panic!("claim returned before interruption"),
            }
            let failed = NativePool::open(
                &admission,
                SqliteFiles::native(&admission, &root, "v2", Template {
                    pause: None,
                    fail: true,
                })?,
            )?;
            assert!(failed.claim(&ready, &profile).await.is_err());
            let rejected = failed.replenish(
                &"failed-pool".parse()?,
                "018f0000-0000-7000-8000-000000000106".parse()?,
            ).await?;
            assert!(failed.claim(&rejected, &profile).await.is_err());
            let row = initial.allocation(rejected.tenant_id()).await?;
            assert_eq!(row.state(), NativePendingState::Failed);
            assert!(initial.get(row.tenant_id()).await?.is_none());
            failed.prune(&row).await?;
        }
        let admission = reopen().await?;
        #[cfg(all(feature = "postgres", feature = "mysql"))]
        Box::pin(server_provisioning(issuer, &admission)).await?;
        let pool = NativePool::open(
            &admission,
            SqliteFiles::native(&admission, &root, "v1", Template::default())?,
        )?;
        let pending = initial.allocation(&"interrupted-pool".parse()?).await?;
        assert_eq!(pending.state(), NativePendingState::Personalizing);
        assert!(pool.prune(&pending).await.is_err());
        assert!(initial.get(pending.tenant_id()).await?.is_none());
        let slots = pool.ready().await?;
        assert_eq!(slots.len(), 1);
        // A definite rejection leaves the original Ready version retryable.
        // The interrupted slot above must remain quarantined throughout.
        let error = host.scope(async || pool.claim(&slots[0], &TenantMetadata::default()).await)
            .await.unwrap_err();
        assert_eq!(error.to_string(), "reject first claim");
        check(&["PullingPendingTenant", "SavingTenant", "CreatingTenant"]);
        assert!(initial.get(&id).await?.is_none());
        assert!(admission.observe(&id).await.is_err());
        assert!(pool.ready().await? == slots);
        let row = host.scope(async || pool.claim(&slots[0], &TenantMetadata::default()).await).await?;
        assert!(host.scope(async || pool.claim(&slots[0], &TenantMetadata::default()).await).await.is_err());
        check(&["PullingPendingTenant", "SavingTenant", "CreatingTenant", "TenantCreated", "TenantSaved", "PendingTenantPulled"]);
        assert!(pool.prune(&slots[0]).await.is_err());
        admission.observe(&id).await?;
        drop(pool.catalog(&id).await?);
        let maintenance = initial.set_maintenance(row.revision(), true).await?;
        let next=pool.replenish(&second,"018f0000-0000-7000-8000-000000000107".parse()?).await?;
        let other=pool.claim(&next,&TenantMetadata::default()).await?;
        let other=initial.set_maintenance(other.revision(),true).await?;
        Ok::<_,laravel::Error>((maintenance,other))
    }).await??;
    let migration = "018f0000-0000-7000-8000-000000000104".parse()?;
    let steps = || {
        TenantMigrations::from(vec![Migration {
            name: "add_label",
            up: |tx| {
                Box::pin(async move {
                    tx.query("ALTER TABLE sample ADD COLUMN label TEXT")
                        .statement()
                        .await?;
                    Ok(())
                })
            },
            down: |tx| {
                Box::pin(async move {
                    tx.query("ALTER TABLE sample DROP COLUMN label")
                        .statement()
                        .await?;
                    Ok(())
                })
            },
        }])
    };
    use crate::durable::console::{CommandOutput, Operator};
    use crate::provider::{ConfiguredTenancyProvider, Facility, Selection};
    use laravel::testing::MakesConsoleRequests;

    struct Admin;
    impl Operator for Admin {
        fn permit(&self, name: &str, args: &[String], tenant: Option<&TenantId>) -> bool {
            matches!(name, "migrate" | "up" | "down") && args.is_empty() && tenant.is_some()
        }

        fn invoke(
            &self,
            _: String,
            _: Vec<String>,
        ) -> std::pin::Pin<Box<dyn Future<Output = laravel::Result<CommandOutput>> + Send>>
        {
            panic!("unexpected command")
        }
    }
    // A console registered before the native provider can carry an independent installer.
    use crate::provider::{CentralSchema, Layout, TenancyConsoleProvider};
    struct Unexpected;
    impl CentralSchema for Unexpected {
        async fn authorize(&self) -> laravel::Result<crate::CentralGrant> {
            unreachable!()
        }
        async fn inspect(&self) -> laravel::Result<Layout> {
            unreachable!()
        }
        async fn apply(&self, _: crate::provider::Migration) -> laravel::Result<()> {
            unreachable!()
        }
    }
    let isolated =
        ConfiguredTenancyProvider::native(protection, config, &[], std::slice::from_ref(&id))
            .await?;
    let conflict = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_providers(move |providers| {
            providers.add(
                TenancyConsoleProvider::default()
                    .with_schema(Authority::new().verifier(), Unexpected),
            );
            providers.add(isolated);
        })
        .with_config(|c, _| {
            c.set(TenancyConfig::new(TenancyProfile::new::<
                FixtureModel,
                FixtureModel,
            >(
                DatabaseAdapter::Sqlite,
                TenantKeyKind::Text,
                IdGeneration::ModelAssigned,
            )));
        })
        .create();
    assert!(conflict.boot().await.is_err());
    let directory = root.to_owned();
    let other_op = "018f0000-0000-7000-8000-000000000108".parse()?;
    let provider =
        ConfiguredTenancyProvider::native(protection, config, &[], &[id.clone(), second.clone()])
            .await?
            .native_fleet(
                "published",
                Arc::new(Admin),
                vec![
                    (maintenance.revision().clone(), migration),
                    (other.revision().clone(), other_op),
                ],
                steps(),
                move |admission, _| {
                    SqliteFiles::native(admission, &directory, "v1", Template::default())
                },
            );
    let mut settings = TenancyConfig::new(TenancyProfile::new::<FixtureModel, FixtureModel>(
        DatabaseAdapter::Sqlite,
        TenantKeyKind::Text,
        IdGeneration::ModelAssigned,
    ));
    settings
        .extensions
        .push(Selection::new(Facility::Fleet, "published"));
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_config(move |c, _| {
            c.set(settings);
        })
        .create();
    app.command("tenancy:migrate --tenant native-pool --tenant unknown")
        .await
        .assert_failed();
    app.command("tenancy:migrate --all")
        .await
        .assert_successful();
    app.command("tenancy:migrate --tenant native-pool")
        .await
        .assert_successful();
    app.command("tenancy:fleet up --tenant second-pool")
        .await
        .assert_successful();
    app.command("tenancy:migrate --all").await.assert_failed();
    run_central(issuer.grant_central()?, async {
        let admission = reopen().await?;
        let pool = NativePool::open(
            &admission,
            SqliteFiles::native(&admission, &root, "v1", Template::default())?,
        )?;
        assert_eq!(
            pool.migrate(maintenance.revision(), migration, &steps())
                .await?,
            Recorded::AlreadyCompleted
        );
        assert!(!initial.in_maintenance(&second).await?);
        assert!(
            initial
                .database_events(&second)
                .await?
                .iter()
                .any(|event| event.outcome == DatabaseOutcome::Succeeded)
        );
        let other = initial.get(&second).await?.unwrap();
        let retired = initial.retire(other.revision()).await?;
        pool.delete_retired(
            retired.revision(),
            "018f0000-0000-7000-8000-000000000109".parse()?,
        )
        .await?;
        let active = initial
            .set_maintenance(maintenance.revision(), false)
            .await?;
        let deletion = "018f0000-0000-7000-8000-000000000105".parse()?;
        assert!(
            pool.delete_retired(active.revision(), deletion)
                .await
                .is_err()
        );
        let retired = initial.retire(active.revision()).await?;
        assert_eq!(
            host.scope(async || pool.delete_retired(retired.revision(), deletion).await)
                .await?,
            Recorded::Completed(())
        );
        assert_eq!(
            host.scope(async || pool.delete_retired(retired.revision(), deletion).await)
                .await?,
            Recorded::AlreadyCompleted
        );
        check(&["DeletingDatabase", "DatabaseDeleted"]);
        // A distinct authorized request can find the allocation already gone.
        // Settle and replay its receipt without a second deletion notification.
        let absent = "018f0000-0000-7000-8000-000000000110".parse()?;
        for expected in [Recorded::Completed(()), Recorded::AlreadyCompleted] {
            assert_eq!(
                host.scope(async || pool.delete_retired(retired.revision(), absent).await)
                    .await?,
                expected
            );
        }
        check(&["DeletingDatabase"]);
        assert!(
            initial
                .database_events(&id)
                .await?
                .iter()
                .any(|event| event.operation_id == absent
                    && event.outcome == DatabaseOutcome::Succeeded)
        );
        assert_eq!(root.read_dir()?.count(), 1);
        assert!(
            !reopen()
                .await?
                .registry()
                .get(&id)
                .await?
                .unwrap()
                .is_active()
        );
        Ok::<_, laravel::Error>(())
    })
    .await?
}

#[cfg(any(not(feature = "sqlite"), all(feature = "postgres", feature = "mysql")))]
async fn server_provisioning(
    issuer: &Authority,
    admission: &crate::durable::NativeAdmission,
) -> laravel::Result<()> {
    #[cfg(feature = "postgres")]
    use crate::database::NativePostgresProvisioner;
    #[cfg(feature = "mysql")]
    use crate::database::{MySqlFlavor, NativeMySqlProvisioner};
    use crate::database::{
        NativeServer, ServerAllocation,
        maintenance::{Migration, TenantMigrations},
    };
    use crate::persistent_registry::fleet::NativePool;
    #[cfg(feature = "mysql")]
    use laravel::config::database::MySqlOptions;
    #[cfg(feature = "postgres")]
    use laravel::config::database::PostgresOptions;
    use laravel::config::database::SslMode;
    let engine = std::env::var("TENANCY_TEST_TENANT_DRIVER").unwrap_or_else(|_| "sqlite".into());
    if engine == "sqlite" {
        return Ok(());
    }
    let id: TenantId = "server-pool".parse()?;
    issuer.activate(&id)?;
    let allocation = ServerAllocation {
        tenant: id.clone(),
        database_component: "slot".into(),
        runtime_role: "pool_runtime".into(),
        allocation_id: "018f0000-0000-7000-8000-000000000110".parse()?,
    };
    let password = std::env::var("TENANCY_PROVISION_TEST_PASSWORD")?;
    let backend = match engine.as_str() {
        #[cfg(feature = "postgres")]
        "postgres" => NativeServer::Postgres(NativePostgresProvisioner::native(
            admission,
            PostgresOptions::new()
                .host("127.0.0.1")
                .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
                .ssl_mode(SslMode::Disable)
                .database("postgres")
                .username("postgres")
                .password(password),
            "pool_",
            "",
            allocation,
        )?),
        #[cfg(feature = "mysql")]
        "mysql" | "mariadb" => {
            let (flavor, port) = if engine == "mysql" {
                (MySqlFlavor::MySql, "TENANCY_TENANT_MYSQL_PORT")
            } else {
                (MySqlFlavor::MariaDb, "TENANCY_TENANT_MARIA_PORT")
            };
            NativeServer::MySql(NativeMySqlProvisioner::native(
                admission,
                flavor,
                MySqlOptions::new()
                    .host("127.0.0.1")
                    .port(std::env::var(port)?.parse()?)
                    .ssl_mode(SslMode::Disable)
                    .database("mysql")
                    .username("root")
                    .password(password),
                "pool_",
                "",
                allocation,
            )?)
        }
        _ => return Err(RegistryError::InvalidStore.into()),
    };
    let pool = NativePool::open(admission, backend)?;
    use crate::events::{
        DatabaseDeleted, DatabaseMigrated, MigratingDatabase, SavingTenant, TenantCreated,
    };
    use laravel::event::Event;
    let deleted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reject_tenant = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let reject_migration = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let completions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let host = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_events({
            let deleted = deleted.clone();
            let completions = completions.clone();
            move |events, _| {
                events.listen(move |_: Event<SavingTenant>| {
                    let reject = reject_tenant.clone();
                    async move {
                        if reject.swap(false, std::sync::atomic::Ordering::SeqCst) {
                            return Err(std::io::Error::other("reject server claim").into());
                        }
                        Ok::<_, laravel::Error>(())
                    }
                });
                events.listen(move |_: Event<MigratingDatabase>| {
                    let reject = reject_migration.clone();
                    async move {
                        if reject.swap(false, std::sync::atomic::Ordering::SeqCst) {
                            return Err(std::io::Error::other("reject claim migration").into());
                        }
                        Ok::<_, laravel::Error>(())
                    }
                });
                let created = completions.clone();
                let migrated = completions.clone();
                events.listen(move |_: Event<TenantCreated>| {
                    let log = created.clone();
                    async move {
                        log.lock().unwrap().push("published");
                    }
                });
                events.listen(move |_: Event<DatabaseMigrated>| {
                    let log = migrated.clone();
                    async move {
                        log.lock().unwrap().push("migrated");
                    }
                });
                events.listen(move |event: Event<DatabaseDeleted>| {
                    let deleted = deleted.clone();
                    async move {
                        deleted.lock().unwrap().push(event.tenant.clone());
                    }
                });
            }
        })
        .create();
    let slot = pool
        .replenish(&id, "018f0000-0000-7000-8000-000000000111".parse()?)
        .await?;
    assert!(admission.observe(&id).await.is_err());
    let steps = TenantMigrations::from(vec![Migration {
        name: "create_sample",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE sample (id INTEGER PRIMARY KEY)")
                    .statement()
                    .await?;
                Ok(())
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE sample").statement().await?;
                Ok(())
            })
        },
    }]);
    let row = host
        .scope(async || {
            for message in ["reject server claim", "reject claim migration"] {
                let rejection = pool
                    .claim_migrated(&slot, &TenantMetadata::default(), &steps)
                    .await
                    .unwrap_err();
                assert_eq!(rejection.to_string(), message);
                assert!(pool.ready().await? == [slot.clone()]);
                assert!(admission.observe(&id).await.is_err());
                assert!(completions.lock().unwrap().is_empty());
            }
            pool.claim_migrated(&slot, &TenantMetadata::default(), &steps)
                .await
        })
        .await?;
    assert_eq!(*completions.lock().unwrap(), ["published", "migrated"]);
    admission.observe(&id).await?;
    let op = "018f0000-0000-7000-8000-000000000112".parse()?;
    assert!(
        matches!(pool.migrate(row.revision(),op,&steps).await?,Recorded::Completed(report) if report.changes.is_empty())
    );
    assert_eq!(
        pool.migrate(row.revision(), op, &steps).await?,
        Recorded::AlreadyCompleted
    );
    let retired = admission.registry().retire(row.revision()).await?;
    let delete = "018f0000-0000-7000-8000-000000000113".parse()?;
    for expected in [Recorded::Completed(()), Recorded::AlreadyCompleted] {
        assert_eq!(
            host.scope(async || pool.delete_retired(retired.revision(), delete).await)
                .await?,
            expected
        );
    }
    assert_eq!(*deleted.lock().unwrap(), [id]);
    Ok(())
}

async fn exercise_admission(
    protection: NativeProtection,
    slot: std::path::PathBuf,
    issuer: Authority,
    registry: NativeRegistry,
    config: &ConnectionConfig,
    quarantined: &TenantId,
) -> laravel::Result<()> {
    #[cfg(feature = "sqlite")]
    use crate::database::TenantDatabases;
    use crate::durable::{NativeAdmission, run_durable_tenant};
    use std::sync::Arc;
    let root = std::path::PathBuf::from(std::env::var_os(APPLICATION).unwrap());
    let root = root.as_path();
    let one = TenantId::from_key("77")?;
    let two = TenantId::from_key(&77_i64)?;
    let mut files = Vec::new();
    for (id, name) in [(&one, "first"), (&two, "second")] {
        issuer.activate(id)?;
        let path = root.join(name);
        #[cfg(feature = "sqlite")]
        if matches!(
            target(name, &path)?.source,
            laravel::config::database::Source::Sqlite(_)
        ) {
            let db = laravel::db::DatabaseManager::new(&Database::default(), root).connect(
                ConnectionConfig::sqlite(
                    SqliteOptions::new().filename(&path).create_if_missing(true),
                ),
            )?;
            db.query("CREATE TABLE records(id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
                .statement()
                .await?;
            db.query("INSERT INTO records VALUES(1, ?)")
                .bind(name)
                .statement()
                .await?;
            db.close().await;
        }
        files.push((id.clone(), name.to_owned(), path));
    }
    let registry = Arc::new(registry);
    assert!(NativeAdmission::new(issuer.clone(), registry.clone()).is_err());
    let (admission, catalog, peer, ticket) = run_central(issuer.grant_central()?, async {
        assert!(NativeAdmission::new(Authority::new(), registry.clone()).is_err());
        let admission = NativeAdmission::new(issuer.clone(), registry.clone())?;
        let first = registry.create(&one, &TenantMetadata::default()).await?;
        let first = registry
            .replace_domains(first.revision(), &["school.test"])
            .await?;
        let key = laravel::crypt::Encrypter::new([51; 32], laravel::crypt::Cipher::Aes256Gcm)?;
        let signed = registry
            .temporary_url(
                first.revision(),
                "/records",
                &key,
                std::time::Duration::from_secs(60),
            )
            .await?;
        registry
            .verify_url(first.revision(), "/records", &key, &signed)
            .await?;
        assert!(
            registry
                .verify_url(
                    first.revision(),
                    "/records",
                    &key,
                    &signed.replace("school.test", "other.test")
                )
                .await
                .is_err()
        );
        let second = registry.create(&two, &TenantMetadata::default()).await?;
        // Leave genuine queued-delivery claims unresolved until this process
        // exits, then exercise offline recovery in the parent process.
        use crate::persistent_registry::sync::{Change, GlobalId, Mutation, Projections, Schema};
        let sync_key = GlobalId::new("recovery_profile", 42)?;
        let schema = Schema {
            create: &["name"],
            update: &["name"],
        };
        let changes = [
            Change::Create([("name".into(), "fixture".into())].into()),
            Change::Attach(first.revision(), 1),
            Change::Attach(second.revision(), 1),
        ];
        for (expected, change) in changes.into_iter().enumerate() {
            registry
                .propagate(
                    &schema,
                    Mutation {
                        key: sync_key,
                        expected: expected as i64,
                        source: None,
                        change,
                    },
                    |_| true,
                )
                .await?;
        }
        let projections = Projections::Native(&registry);
        for target in [first.revision(), second.revision()] {
            assert_eq!(
                projections
                    .claim_sync(sync_key, target, 3)
                    .await?
                    .unwrap()
                    .version,
                3
            );
            let claim = registry.sync_claim(sync_key, target).await?.unwrap();
            assert!(registry.pending_sync(sync_key, target, 3).await.is_err());
            assert_eq!(
                registry
                    .review_sync_claim(sync_key, target, &claim, 81.try_into()?)
                    .await
                    .unwrap_err()
                    .downcast_ref::<RegistryError>(),
                Some(&RegistryError::DrainPending)
            );
        }
        let peer = Arc::new(
            StoreFormat::Admission
                .open(&protection, &issuer.verifier(), config, &[])
                .await?,
        );
        let independent = NativeAdmission::new(issuer.clone(), peer.clone())?;
        assert!(
            bind(
                &admission,
                vec![
                    files[0].clone(),
                    (two.clone(), files[0].1.clone(), files[0].2.clone())
                ],
                false
            )
            .await
            .is_err()
        );
        #[cfg(any(feature = "postgres", feature = "mysql"))]
        if registry.driver() != Driver::Sqlite {
            assert!(registry.require_separate_server(config).is_err());
            assert!(
                registry
                    .require_separate_server(&fixture::writer(config)?.unwrap())
                    .is_err()
            );
        }
        assert!(
            independent
                .authorize(admission.observe(&one).await?)
                .is_err()
        );
        #[cfg(feature = "sqlite")]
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
        let catalog = bind(&admission, files.clone(), false).await?;
        Ok::<_, laravel::Error>((
            admission,
            catalog,
            peer,
            (first.revision().clone(), key, signed),
        ))
    })
    .await??;
    let (revision, key, signed) = ticket;
    let sync_key = crate::persistent_registry::sync::GlobalId::new("recovery_profile", 42)?;
    assert!(registry.sync_claim(sync_key, &revision).await.is_err());
    let foreign = Authority::new();
    assert!(
        run_central(
            foreign.grant_central()?,
            registry.sync_claim(sync_key, &revision)
        )
        .await?
        .is_err()
    );
    #[cfg(not(feature = "sqlite"))]
    admission
        .central(Box::pin(server_provisioning(&issuer, &admission)))
        .await?;
    let stale_job: TenantId = "stale-job".parse()?;
    #[cfg(not(feature = "sqlite"))]
    issuer.activate(&stale_job)?;
    let stale_row = run_central(
        issuer.grant_central()?,
        registry.create(&stale_job, &TenantMetadata::default()),
    )
    .await??;
    Box::pin(runtime(
        #[cfg(feature = "sqlite")]
        &protection,
        #[cfg(not(feature = "sqlite"))]
        &admission,
        config,
        &revision,
        stale_row.revision(),
        async {
            run_central(
                issuer.grant_central()?,
                registry.rotate(stale_row.revision()),
            )
            .await??;
            Ok(())
        },
    ))
    .await?;
    Box::pin(sync_lifecycle(&registry, &issuer, &revision)).await?;
    let grant = async |id: &TenantId| {
        run_central(issuer.grant_central()?, async {
            Ok::<_, laravel::Error>(admission.authorize(admission.observe(id).await?)?)
        })
        .await?
    };
    #[cfg(feature = "postgres")]
    if std::env::var("TENANCY_TEST_TENANT_DRIVER").as_deref() == Ok("postgres") {
        shared_postgres(&issuer, &admission, &one, &two).await?;
    }
    let (stores, monitor) = run_central(issuer.grant_central()?, async {
        #[cfg(feature = "sqlite")]
        let stores = {
            use std::os::unix::fs::OpenOptionsExt;
            let file = root.join("cache");
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&file)?;
            vec![admission.sqlite_store("cache", &file, None).await?]
        };
        #[cfg(not(feature = "sqlite"))]
        let stores = vec![crate::resources::Store::bound_memory(
            admission.runtime().registry().clone(),
            "cache",
        )?];
        #[cfg(feature = "redis")]
        let stores = if std::env::var_os("TENANCY_TEST_TENANT_DRIVER").is_some() {
            use laravel::config::redis::{ConnectionConfig as Endpoint, Redis};
            let mut stores = stores;
            let mut config = Redis::default();
            config.add_connection("cache", Endpoint::new(std::env::var("TENANCY_REDIS_URL")?));
            let manager = laravel::redis::RedisManager::new(&config);
            stores.push(admission.redis_store(&manager, "cache")?);
            stores
        } else {
            stores
        };
        Ok::<_, laravel::Error>((stores, admission.monitor()?))
    })
    .await??;
    // One Laravel unit of work, one retained adapter, sequential authorized
    // tenant executions. Reads of both values and misses must go to the store.
    let cache = stores[0].tenant_cache();
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .create();
    app.scope(async || {
        let ttl = std::time::Duration::from_secs(60);
        assert!(laravel::cache::store("tenant").is_err());
        for id in [&one, &two, &one] {
            run_durable_tenant(grant(id).await?, async {
                if id == &two {
                    assert_eq!(cache.get::<String>("shared:key").await?, None);
                    assert_eq!(
                        cache.get_many::<String>(&["shared:key", "missing"]).await?,
                        [None, None]
                    );
                    cache.put("missing", "only second", ttl).await?;
                }
                if id == &one {
                    assert_eq!(cache.get::<String>("missing").await?, None);
                    cache.put("shared:key", "first", ttl).await?;
                    assert_eq!(
                        cache.get::<String>("shared:key").await?.as_deref(),
                        Some("first")
                    );
                }
                Ok(())
            })
            .await?;
            assert!(cache.get::<String>("shared:key").await.is_err());
            assert!(
                cache
                    .get_many::<String>(&["shared:key", "missing"])
                    .await
                    .is_err()
            );
            run_central(issuer.grant_central()?, async {
                assert!(cache.get::<String>("shared:key").await.is_err());
                assert!(cache.has("missing").await.is_err());
            })
            .await?;
        }
        Ok::<_, laravel::Error>(())
    })
    .await?;
    #[cfg(not(feature = "sqlite"))]
    Box::pin(server::http(&admission, &stores[0], &one)).await?;
    {
        use crate::resources::{Identity, Membership, Sessions};
        use laravel::{
            axum::{body::Body, http},
            crypt::{Cipher, Encrypter},
            http::Request,
        };
        struct Member;
        impl Membership for Member {
            async fn allows(
                &self,
                _: &Request,
                tenant: &TenantId,
                identity: &Identity,
            ) -> laravel::Result<bool> {
                Ok(crate::current_tenant()? == *tenant
                    && matches!(identity, Identity::Local { user: 7 }))
            }
        }
        let sessions = run_central(issuer.grant_central()?, async {
            Sessions::new(
                stores[0].clone(),
                Encrypter::new([21; 32], Cipher::Aes256Gcm)?,
                "__Host-school",
                "web",
                None,
                std::time::Duration::from_secs(300),
            )
        })
        .await??;
        let cookie = run_durable_tenant(
            grant(&one).await?,
            sessions.issue(Identity::Local { user: 7 }),
        )
        .await?;
        let request = || Request::from_http(http::Request::new(Body::empty()));
        run_durable_tenant(grant(&two).await?, async {
            assert!(
                sessions
                    .authenticate(&cookie, &request(), &Member)
                    .await
                    .is_err()
            );
            Ok(())
        })
        .await?;
        run_durable_tenant(grant(&one).await?, async {
            let (_, rotated) = sessions.authenticate(&cookie, &request(), &Member).await?;
            assert!(
                sessions
                    .authenticate(&cookie, &request(), &Member)
                    .await
                    .is_err()
            );
            sessions.end(&rotated).await?;
            assert!(
                sessions
                    .authenticate(&rotated, &request(), &Member)
                    .await
                    .is_err()
            );
            Ok(())
        })
        .await?;
    }
    for (id, first_visit) in [(&one, true), (&two, true), (&one, false)] {
        assert!(stores[0].tenant_cache().flush().await.is_err());
        run_durable_tenant(grant(id).await?, async {
            assert!(registry.sync_claim(sync_key, &revision).await.is_err());
            let manifest =
                serde_json::json!({"app":{"file":"assets/app-12345678.js","isEntry":true}});
            assert!(peer.current_url("/records").await.is_err());
            if id == &one {
                assert_eq!(
                    registry.current_vite_asset(&manifest, "app").await?,
                    "https://school.test/build/assets/app-12345678.js"
                );
                assert!(registry.current_url("//other.test").await.is_err());
            } else {
                assert!(registry.current_vite_asset(&manifest, "app").await.is_err());
            }
            for store in &stores {
                let native = store.tenant_cache();
                let ttl = std::time::Duration::from_secs(300);
                assert_eq!(native.add("key:1", 1, ttl).await?, first_visit);
                assert_eq!(
                    native.increment("key:1", 1).await?,
                    Some(if first_visit { 2 } else { 3 })
                );
                assert!(!native.compare_and_swap("key:1", Some(&1), 0, ttl).await?);
                assert!(native.acquire_lock("lock", "owner", ttl).await?);
                if id == &two {
                    native.flush().await?;
                    assert!(native.get::<i64>("key:1").await?.is_none());
                }
                assert!(!native.release_lock("lock", "wrong").await?);
                assert!(native.refresh_lock("lock", "owner", ttl).await?);
                assert!(native.release_lock("lock", "owner").await?);
                let cache = store.cache();
                assert_eq!(
                    cache.get("same").await?.as_deref(),
                    (!first_visit).then_some(id.as_str())
                );
                cache
                    .put(
                        "same",
                        id.as_str(),
                        None,
                        std::time::Duration::from_secs(300),
                    )
                    .await?;
            }
            assert_eq!(
                monitor.tenant_events().await?.len(),
                usize::from(!first_visit)
            );
            monitor
                .record_tenant(crate::resources::monitoring::EventKind::Trace {
                    outcome: crate::resources::Outcome::Success,
                    elapsed_ms: 1,
                })
                .await
        })
        .await?;
    }
    let denied: laravel::Result<()> = run_durable_tenant(grant(quarantined).await?, async {
        panic!("quarantined handler polled")
    })
    .await;
    assert!(denied.is_err());
    let escaped = run_durable_tenant(grant(&one).await?, async { catalog.current() }).await?;
    run_durable_tenant(grant(&one).await?, async {
        assert!(escaped.find::<Marker>("records", 1).await.is_err());
        Ok(())
    })
    .await?;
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
        db.visit::<Marker, _, _>("records", |row| async move {
            assert_eq!(row.marker, "first");
            Ok(())
        })
        .await?;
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
    admission
        .central(async {
            let owner = rotated.revision();
            let fresh = registry
                .temporary_url(owner, "/records", &key, std::time::Duration::from_secs(60))
                .await?;
            registry.verify_url(owner, "/records", &key, &fresh).await?;
            let error = registry
                .verify_url(owner, "/records", &key, &signed)
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<crate::ScopeError>(),
                Some(&crate::ScopeError::Conflict)
            );
            Ok(())
        })
        .await?;
    assert!(retained.find::<Marker>("records", 1).await.is_err());
    let denied: laravel::Result<()> =
        run_durable_tenant(stale, async { panic!("stale handler polled") }).await;
    assert!(denied.is_err());
    let paused = run_central(
        issuer.grant_central()?,
        peer.set_maintenance(rotated.revision(), true),
    )
    .await??;
    let blocked: laravel::Result<()> = run_durable_tenant(grant(&one).await?, async {
        panic!("maintenance handler polled")
    })
    .await;
    assert_eq!(
        blocked.unwrap_err().downcast_ref::<RegistryError>(),
        Some(&RegistryError::Maintenance)
    );
    let rotated = run_central(
        issuer.grant_central()?,
        peer.set_maintenance(paused.revision(), false),
    )
    .await??;
    let fresh = run_central(
        issuer.grant_central()?,
        bind(&admission, files.clone(), true),
    )
    .await??;
    run_durable_tenant(grant(&one).await?, async {
        assert!(catalog.current().is_err());
        assert!(stores[0].cache().get("same").await?.is_none());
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
    assert_eq!(crate::current_tenant(), Err(crate::ScopeError::Missing));
    run_central(issuer.grant_central()?, async {
        peer.set_maintenance(rotated.revision(), true).await?;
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
    let path = root.join("second");
    use std::io::{BufRead, Write};
    use std::process::Stdio;
    let mut worker = child(config)?
        .arg("--nocapture")
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .env(WORKER_FILE, &path)
        .env("TENANCY_TEST_JOURNAL", slot)
        .spawn()?;
    let mut output = std::io::BufReader::new(worker.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(
            output.read_line(&mut line)?,
            0,
            "worker exited before opening transaction"
        );
        if line.ends_with("transaction open\n") {
            break;
        }
    }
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
    worker.stdin.take().unwrap().write_all(b"exit\n")?;
    assert_eq!(worker.wait()?.code(), Some(73));
    let inspect = laravel::db::DatabaseManager::new(&Database::default(), root)
        .connect(target("second", &path)?)?;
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
        let reopened = StoreFormat::Admission
            .open(&protection, &issuer.verifier(), config, &[])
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
    run_central(issuer.grant_central()?, async {
        let current = peer.get(&two).await?.unwrap();
        let retired = peer.retire(current.revision()).await?;
        assert_eq!(
            peer.reconcile_stopped_workers(
                retired.revision(),
                crate::persistent_registry::Reconciliation {
                    operator: 1,
                    evidence: 1
                }
            )
            .await
            .unwrap_err()
            .downcast_ref::<RegistryError>(),
            Some(&RegistryError::DrainPending)
        );
        assert!(admission.observe(&two).await.is_err());
        assert!(bind(&admission, files, false).await.is_err());
        assert_eq!(peer.drain_status(&two).await?.stale, 2);
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[derive(FromRow)]
struct Marker {
    marker: String,
}

#[cfg(feature = "postgres")]
async fn shared_postgres(
    issuer: &Authority,
    admission: &crate::durable::NativeAdmission,
    one: &TenantId,
    two: &TenantId,
) -> laravel::Result<()> {
    use crate::database::{SharedPostgresDatabases, SharedSchema, SharedTable, TenantDatabases};
    use laravel::config::database::{PostgresOptions, SslMode};
    let options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
        .ssl_mode(SslMode::Disable);
    let tenants = [(one, "a", "A"), (two, "b", "B")];
    let (rows, schemas) = run_central(issuer.grant_central()?, async {
        let manifest = SharedSchema::new([SharedTable::direct("shared_records", "tenant_role")])?;
        let shared = options.clone().database("tenancy_shared");
        let admin = laravel::db::DatabaseManager::new(&Database::default(), ".").connect(
            ConnectionConfig::postgres(
                shared
                    .clone()
                    .username("postgres")
                    .password(std::env::var("TENANCY_PROVISION_TEST_PASSWORD")?),
            ),
        )?;
        for sql in manifest.policy_statements() {
            admin
                .query(laravel::db::AssertSqlSafe(sql))
                .statement()
                .await?;
        }
        admin.close().await;
        let rows = SharedPostgresDatabases::native(
            admission,
            tenants.map(|(id, key, _)| {
                (
                    id.clone(),
                    key.to_owned(),
                    shared
                        .clone()
                        .username(format!("shared_{key}_user"))
                        .password(format!("shared-fixture-{key}")),
                )
            }),
            manifest,
        )
        .await?;
        let schemas = TenantDatabases::postgres_schema_native(
            admission,
            tenants.map(|(id, key, _)| {
                (
                    id.clone(),
                    key.to_owned(),
                    options
                        .clone()
                        .database("tenancy_schemas")
                        .username(format!("schema_{key}_user"))
                        .password(format!("fixture-schema-{key}")),
                    format!("tenant_{key}"),
                )
            }),
        )
        .await?;
        Ok::<_, laravel::Error>((rows, schemas))
    })
    .await??;
    for (id, key, marker) in tenants {
        let grant = run_central(issuer.grant_central()?, async {
            Ok::<_, laravel::Error>(admission.authorize(admission.observe(id).await?)?)
        })
        .await??;
        crate::durable::run_durable_tenant(grant, async {
            let other = if key == "a" { "b" } else { "a" };
            assert!(rows.connection(other).is_err());
            assert!(schemas.connection(other).is_err());
            let row = rows.current()?;
            let schema = schemas.current()?;
            assert_eq!(
                row.find::<Marker>("shared_records", 1)
                    .await?
                    .unwrap()
                    .marker,
                marker
            );
            assert_eq!(
                schema.find::<Marker>("records", 1).await?.unwrap().marker,
                format!("schema-{marker}")
            );
            assert_eq!(
                schema
                    .update_text("records", 1, "marker", &format!("schema-{marker}"))
                    .await?,
                1
            );
            assert_eq!(
                row.update_text("shared_records", 1, "marker", marker)
                    .await?,
                1
            );
            Ok::<_, laravel::Error>(())
        })
        .await?;
        // A rejected SQL statement deliberately retains an operation lease.
        // Probe the PostgreSQL role directly, outside the managed transaction.
        let probe = laravel::db::DatabaseManager::new(&Database::default(), ".").connect(
            ConnectionConfig::postgres(
                options
                    .clone()
                    .database("tenancy_schemas")
                    .username(format!("schema_{key}_user"))
                    .password(format!("fixture-schema-{key}")),
            ),
        )?;
        let denied = if key == "a" {
            "SELECT marker FROM tenant_b.records"
        } else {
            "SELECT marker FROM tenant_a.records"
        };
        assert!(probe.query(denied).scalar::<String>().await.is_err());
        probe.close().await;
        assert!(
            run_central(
                issuer.grant_central()?,
                admission.registry().drain_status(id)
            )
            .await??
            .is_drained()
        );
    }
    Ok(())
}

type Binding = (TenantId, String, std::path::PathBuf);

fn target(name: &str, path: &std::path::Path) -> laravel::Result<ConnectionConfig> {
    #[cfg(not(feature = "sqlite"))]
    let _ = path;
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    use laravel::config::database::SslMode;
    let driver = std::env::var("TENANCY_TEST_TENANT_DRIVER").unwrap_or_else(|_| "sqlite".into());
    Ok(match driver.as_str() {
        #[cfg(feature = "sqlite")]
        "sqlite" => ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
        #[cfg(feature = "postgres")]
        "postgres" => ConnectionConfig::postgres(
            laravel::config::database::PostgresOptions::new()
                .host("127.0.0.1")
                .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
                .ssl_mode(SslMode::Disable)
                .database(format!("lab_{name}"))
                .username(format!("runtime_{name}"))
                .password(std::env::var("TENANCY_TENANT_TEST_PASSWORD")?),
        ),
        #[cfg(feature = "mysql")]
        "mysql" | "mariadb" => {
            let maria = driver == "mariadb";
            let port = if maria {
                "TENANCY_TENANT_MARIA_PORT"
            } else {
                "TENANCY_TENANT_MYSQL_PORT"
            };
            let options = laravel::config::database::MySqlOptions::new()
                .host("127.0.0.1")
                .port(std::env::var(port)?.parse()?)
                .ssl_mode(SslMode::Disable)
                .database(format!("lab_{name}"))
                .username(format!("runtime_{name}"))
                .password(std::env::var("TENANCY_TENANT_TEST_PASSWORD")?);
            if maria {
                ConnectionConfig::mariadb(options)
            } else {
                ConnectionConfig::mysql(options)
            }
        }
        _ => panic!("unsupported tenant driver for {name}"),
    })
}

async fn bind(
    admission: &crate::durable::NativeAdmission,
    bindings: Vec<Binding>,
    read_only: bool,
) -> laravel::Result<crate::database::TenantDatabases> {
    use crate::database::TenantDatabases;
    #[cfg(not(feature = "sqlite"))]
    let _ = read_only;
    use laravel::config::database::Source;
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    let limits = crate::database::ServerPoolLimits::new(
        1.try_into()?,
        2.try_into()?,
        std::time::Duration::from_secs(5),
        std::time::Duration::from_secs(30),
    )?;
    let targets = bindings
        .iter()
        .map(|(id, name, path)| {
            Ok::<_, laravel::Error>((id.clone(), name.clone(), target(name, path)?.source))
        })
        .collect::<Result<Vec<_>, _>>()?;
    match &targets[0].2 {
        #[cfg(feature = "sqlite")]
        Source::Sqlite(_) if read_only => TenantDatabases::sqlite_native(admission, bindings).await,
        #[cfg(feature = "sqlite")]
        Source::Sqlite(_) => TenantDatabases::sqlite_native_writable(admission, bindings).await,
        #[cfg(feature = "postgres")]
        Source::Postgres(_) => {
            let rows = targets.into_iter().map(|(id, name, source)| {
                let Source::Postgres(o) = source else {
                    unreachable!()
                };
                (id, name, o)
            });
            TenantDatabases::dedicated_postgres(
                crate::durable::RegistryHandle::Native(admission.registry().clone()),
                rows,
                Some(limits),
                None,
            )
            .await
        }
        #[cfg(feature = "mysql")]
        family @ (Source::MySql(_) | Source::MariaDb(_)) => {
            use crate::database::MySqlFlavor;
            let flavor = if matches!(family, Source::MySql(_)) {
                MySqlFlavor::MySql
            } else {
                MySqlFlavor::MariaDb
            };
            let rows = targets.into_iter().map(|(id, name, source)| {
                let (Source::MySql(o) | Source::MariaDb(o)) = source else {
                    unreachable!()
                };
                (id, name, o)
            });
            TenantDatabases::open_mysql(
                crate::durable::RegistryHandle::Native(admission.registry().clone()),
                flavor,
                rows,
                None,
                limits,
            )
            .await
        }
        _ => unreachable!(),
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn native_sqlite_admission() -> laravel::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if std::env::var_os(APPLICATION).is_some() {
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

async fn sync_lifecycle(
    registry: &NativeRegistry,
    issuer: &Authority,
    owner: &RegistryRevision,
) -> laravel::Result<()> {
    use crate::events::{
        CentralResourceAttachedToTenant, CentralResourceDetachedFromTenant, SyncMasterDeleted,
        SyncMasterRestored, SyncedResourceDeleted,
    };
    use crate::persistent_registry::sync::{Change, GlobalId, Mutation, Schema};
    use laravel::{Application, config::Env, event};

    // Continue the mapping created and acknowledged by the native runtime worker.
    let key = GlobalId::new("profile", 42)?;
    let schema = Schema {
        create: &["name"],
        update: &["name"],
    };
    let app = Application::configure()
        .replace_env(Env::default())
        .create();
    app.scope(async || {
        let events = event::fake();
        run_central(issuer.grant_central()?, async {
            for (expected, change, state, acknowledge) in [
                (2, Change::Detach(owner), "detached", true),
                (3, Change::Attach(owner, 7), "active", true),
                (4, Change::Delete, "deleted", true),
                (5, Change::Restore, "active", true),
                (6, Change::Delete, "deleted", false),
                (7, Change::ForceDelete, "purged", true),
            ] {
                let version = registry
                    .propagate(
                        &schema,
                        Mutation {
                            key,
                            expected,
                            source: None,
                            change,
                        },
                        |_| true,
                    )
                    .await?;
                assert_eq!(version, expected + 1);
                let delivery = registry.pending_sync(key, owner, version).await?.unwrap();
                assert_eq!(delivery.state, state);
                if acknowledge {
                    registry.acknowledge_sync(key, owner, version).await?;
                    assert!(
                        registry
                            .acknowledge_sync(key, owner, version)
                            .await
                            .is_err()
                    );
                }
            }
            Ok::<_, laravel::Error>(())
        })
        .await??;

        let resource = |kind, global_id| (kind, global_id) == (key.kind(), key.value());
        events
            .assert_dispatched_times::<CentralResourceDetachedFromTenant>(1)
            .assert_dispatched_where::<CentralResourceDetachedFromTenant>(|event| {
                resource(event.kind, event.global_id)
                    && event.version == 3
                    && &event.tenant == owner.tenant_id()
                    && event.revision == owner.number()
            });
        events
            .assert_dispatched_times::<CentralResourceAttachedToTenant>(1)
            .assert_dispatched_where::<CentralResourceAttachedToTenant>(|event| {
                resource(event.kind, event.global_id)
                    && event.version == 4
                    && &event.tenant == owner.tenant_id()
                    && event.revision == owner.number()
            });
        events
            .assert_dispatched_times::<SyncMasterRestored>(1)
            .assert_dispatched_where::<SyncMasterRestored>(|event| {
                resource(event.kind, event.global_id) && event.version == 6
            });
        events.assert_dispatched_times::<SyncMasterDeleted>(3);
        for (version, force) in [(5, false), (7, false), (8, true)] {
            events.assert_dispatched_where::<SyncMasterDeleted>(|event| {
                resource(event.kind, event.global_id)
                    && event.version == version
                    && event.force == force
            });
        }
        events.assert_dispatched_times::<SyncedResourceDeleted>(6);
        for (version, destination, force) in [
            (3, true, true),
            (5, false, false),
            (5, true, false),
            (7, false, false),
            (8, false, true),
            (8, true, true),
        ] {
            events.assert_dispatched_where::<SyncedResourceDeleted>(|event| {
                resource(event.kind, event.global_id)
                    && event.version == version
                    && event.force == force
                    && event.tenant.as_ref() == destination.then_some(owner.tenant_id())
                    && event.revision == destination.then_some(owner.number())
            });
        }
        Ok(())
    })
    .await
}

#[derive(laravel::db::FromRow)]
struct SyncSettlement {
    applied: i64,
    claimed: Option<i64>,
}

async fn sync_settlement(
    probe: &laravel::db::Connection,
    kind: &str,
    global_id: u128,
    tenant: &TenantId,
) -> laravel::Result<SyncSettlement> {
    let query = match probe.driver() {
        Driver::Postgres => "SELECT l.applied, c.version AS claimed FROM tenancy_sync_links l
            LEFT JOIN tenancy_sync_claims c ON c.kind=l.kind AND c.global_id=l.global_id AND c.identity=l.identity
            WHERE l.kind=$1 AND l.global_id=$2 AND l.identity=$3",
        _ => "SELECT l.applied, c.version AS claimed FROM tenancy_sync_links l
            LEFT JOIN tenancy_sync_claims c ON c.kind=l.kind AND c.global_id=l.global_id AND c.identity=l.identity
            WHERE l.kind=? AND l.global_id=? AND l.identity=?",
    };
    Ok(probe
        .query(query)
        .bind(kind)
        .bind(global_id.to_be_bytes().to_vec())
        .bind(tenant.canonical_bytes())
        .select_one_as::<SyncSettlement>()
        .await?
        .expect("fixture has a destination mapping"))
}

async fn runtime(
    #[cfg(feature = "sqlite")] protection: &NativeProtection,
    #[cfg(not(feature = "sqlite"))] admission: &crate::TenancyManager,
    config: &ConnectionConfig,
    owner: &RegistryRevision,
    stale: &RegistryRevision,
    rotate: impl Future<Output = laravel::Result<()>>,
) -> laravel::Result<()> {
    use crate::persistent_registry::sync::{Change, GlobalId, Mutation, Schema};
    let id = owner.tenant_id();
    let projected = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let key = GlobalId::new("profile", 42)?;
    let soft = GlobalId::new("profile", 43)?;
    let purge = GlobalId::new("profile", 44)?;
    let (probe, _) = super::super::super::connect(config, &[])?;
    let deletion_attempts = Arc::new(Mutex::new(Vec::new()));
    let applied_deletions = Arc::new(Mutex::new(Vec::new()));
    let deletion_events = Arc::new(Mutex::new(Vec::new()));
    use crate::{
        current_tenant,
        identification::*,
        lifecycle::Pipeline,
        provider::{ConfiguredTenancyProvider, Facility, RunPermission, Selection},
        queue::{IdQueue, JobScope, QueueKeys},
        require_central,
        resources::Store,
    };
    use laravel::{
        Application,
        config::{Env, Section, queue::ConnectionConfig as QueueConnection},
        crypt::{Cipher, Encrypter},
        testing::{MakesConsoleRequests, MakesHttpRequests},
    };
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    struct Membership;
    impl Policy for Membership {
        async fn tenant(&self, r: &laravel::http::Request, _: &TenantId) -> laravel::Result<bool> {
            require_central()?;
            Ok(r.header("x-member") == Some("yes"))
        }
        async fn central(&self, r: &laravel::http::Request) -> laravel::Result<bool> {
            require_central()?;
            Ok(r.header("x-fixture-operator") == Some("central"))
        }
    }
    #[cfg(feature = "sqlite")]
    let root = tempfile::tempdir()?;
    #[cfg(feature = "sqlite")]
    let transport = {
        let transport = root.path().join("transport");
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&transport)?;
        transport
    };
    let calls = Arc::new(Mutex::new(Vec::new()));
    let central_calls = Arc::new(AtomicUsize::new(0));
    let central_requests = Arc::new(AtomicUsize::new(0));
    let disk = tempfile::tempdir()?;
    let lifecycle = Arc::new(Mutex::new(Vec::new()));
    #[cfg(feature = "sqlite")]
    let provider = ConfiguredTenancyProvider::native(
        protection,
        config,
        &[],
        &[id.clone(), stale.tenant_id().clone()],
    )
    .await?;
    #[cfg(not(feature = "sqlite"))]
    let provider = ConfiguredTenancyProvider::from_registry(admission.clone());
    let provider = provider.resources("runtime", disk.path()).await?;
    let keys = QueueKeys::new("key".into(), Encrypter::new([4; 32], Cipher::Aes256Gcm)?)?;
    let pipeline = |v: &crate::AuthorityVerifier| {
        let events = lifecycle.clone();
        Ok(Pipeline::new(v.clone(), vec![])?.listen(move |_, event| {
            events.lock().unwrap().push(event);
            Ok(())
        }))
    };
    let configure = |queue: &mut IdQueue| -> laravel::Result<()> {
        let deliveries = projected.clone();
        let probe = probe.clone();
        let deletion_attempts = deletion_attempts.clone();
        let applied_deletions = applied_deletions.clone();
        let expected = owner.clone();
        queue.listen_sync(
            "profile",
            move |k, r| {
                if *r != expected {
                    return false;
                }
                if [soft.value(), purge.value()].contains(&k.value()) {
                    // This policy runs for each valid delivery before the claim check.
                    deletion_attempts.lock().unwrap().push(k.value());
                    return true;
                }
                k.value() == key.value()
            },
            move |resource, event| {
                let deliveries = deliveries.clone();
                let probe = probe.clone();
                let applied_deletions = applied_deletions.clone();
                async move {
                    if resource.value() != key.value() {
                        let tenant = current_tenant()?;
                        let state =
                            sync_settlement(&probe, resource.kind(), resource.value(), &tenant)
                                .await?;
                        assert_eq!(state.claimed, Some(event.version));
                        assert_eq!(state.applied, 0);
                        applied_deletions.lock().unwrap().push((
                            resource.value(),
                            event.version,
                            event.state,
                        ));
                        return Ok(());
                    }
                    assert_eq!(event.fields["name"], "Ada");
                    assert_eq!(event.local_id, 7);
                    let disk = laravel::resolve::<Arc<crate::resources::Disk>>().await?;
                    assert_eq!(disk.list().await?, ["request"]);
                    disk.delete("request").await?;
                    deliveries
                        .lock()
                        .unwrap()
                        .push((current_tenant()?, event.version));
                    Ok(())
                }
            },
        )?;
        let log = calls.clone();

        queue.register("fail", JobScope::Tenant, move |_| {
            let log = log.clone();
            async move {
                log.lock().unwrap().push(current_tenant()?);
                Ok(())
            }
        })?;
        let log = calls.clone();
        queue.then("fail", move |_| {
            let log = log.clone();

            async move {
                let cache = laravel::resolve::<Store>().await?.cache();
                assert_eq!(cache.get("message").await?.as_deref(), Some("http"));
                log.lock().unwrap().push(current_tenant()?);
                Err(crate::ScopeError::Conflict.into())
            }
        })?;
        queue.unique_until_expiry("fail")?;
        let stale_log = calls.clone();
        queue.register("stale", JobScope::Tenant, move |_| {
            let log = stale_log.clone();
            async move {
                log.lock().unwrap().push(current_tenant()?);
                Ok(())
            }
        })?;
        let log = calls.clone();
        queue.on_exhausted("fail", move |_| {
            let log = log.clone();
            async move {
                log.lock().unwrap().push(current_tenant()?);
                Ok(())
            }
        })?;
        let central = central_calls.clone();
        queue.register("central", JobScope::Central, move |_| {
            let central = central.clone();
            async move {
                require_central()?;
                central.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        })?;
        Ok(())
    };
    #[cfg(feature = "sqlite")]
    let provider = provider
        .queue("proof", "proof", keys, &transport, pipeline, configure)
        .await?;
    #[cfg(not(feature = "sqlite"))]
    let (provider, pending) =
        server::guarded(admission, provider, keys, pipeline, configure).await?;
    #[cfg(feature = "sqlite")]
    let adapter = DatabaseAdapter::Sqlite;
    #[cfg(not(feature = "sqlite"))]
    let adapter = server::adapter(config)?;
    let mut settings = TenancyConfig::new(TenancyProfile::new::<FixtureModel, FixtureModel>(
        adapter,
        TenantKeyKind::Text,
        IdGeneration::ModelAssigned,
    ));
    #[cfg(feature = "sqlite")]
    let worker = {
        let report = root.path().join("report.sqlite");
        let connection = laravel::db::DatabaseManager::new(&Database::default(), root.path())
            .connect(ConnectionConfig::sqlite(
                SqliteOptions::new()
                    .filename(&report)
                    .create_if_missing(true),
            ))?;
        connection
            .query("CREATE TABLE records(id INTEGER PRIMARY KEY, marker TEXT)")
            .statement()
            .await?;
        connection
            .query("INSERT INTO records VALUES(1,'native')")
            .statement()
            .await?;
        connection.close().await;
        settings.reports.tenants.push(("77".into(), report));
        ConnectionConfig::sqlite(
            SqliteOptions::new()
                .filename(root.path().join("worker.sqlite"))
                .create_if_missing(true),
        )
    };
    #[cfg(not(feature = "sqlite"))]
    let worker = server::connections(config, &mut settings)?;

    use laravel::console::clap;
    #[derive(clap::Parser)]
    #[command(name = "school:report")]
    struct Report {
        #[arg(long)]
        label: String,
    }
    #[laravel::console::command]
    impl Report {
        async fn handle(
            self,
            db: laravel::container::Inject<crate::provider::ConfiguredTenantConnection>,
            count: Section<AtomicUsize>,
        ) -> laravel::Result<u8> {
            count.fetch_add(1, Ordering::SeqCst);
            assert_eq!(current_tenant()?.as_str(), "77");
            assert_eq!(self.label, "daily");
            assert_eq!(
                db.find::<Marker>("records", 1).await?.unwrap().marker,
                "native"
            );
            Ok(0)
        }
    }
    let uid = rustix::process::geteuid().as_raw();
    settings.reports.permissions = vec![
        RunPermission::new::<Report>(uid, "77", &["--label", "daily"]),
        RunPermission::new::<Report>(uid ^ 1, "77", &["--label", "private"]),
    ];
    settings.identification = Some(Config {
        central: vec!["central.test".into()],
        routes: vec![
            Route::new("/send", Mode::Tenant, Host::Domain),
            Route::new("/central", Mode::Central, Host::Entry),
            Route::new("/sync-deletion", Mode::Central, Host::Entry),
        ],
        ..Default::default()
    });
    settings.extensions = vec![
        Selection::new(Facility::Queue, "proof"),
        Selection::new(Facility::Cache, "runtime"),
        Selection::new(Facility::Filesystem, "runtime"),
    ];
    let provider = provider.ingress(|| Membership, |v| Pipeline::new(v.clone(), vec![]));

    let facts = Arc::new(Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            use crate::events::{
                SyncedResourceDeleted, SyncedResourceSaved, SyncedResourceSavedInForeignDatabase,
            };
            use laravel::event::Event;
            let local = facts.clone();
            let foreign = facts.clone();
            let deletion_events = deletion_events.clone();
            let probe = probe.clone();
            move |events, _| {
                events.listen(move |event: Event<SyncedResourceSaved>| {
                    let local = local.clone();
                    async move {
                        local.lock().unwrap().push((
                            event.action,
                            event.global_id,
                            event.version,
                            event.source.clone(),
                        ));
                    }
                });
                events.listen(move |event: Event<SyncedResourceSavedInForeignDatabase>| {
                    let foreign = foreign.clone();
                    async move {
                        foreign.lock().unwrap().push((
                            "ack",
                            event.global_id,
                            event.version,
                            Some(event.tenant.clone()),
                        ));
                    }
                });
                events.listen(move |event: Event<SyncedResourceDeleted>| {
                    let probe = probe.clone();
                    let deletion_events = deletion_events.clone();
                    async move {
                        if let Some(tenant) = &event.tenant {
                            let state =
                                sync_settlement(&probe, event.kind, event.global_id, tenant)
                                    .await?;
                            assert_eq!(state.claimed, None);
                            assert_eq!(state.applied, event.version);
                            deletion_events.lock().unwrap().push((
                                event.kind,
                                event.global_id,
                                event.version,
                                tenant.clone(),
                                event.revision,
                                event.force,
                            ));
                        }
                        Ok::<_, laravel::Error>(())
                    }
                });
            }
        })
        .with_providers(move |p| {
            p.add(provider);
        })
        .with_config(move |c, _| {
            c.set(settings);
            c.set(AtomicUsize::new(0));
            c.database.default = "worker".into();
            c.database.connections.insert("worker".into(), worker);
            c.queue.default = "proof".into();
            c.queue
                .add_connection("proof", QueueConnection::custom("proof").queue("proof"));
        })
        .with_middleware(|m, _| {
            m.trust_hosts(["school.test", "central.test"]);
        })
        .with_routing({
            let owner = owner.clone();
            let stale = stale.clone();
            let requests = central_requests.clone();
            move |r, _| {
                r.routes(move |router| {
                    let deletion_owner = owner.clone();
                    router.get("/sync-deletion", move || {
                        let owner = deletion_owner.clone();
                        Box::pin(async move {
                            let queue = laravel::resolve::<Arc<IdQueue>>().await?;
                            let sync = queue.sync_registry().projections();
                            let schema = Schema {
                                create: &["name"],
                                update: &["name"],
                            };
                            for (resource, local_id, force) in [(soft, 8, false), (purge, 9, true)]
                            {
                                let mut changes = vec![
                                    Change::Create([("name".into(), "Ada".into())].into()),
                                    Change::Attach(&owner, local_id),
                                    Change::Delete,
                                ];
                                if force {
                                    changes.push(Change::ForceDelete);
                                }
                                for (expected, change) in (0..).zip(changes) {
                                    sync.propagate(
                                        &schema,
                                        Mutation {
                                            key: resource,
                                            expected,
                                            source: None,
                                            change,
                                        },
                                        |_| true,
                                    )
                                    .await?;
                                }
                            }
                            // Dispatch the same two versions again as fresh jobs after the first pair.
                            for _ in 0..2 {
                                soft.enqueue(&queue, &owner, 3).await?;
                                purge.enqueue(&queue, &owner, 4).await?;
                            }
                            Ok::<_, laravel::Error>("ok")
                        })
                    });
                    router.get("/send", move || async move {
                        let disk = laravel::resolve::<Arc<crate::resources::Disk>>()
                            .await
                            .unwrap();
                        disk.put_contents("request", "data").await.unwrap();
                        assert_eq!(
                            disk.get_with_limit("request", 4).await.unwrap().as_ref(),
                            b"data"
                        );
                        let store = laravel::resolve::<Store>().await.unwrap();
                        let repository = store.tenant_cache();
                        repository
                            .put("school:7", 42, Duration::from_secs(60))
                            .await
                            .unwrap();
                        assert_eq!(repository.get::<i64>("school:7").await.unwrap(), Some(42));
                        repository.flush().await.unwrap();
                        assert!(!repository.has("school:7").await.unwrap());
                        let cache = store.cache();
                        let db = laravel::resolve::<crate::provider::ConfiguredTenantConnection>()
                            .await
                            .unwrap();
                        assert_eq!(
                            db.find::<Marker>("records", 1)
                                .await
                                .unwrap()
                                .unwrap()
                                .marker,
                            "native"
                        );
                        cache
                            .remember("message", "http", Duration::from_secs(60))
                            .await
                            .unwrap();
                        laravel::resolve::<Arc<IdQueue>>()
                            .await
                            .unwrap()
                            .dispatch_tenant("fail", &[], Duration::from_secs(60))
                            .await
                            .unwrap();
                        "ok"
                    });
                    router.get("/central", move || {
                        requests.fetch_add(1, Ordering::SeqCst);
                        let owner = owner.clone();
                        let stale = stale.clone();
                        async move {
                            let queue = laravel::resolve::<Arc<IdQueue>>().await.unwrap();
                            let sync = queue.sync_registry().projections();
                            let schema = Schema {
                                create: &["name"],
                                update: &["name"],
                            };
                            for (expected, change) in [
                                (0, Change::Create([("name".into(), "Ada".into())].into())),
                                (1, Change::Attach(&owner, 7)),
                            ] {
                                sync.propagate(
                                    &schema,
                                    Mutation {
                                        key,
                                        expected,
                                        source: None,
                                        change,
                                    },
                                    |_| true,
                                )
                                .await
                                .unwrap();
                            }
                            for _ in 0..2 {
                                key.enqueue(&queue, &owner, 2).await.unwrap();
                            }
                            let job = crate::queue::BatchMember {
                                owner: Some(&stale),
                                operation: "stale",
                                ids: &[],
                            };
                            queue
                                .dispatch_batch(&[job], Duration::from_secs(60), |_| true)
                                .await
                                .unwrap()
                                .pop()
                                .unwrap()
                                .unwrap();
                            laravel::resolve::<Arc<IdQueue>>()
                                .await
                                .unwrap()
                                .dispatch_central("central", &[], Duration::from_secs(60))
                                .await
                                .unwrap();
                            "ok"
                        }
                    });
                });
            }
        })
        .create();
    mod tables {
        laravel::queue::tables!();
    }
    app.scope(async || laravel::db::transaction(tables::migrate).await)
        .await?;
    #[cfg(not(feature = "sqlite"))]
    Box::pin(server::native_jobs(admission, owner, config)).await?;
    // Each command is well-formed. Only the tenant, operator or arguments
    // differ from an allowed rule. Reject before resolving a connection.
    let reports = app.config().section::<AtomicUsize>();
    for command in [
        "tenancy:run --tenant stale-job -- school:report --label daily",
        "tenancy:run --tenant 77 -- school:report --label private",
        "tenancy:run --tenant 77 -- school:report --label unlisted",
    ] {
        let denied = app.command(command).await;
        denied.assert_failed();
        assert!(denied.error_output().contains("tenancy:run denied"));
        assert_eq!(reports.load(Ordering::SeqCst), 0);
        assert_eq!(current_tenant(), Err(crate::ScopeError::Missing));
    }
    app.command("tenancy:run --tenant 77 -- school:report --label daily")
        .await
        .assert_successful();
    assert_eq!(reports.load(Ordering::SeqCst), 1);

    // Check before /send puts the first legitimate job on the queue.
    let central = || app.get("/central").header("host", "central.test");
    central().await.assert_not_found();
    central()
        .header("x-member", "yes")
        .header("x-fixture-operator", "tenant")
        .await
        .assert_not_found();
    assert_eq!(central_requests.load(Ordering::SeqCst), 0);
    assert!(facts.lock().unwrap().is_empty());
    #[cfg(not(feature = "sqlite"))]
    assert_eq!(pending(), 0);
    app.get("/send")
        .header("host", "school.test")
        .await
        .assert_not_found();
    app.get("/send")
        .header("host", "school.test")
        .header("x-member", "yes")
        .await
        .assert_ok();
    #[cfg(not(feature = "sqlite"))]
    let before_central = pending();
    central()
        .header("x-fixture-operator", "central")
        .await
        .assert_ok();
    assert_eq!(central_requests.load(Ordering::SeqCst), 1);
    #[cfg(not(feature = "sqlite"))]
    assert!(pending() > before_central);
    app.scope(async || {
        assert!(
            laravel::resolve::<Store>()
                .await
                .unwrap()
                .cache()
                .get("message")
                .await
                .is_err()
        );
        assert!(
            laravel::resolve::<Arc<crate::resources::Disk>>()
                .await
                .unwrap()
                .list()
                .await
                .is_err()
        );
    })
    .await;
    rotate.await?;
    app.command("queue:work --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    assert_eq!(*projected.lock().unwrap(), vec![(id.clone(), 2)]);
    assert_eq!(
        *facts.lock().unwrap(),
        vec![
            ("create", 42, 1, None),
            ("attach", 42, 2, None),
            ("ack", 42, 2, Some(id.clone())),
        ]
    );
    assert_eq!(central_calls.load(Ordering::SeqCst), 1);
    assert_eq!(*calls.lock().unwrap(), vec![id.clone(); 4]);
    {
        use crate::lifecycle::Event::{Ended, Ending, Failed, Initializing, Ready};
        // Exhaustion runs inside the retry. Only the claimed projection enters tenant scope.
        let lifecycle = lifecycle.lock().unwrap();
        let sessions: Vec<_> = lifecycle.split_inclusive(|event| *event == Ended).collect();
        assert_eq!(sessions.len(), 3);
        assert_eq!(
            sessions
                .iter()
                .filter(|s| **s == [Initializing, Ready, Failed, Ending, Ended])
                .count(),
            2
        );
        assert!(sessions.contains(&[Initializing, Ready, Ending, Ended].as_slice()));
    }
    assert_eq!(current_tenant(), Err(crate::ScopeError::Missing));

    Box::pin(
        app.get("/sync-deletion")
            .header("host", "central.test")
            .header("x-fixture-operator", "central")
            .into_future(),
    )
    .await
    .assert_ok();
    assert!(deletion_events.lock().unwrap().is_empty());
    app.command("queue:work --max-jobs=2 --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    let expected_events = [
        ("profile", 43, 3, id.clone(), Some(owner.number()), false),
        ("profile", 44, 4, id.clone(), Some(owner.number()), true),
    ];
    let expected_applications = [(43, 3, "deleted".to_owned()), (44, 4, "purged".to_owned())];
    assert_eq!(*deletion_attempts.lock().unwrap(), [43, 44]);
    assert_eq!(*deletion_events.lock().unwrap(), expected_events);
    assert_eq!(*applied_deletions.lock().unwrap(), expected_applications);
    app.command("queue:work --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    assert_eq!(*deletion_attempts.lock().unwrap(), [43, 44, 43, 44]);
    assert_eq!(*deletion_events.lock().unwrap(), expected_events);
    assert_eq!(*applied_deletions.lock().unwrap(), expected_applications);
    Ok(())
}
