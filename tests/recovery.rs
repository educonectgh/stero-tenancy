use laravel::{
    Application,
    config::Env,
    config::database::{ConnectionConfig, Database, SqliteOptions},
    config::queue::ConnectionConfig as QueueConnection,
    crypt::{Cipher, Encrypter},
    db::{self, DatabaseManager},
    testing::MakesConsoleRequests,
};
use rust_tenancy_lab::{
    Authority,
    database::TenantDatabases,
    durable::{DurableAuthority, run_durable_tenant},
    persistent_registry::{Reconciliation, RegistryError, SqliteRegistry, TenantMetadata},
    queue::{IdQueue, JobScope, QueueKeys},
    run_central,
};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

// A child can briefly inherit another test's locked descriptor between fork
// and exec. Keep process creation outside the offline checkpoint assertions.
// The crash test still runs its own live worker and verifies lock denial.
static CHECKPOINT_AND_SPAWN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn inspector(dir: &Path, filename: &str) -> laravel::Result<laravel::db::Connection> {
    let manager = DatabaseManager::new(&Database::default(), dir);
    manager.add_connection(
        "inspect",
        ConnectionConfig::sqlite(
            SqliteOptions::new()
                .filename(dir.join(filename))
                .create_if_missing(true),
        ),
    );
    manager.connection("inspect")
}

#[tokio::test]
async fn sqlite_checkpoint_requires_retirement_and_leaves_other_database_open()
-> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let id = "school-a".parse()?;
    issuer.activate(&id)?;
    let first = inspector(directory.path(), "a.sqlite")?;
    let other = inspector(directory.path(), "b.sqlite")?;
    first
        .query("CREATE TABLE records (id INTEGER PRIMARY KEY)")
        .statement()
        .await?;
    other
        .query("CREATE TABLE records (id INTEGER PRIMARY KEY)")
        .statement()
        .await?;
    first.close().await;
    let _offline = CHECKPOINT_AND_SPAWN.lock().await;
    let (catalog, retired) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("central.sqlite"),
            )
            .await?,
        );
        let active = registry.create(&id, &TenantMetadata::default()).await?;
        let catalog = TenantDatabases::sqlite_durable_writable(
            registry.clone(),
            [(id, "a".into(), directory.path().join("a.sqlite"))],
        )
        .await?;
        let error = catalog
            .checkpoint_retired_sqlite(active.revision())
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<RegistryError>(),
            Some(&RegistryError::StaleRevision)
        );
        let retired = registry.retire(active.revision()).await?;
        Ok::<_, laravel::Error>((catalog, retired))
    })
    .await??;
    assert!(
        catalog
            .checkpoint_retired_sqlite(retired.revision())
            .await
            .is_err()
    );
    run_central(
        issuer.grant_central()?,
        catalog.checkpoint_retired_sqlite(retired.revision()),
    )
    .await??;
    assert!(!directory.path().join("a.sqlite-wal").exists());
    assert!(!directory.path().join("a.sqlite-shm").exists());
    assert!(directory.path().join("b.sqlite-wal").exists());
    assert!(directory.path().join("b.sqlite-shm").exists());
    assert_eq!(
        other
            .query("SELECT COUNT(*) FROM records")
            .scalar::<i64>()
            .await?,
        Some(0)
    );
    Ok(())
}

async fn crash_fixture() -> laravel::Result<()> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let dir = Path::new(line.trim_end());
    let issuer = Authority::new();
    let id = "school-a".parse()?;
    issuer.activate(&id)?;
    let (grant, queue, driver) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::open_sqlite(&issuer.verifier(), dir.join("central.sqlite")).await?,
        );
        let authority = DurableAuthority::new(issuer.clone(), registry.clone())?;
        let grant = authority.authorize(authority.observe(&id).await?)?;
        let catalog = Arc::new(
            TenantDatabases::sqlite_durable_writable(
                registry,
                [(id, "school".into(), dir.join("a.sqlite"))],
            )
            .await?,
        );
        let mut queue = IdQueue::new(
            authority,
            QueueKeys::new(
                "fixture".into(),
                Encrypter::new([3; 32], Cipher::Aes256Gcm)?,
            )?,
            "recovery".into(),
            "recovery".into(),
        )?;
        let ready = dir.join("ready");
        queue.register("interrupt-write", JobScope::Tenant, move |_| {
            let catalog = catalog.clone();
            let ready = ready.clone();
            async move {
                catalog
                    .current()?
                    .transaction(async |tx| {
                        tx.update_text("records", 1, "marker", "uncommitted")
                            .await?;
                        std::fs::write(ready, "ready")?;
                        std::future::pending::<laravel::Result<()>>().await
                    })
                    .await
            }
        })?;
        let queue = Arc::new(queue);
        queue.install().await?;
        let broker = dir.join("queue.sqlite");
        std::fs::File::create_new(&broker)?;
        let driver = queue.sqlite_driver(&broker).await?;
        Ok::<_, laravel::Error>((grant, queue, driver))
    })
    .await??;
    mod queue_tables {
        laravel::queue::tables!();
    }

    let worker_database = dir.join("worker.sqlite");
    let instance = queue.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| {
            config.database.default = "recovery".into();
            config.database.connections.insert(
                "recovery".into(),
                ConnectionConfig::sqlite(
                    SqliteOptions::new()
                        .filename(&worker_database)
                        .create_if_missing(true),
                ),
            );
            config.queue.add_connection(
                "recovery",
                QueueConnection::custom("recovery").queue("recovery"),
            );
        })
        .with_services(move |app| {
            app.instance(instance);
            app.queue().extend("recovery", move |_, _| {
                let driver = driver.clone();
                async move { Ok(driver) }
            });
        })
        .create();
    app.scope(async || {
        db::transaction(queue_tables::migrate).await?;
        run_durable_tenant(
            grant,
            queue.dispatch_tenant("interrupt-write", &[], Duration::from_secs(300)),
        )
        .await
    })
    .await?;
    app.command("queue:work recovery --queue=recovery --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    Err(std::io::Error::other("fixture worker exited before interruption").into())
}

struct Worker(std::process::Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn reconcile_only_after_process_exit_rotation_and_review() -> laravel::Result<()> {
    if std::env::var_os("RUST_TENANCY_CRASH_CHILD").is_some() {
        return Box::pin(crash_fixture()).await;
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("central.sqlite");
    let issuer = Authority::new();
    let id = "school-a".parse()?;
    issuer.activate(&id)?;
    let inspect = inspector(dir.path(), "a.sqlite")?;
    inspect
        .query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
        .statement()
        .await?;
    inspect
        .query("INSERT INTO records VALUES (1,'initial')")
        .statement()
        .await?;
    inspect.close().await;
    let other = inspector(dir.path(), "b.sqlite")?;
    other
        .query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
        .statement()
        .await?;
    other
        .query("INSERT INTO records VALUES (1,'other')")
        .statement()
        .await?;
    let (registry, record, catalog) = run_central(issuer.grant_central()?, async {
        let r = Arc::new(SqliteRegistry::create_sqlite(&issuer.verifier(), &path).await?);
        let record = r.create(&id, &TenantMetadata::default()).await?;
        let catalog = TenantDatabases::sqlite_durable_writable(
            r.clone(),
            [(id.clone(), "a".into(), dir.path().join("a.sqlite"))],
        )
        .await?;
        Ok::<_, laravel::Error>((r, record, catalog))
    })
    .await??;
    let spawning = CHECKPOINT_AND_SPAWN.lock().await;
    let mut worker = Worker(
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "reconcile_only_after_process_exit_rotation_and_review",
            ])
            .env("RUST_TENANCY_CRASH_CHILD", "1")
            .stdin(Stdio::piped())
            .spawn()?,
    );
    drop(spawning);
    writeln!(worker.0.stdin.take().unwrap(), "{}", dir.path().display())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !dir.path().join("ready").exists() {
        assert!(worker.0.try_wait()?.is_none() && Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for name in ["a.sqlite", "b.sqlite"] {
        assert!(dir.path().join(format!("{name}-wal")).exists());
        assert!(dir.path().join(format!("{name}-shm")).exists());
    }
    let review = Reconciliation {
        operator: 7,
        evidence: 99,
    };
    assert!(
        registry
            .reconcile_stopped_workers(record.revision(), review)
            .await
            .is_err()
    );
    let fresh = run_central(issuer.grant_central()?, async {
        let next = registry.rotate(record.revision()).await?;
        let checkpoint = catalog
            .checkpoint_retired_sqlite(next.revision())
            .await
            .unwrap_err();
        assert_eq!(
            checkpoint.downcast_ref::<RegistryError>(),
            Some(&RegistryError::DrainPending)
        );
        let denied = registry
            .reconcile_stopped_workers(next.revision(), review)
            .await
            .unwrap_err();
        assert_eq!(
            denied.downcast_ref::<RegistryError>(),
            Some(&RegistryError::DrainPending)
        );
        assert_eq!(registry.drain_status(&id).await?.stale, 2);
        Ok::<_, laravel::Error>(next)
    })
    .await??;
    worker.0.kill()?;
    worker.0.wait()?;
    let check = inspector(dir.path(), "a.sqlite")?;
    assert_eq!(
        check
            .query("SELECT marker FROM records")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("initial")
    );
    let (grant, resumed_catalog) = run_central(issuer.grant_central()?, async {
        assert!(
            registry
                .reconcile_stopped_workers(record.revision(), review)
                .await
                .is_err()
        );
        assert!(
            registry
                .reconcile_stopped_workers(
                    fresh.revision(),
                    Reconciliation {
                        operator: 0,
                        evidence: 2
                    }
                )
                .await
                .is_err()
        );
        assert_eq!(
            registry
                .reconcile_stopped_workers(fresh.revision(), review)
                .await?,
            2
        );
        assert!(
            registry
                .reconcile_stopped_workers(fresh.revision(), review)
                .await
                .is_err()
        );
        assert!(registry.drain_status(&id).await?.is_drained());
        let manager = DatabaseManager::new(&Database::default(), dir.path());
        manager.add_connection(
            "journal",
            ConnectionConfig::sqlite(SqliteOptions::new().filename(&path)),
        );
        let journal = manager.connection("journal")?;
        let rows = journal
            .query(
                "SELECT COUNT(*) FROM tenancy_reconciled
             WHERE operator=7 AND evidence=99 AND revision=1 AND reviewed_revision=2",
            )
            .scalar::<i64>()
            .await?;
        assert_eq!(rows, Some(2));
        let durable = DurableAuthority::new(issuer.clone(), registry.clone())?;
        let grant = durable.authorize(durable.observe(&id).await?)?;
        let resumed_catalog = TenantDatabases::sqlite_durable_writable(
            registry.clone(),
            [(id.clone(), "a".into(), dir.path().join("a.sqlite"))],
        )
        .await?;
        Ok::<_, laravel::Error>((grant, resumed_catalog))
    })
    .await??;
    // The SQLite engine removes A's sidecars on clean close after the stopped
    // worker's effects have been checked and its leases reconciled.
    check.close().await;
    assert!(!dir.path().join("a.sqlite-wal").exists());
    assert!(!dir.path().join("a.sqlite-shm").exists());
    assert!(dir.path().join("b.sqlite-wal").exists());
    assert!(dir.path().join("b.sqlite-shm").exists());
    assert_eq!(
        other
            .query("SELECT marker FROM records")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("other")
    );
    run_durable_tenant(grant, async {
        assert!(catalog.current().is_err());
        assert_eq!(
            resumed_catalog
                .current()?
                .update_text("records", 1, "marker", "recovered")
                .await?,
            1
        );
        Ok(())
    })
    .await
}
