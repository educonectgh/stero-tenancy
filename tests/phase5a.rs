#![cfg(all(feature = "sqlite", unix))]

use laravel::{
    Application, Result,
    config::{
        Env,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    db::{DatabaseManager, Transaction},
    http::Request,
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use stero_tenancy::{
    Authority, TenantId,
    durable::{DurableAuthority, run_durable_tenant},
    http::{ResolveDurableTenant, TenantAuthorizer},
    persistent_registry::{
        RegistryError, RegistryRecord, SqliteRegistry, TenantMetadata, fleet::*,
    },
    resources::Disk,
    run_central,
};

#[derive(Clone, Default)]
struct Template {
    fail_seed: Arc<AtomicBool>,
    fail_claim: Arc<AtomicBool>,
}
impl SqliteTemplate for Template {
    async fn seed(&self, tx: &mut Transaction<'_>, defaults: &TenantMetadata) -> Result<()> {
        tx.query("CREATE TABLE school(name TEXT NOT NULL)")
            .statement()
            .await?;
        tx.query("INSERT INTO school VALUES(?)")
            .bind(defaults.properties()["name"].as_str().unwrap())
            .statement()
            .await?;
        if self.fail_seed.swap(false, Ordering::SeqCst) {
            return Err(RegistryError::InvalidMetadata.into());
        }
        Ok(())
    }
    async fn personalize(&self, tx: &mut Transaction<'_>, profile: &TenantMetadata) -> Result<()> {
        assert_eq!(
            tx.query("SELECT name FROM school")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some("pending")
        );
        tx.query("UPDATE school SET name=?")
            .bind(profile.properties()["name"].as_str().unwrap())
            .statement()
            .await?;
        if self.fail_claim.swap(false, Ordering::SeqCst) {
            return Err(RegistryError::InvalidMetadata.into());
        }
        Ok(())
    }
}
type Fleet = Pool<SqliteFiles<Template>>;
struct Fixture {
    dir: tempfile::TempDir,
    issuer: Authority,
    registry: Arc<SqliteRegistry>,
    template: Template,
    pool: Arc<Fleet>,
}
fn config() -> PoolConfig {
    PoolConfig {
        name: "basic-gh".into(),
        plan: "basic".into(),
        region: "gh".into(),
        minimum: 1,
        target: 2,
        concurrency: 2,
        fallback: Fallback::Provision,
        lifetime: Duration::from_secs(3600),
        defaults: TenantMetadata::parse(r#"{"name":"pending","color":"blue"}"#).unwrap(),
    }
}
fn signup(name: &str) -> Registration {
    Registration {
        request_id: format!("order-{name}"),
        external: name.into(),
        domain: Some(format!("{name}.example.test")),
        metadata: TenantMetadata::new(serde_json::json!({"name":name})).unwrap(),
    }
}
fn active(result: Claim) -> RegistryRecord {
    let Claim::Active(record) = result else {
        panic!("expected active")
    };
    record
}
async fn open(
    dir: &tempfile::TempDir,
    registry: Arc<SqliteRegistry>,
    template: Template,
    config: PoolConfig,
) -> Result<Fleet> {
    let disk = Disk::new(
        registry.clone(),
        &dir.path().join("disk"),
        "private",
        "tenant",
    )?;
    let backend = SqliteFiles::new(registry.clone(), &dir.path().join("db"), "v1", template)?;
    Pool::open(registry, config, backend, Arc::new(disk)).await
}

impl Fixture {
    async fn new() -> Result<Self> {
        let issuer = Authority::new();
        run_central(issuer.grant_central()?, async {
            let dir = tempfile::tempdir()?;
            fs::create_dir(dir.path().join("disk"))?;
            fs::create_dir(dir.path().join("db"))?;
            let registry = Arc::new(
                SqliteRegistry::create_sqlite(
                    &issuer.verifier(),
                    dir.path().join("central.sqlite"),
                )
                .await?,
            );
            registry.install_lifecycle().await?;
            let template = Template::default();
            let pool = Arc::new(open(&dir, registry.clone(), template.clone(), config()).await?);
            Ok(Self {
                dir,
                issuer,
                registry,
                template,
                pool,
            })
        })
        .await?
    }
    fn authority(&self) -> DurableAuthority {
        DurableAuthority::new(self.issuer.clone(), self.registry.clone()).unwrap()
    }
    async fn register(&self, name: &str) -> Result<RegistryRecord> {
        let id = name.parse()?;
        let row = active(self.pool.create_with_id(&signup(name), &id).await?);
        self.issuer.activate(&id)?;
        Ok(row)
    }
}

macro_rules! central_test {
    ($name:ident,$f:ident,$body:block)=>{
        #[tokio::test]
        async fn $name()->Result<()>{
            let $f=Fixture::new().await?;
            run_central($f.issuer.grant_central()?,Box::pin(async{
                $body
                Ok::<_,laravel::Error>(())
            })).await?
        }
    }
}

central_test!(ops_13_combined_expiry, f, {
    use stero_tenancy::{
        durable::console::{FleetCommand, FleetConsole, Operator},
        persistent_registry::impersonation::Subject,
    };
    struct Admin;
    impl Operator for Admin {
        fn permit(&self, name: &str, _: &[String], id: Option<&TenantId>) -> bool {
            name == "purge-expired" && id.is_none()
        }
        fn invoke(
            &self,
            _: String,
            _: Vec<String>,
        ) -> std::pin::Pin<
            Box<dyn Future<Output = Result<stero_tenancy::durable::console::CommandOutput>> + Send>,
        > {
            panic!("unexpected dispatch")
        }
    }
    let record = f.register("a").await?;
    f.registry.install_impersonation().await?;
    let who = Subject {
        owner: record.revision(),
        actor: 1,
        user: 2,
    };
    let valid = f
        .registry
        .issue_impersonation(who, Duration::from_secs(60), |_| true)
        .await?;
    let _expired = f
        .registry
        .issue_impersonation(who, Duration::from_millis(1), |_| true)
        .await?;
    tokio::time::sleep(Duration::from_millis(15)).await;
    let service = FleetConsole::new(f.authority(), Arc::new(Admin)).with_expiry_service(
        |registry, preview| async move { registry.expired_impersonation(preview).await },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |s| {
            s.instance(service);
        })
        .with_commands(|cmd, _| {
            cmd.add::<FleetCommand>();
        })
        .create();
    app.command("tenancy:fleet purge-expired --all -- --confirm")
        .await
        .assert_failed();
    app.command("tenancy:fleet purge-expired --central")
        .await
        .assert_failed();
    app.command("tenancy:fleet purge-expired --central -- --preview")
        .await
        .assert_successful()
        .assert_output_contains("expired 1");
    app.command("tenancy:fleet purge-expired --central -- --confirm")
        .await
        .assert_successful()
        .assert_output_contains("expired 1");
    assert_eq!(f.registry.expired_impersonation(true).await?, 0);
    f.registry.redeem_impersonation(who, valid.expose()).await?;
});

#[path = "support/native_lifecycle.rs"]
#[allow(
    dead_code,
    reason = "Server cases are run in the engine integration suites"
)]
mod native_lifecycle;

central_test!(
    native_tenant_files_use_one_ledger_and_fence_interruption,
    f,
    {
        use sha2::{Digest, Sha256};
        use stero_tenancy::{
            durable::console::{CommandOutput, FleetConsole, Operator},
            persistent_registry::DatabaseOutcome,
            provider::TenancyConsoleProvider,
        };
        struct Admin(Option<Authority>);
        impl Operator for Admin {
            fn permit(&self, name: &str, _: &[String], tenant: Option<&TenantId>) -> bool {
                if name == "seed" {
                    if let (Some(issuer), Some(id)) = (&self.0, tenant) {
                        issuer.rotate_tenant(id).unwrap();
                    }
                    return true;
                }
                matches!(name, "migrate" | "list" | "fresh" | "rollback")
            }

            fn invoke(
                &self,
                _: String,
                _: Vec<String>,
            ) -> std::pin::Pin<Box<dyn Future<Output = Result<CommandOutput>> + Send>> {
                panic!("unexpected host dispatch")
            }
        }

        let a = f.register("a").await?;
        f.register("b").await?;
        let connect = |name: &str| -> Result<laravel::db::Connection> {
            let path = if name == "central" {
                f.dir.path().join("central.sqlite")
            } else {
                let id: TenantId = name.parse()?;
                let hash: String = Sha256::digest(id.canonical_bytes())
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                f.dir.path().join("db").join(format!("{hash}.sqlite"))
            };
            DatabaseManager::new(&Database::default(), ".").connect(ConnectionConfig::sqlite(
                SqliteOptions::new().filename(path).create_if_missing(false),
            ))
        };
        let service = |files: laravel::db::Migrations| {
            FleetConsole::new(f.authority(), Arc::new(Admin(None))).with_lifecycle(
                f.pool.clone(),
                files,
                vec![],
                vec![],
            )
        };
        native_lifecycle::exercise(service(native_lifecycle::files()), &connect).await?;
        for revoke in [true, false] {
            let seed = stero_tenancy::database::maintenance::Seeder {
                name: "sample",
                run: |tx| {
                    Box::pin(async move {
                        tx.query("INSERT INTO classrooms VALUES (1)")
                            .statement()
                            .await?;
                        Ok(())
                    })
                },
            };
            let fleet = FleetConsole::new(
                f.authority(),
                Arc::new(Admin(revoke.then(|| f.issuer.clone()))),
            )
            .with_lifecycle(
                f.pool.clone(),
                native_lifecycle::files(),
                vec![seed],
                vec![],
            );
            let app = native_lifecycle::application(fleet, Default::default());
            let result = app.command("tenancy:seed --tenant a").await;
            if revoke {
                result.assert_failed();
            } else {
                result.assert_successful();
            }
            let db = connect("a")?;
            assert_eq!(
                db.query("SELECT COUNT(*) FROM classrooms")
                    .scalar::<i64>()
                    .await?,
                Some(i64::from(!revoke))
            );
            db.close().await;
        }

        let mut files = native_lifecycle::files();
        files.add(native_lifecycle::interrupted());
        let operations = service(files);
        let app = Application::configure()
            .replace_env(Env::default())
            .with_providers(|providers| {
                providers.add(TenancyConsoleProvider::default());
            })
            .with_services(move |services| {
                services.instance(operations);
            })
            .create();
        let db = connect("b")?;
        db.query("CREATE TABLE tenancy_lab_maintenance (owner BLOB, kind INTEGER, name TEXT, position INTEGER)")
        .statement().await?;
        db.query("INSERT INTO tenancy_lab_maintenance VALUES (X'01', 0, 'old', 0)")
            .statement()
            .await?;
        db.close().await;
        app.command("tenancy:migrate --tenant b --preview")
            .await
            .assert_failed();
        let db = connect("b")?;
        assert!(!db.schema().has_table("migrations").await?);
        db.close().await;

        app.command("tenancy:migrate --tenant a")
            .await
            .assert_failed();
        let events = f.registry.database_events(a.tenant_id()).await?;
        assert!(matches!(
            events.last().map(|event| &event.outcome),
            Some(DatabaseOutcome::Unconfirmed | DatabaseOutcome::Pending)
        ));
        app.command("tenancy:migrate --tenant a")
            .await
            .assert_failed();
        assert_eq!(f.registry.database_events(a.tenant_id()).await?, events);
        let db = connect("a")?;
        assert!(db.schema().has_table("interrupted").await?);
        assert_eq!(
            db.query("SELECT COUNT(*) FROM migrations")
                .scalar::<i64>()
                .await?,
            Some(1)
        );
        db.close().await;
    }
);

central_test!(ops_14_migrate_routes_pending_opt_in, f, {
    use stero_tenancy::{
        database::maintenance::Migration,
        durable::console::{FleetCommand, FleetConsole, Operator},
    };
    struct Admin;
    impl Operator for Admin {
        fn permit(&self, name: &str, args: &[String], _: Option<&TenantId>) -> bool {
            name == "migrate" && (args.len() < 2 || args == ["--include-pending", "--preview"])
        }
        fn invoke(
            &self,
            _: String,
            _: Vec<String>,
        ) -> std::pin::Pin<
            Box<dyn Future<Output = Result<stero_tenancy::durable::console::CommandOutput>> + Send>,
        > {
            panic!("unexpected dispatch")
        }
    }
    let migration = || Migration {
        name: "audit_table",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE audit_table(id INTEGER)")
                    .statement()
                    .await?;
                Ok(())
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE audit_table").statement().await?;
                Ok(())
            })
        },
    };
    f.register("a").await?;
    let pending = f.pool.prepare().await?.unwrap();
    let service = FleetConsole::new(f.authority(), Arc::new(Admin)).with_migrations(
        f.pool.clone(),
        vec![migration()],
        vec![migration()],
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |s| {
            s.instance(service);
        })
        .with_commands(|cmd, _| {
            cmd.add::<FleetCommand>();
        })
        .create();
    app.command("tenancy:fleet migrate --central")
        .await
        .assert_successful()
        .assert_output_contains("central 1 changes");
    app.command("tenancy:fleet migrate --all -- --preview")
        .await
        .assert_successful()
        .assert_output_contains("a 1 changes");
    app.command("tenancy:fleet migrate --all")
        .await
        .assert_successful()
        .assert_output_contains("a 1 changes");
    app.command("tenancy:fleet migrate --all -- --preview")
        .await
        .assert_successful()
        .assert_output_contains("a 0 changes");
    assert!(
        f.pool
            .migrate_allocation(&pending, false, true, &[migration()])
            .await
            .is_err()
    );
    assert_eq!(
        f.pool
            .migrate_allocation(&pending, true, true, &[migration()])
            .await?
            .changes
            .len(),
        1
    );
    app.command("tenancy:fleet migrate --all -- --preview --include-pending")
        .await
        .assert_successful();
    app.command("tenancy:fleet migrate --all -- --include-pending")
        .await
        .assert_successful();
    assert!(
        f.pool
            .migrate_allocation(&pending, true, true, &[migration()])
            .await?
            .changes
            .is_empty()
    );
    assert!(f.registry.get(&pending).await?.is_none());
});

central_test!(
    ops_14_interrupted_pool_migration_keeps_allocation_fenced,
    f,
    {
        use stero_tenancy::database::maintenance::Migration;
        use stero_tenancy::persistent_registry::DatabaseOutcome;
        let migration = Migration {
            name: "interrupted",
            up: |_| Box::pin(std::future::pending()),
            down: |_| Box::pin(async { Ok(()) }),
        };
        let steps = [migration];
        let active = f.register("active").await?.revision().tenant_id().clone();
        let ready = f.pool.prepare().await?.unwrap();
        for id in [&active, &ready] {
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(300),
                    f.pool.migrate_allocation(id, true, false, &steps),
                )
                .await
                .is_err()
            );
            assert!(
                f.pool
                    .migrate_allocation(id, true, true, &steps)
                    .await
                    .is_err()
            );
        }
        assert!(
            f.registry
                .database_events(&active)
                .await?
                .iter()
                .any(|event| event.outcome == DatabaseOutcome::Pending)
        );
        assert!(!f.pool.migration_targets(true).await?.contains(&ready));

        use laravel::event::Event;
        use stero_tenancy::events::{
            CreatingDatabase, CreatingPendingTenant, DatabaseCreated, PendingTenantCreated,
            PendingTenantPulled, PullingPendingTenant,
        };
        let replayed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Application::configure()
            .replace_env(Env::default())
            .with_events({
                let replayed = replayed.clone();
                move |events, _| {
                    macro_rules! watch {
                    ($($kind:ident),+) => {$({
                        let log = replayed.clone();
                        events.listen(move |_: Event<$kind>| {
                            let log = log.clone();
                            async move { log.lock().unwrap().push(stringify!($kind)); }
                        });
                    })+};
                }
                    watch!(
                        CreatingDatabase,
                        DatabaseCreated,
                        CreatingPendingTenant,
                        PendingTenantCreated,
                        PullingPendingTenant,
                        PendingTenantPulled
                    );
                }
            })
            .create();
        let version = f.pool.allocation_version(&ready).await?;
        f.pool.recover_interrupted(&ready, version, 1).await?;
        app.scope(async || f.pool.retry_prepare(&ready).await)
            .await?;
        assert!(replayed.lock().unwrap().is_empty());
        assert!(f.pool.migration_targets(true).await?.contains(&ready));
        assert_eq!(
            f.registry
                .lifecycle_events(0)
                .await?
                .iter()
                .filter(|event| event.tenant == ready && event.kind == EventKind::StorageCreated)
                .count(),
            1
        );
        assert!(
            f.registry
                .database_events(&active)
                .await?
                .iter()
                .any(|event| event.outcome == DatabaseOutcome::Pending)
        );
    }
);

central_test!(fleet_lifecycle_commands_preserve_other_allocations, f, {
    use sha2::{Digest, Sha256};
    use stero_tenancy::{
        database::maintenance::{Migration, Seeder},
        durable::console::{CommandOutput, FleetConsole, Operator},
        persistent_registry::{DatabaseOperation, DatabaseOutcome},
    };
    struct Admin(Arc<AtomicBool>);
    impl Operator for Admin {
        fn permit(&self, name: &str, _: &[String], id: Option<&TenantId>) -> bool {
            id.is_some_and(|id| {
                name == "migrate" || id.as_str() == "a" || self.0.load(Ordering::SeqCst)
            })
        }
        fn invoke(
            &self,
            _: String,
            _: Vec<String>,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<CommandOutput>> + Send>> {
            panic!("built-in maintenance must not fall through")
        }
    }
    static FAIL_B: AtomicBool = AtomicBool::new(true);
    static FAIL_FIRST_MIGRATION_B: AtomicBool = AtomicBool::new(true);
    let a = f.register("a").await?;
    let b = f.register("b").await?;
    let path = |id: &TenantId| {
        let hash: String = Sha256::digest(id.canonical_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        f.dir.path().join("db").join(format!("{hash}.sqlite"))
    };
    let a_file = path(a.tenant_id());
    let b_file = path(b.tenant_id());
    let central_file = f.dir.path().join("central.sqlite");
    let db = |file: &std::path::Path, read_only| -> Result<laravel::db::Connection> {
        DatabaseManager::new(&Database::default(), ".").connect(ConnectionConfig::sqlite(
            SqliteOptions::new().filename(file).read_only(read_only),
        ))
    };
    let central = db(&central_file, false)?;
    central
        .query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT)")
        .statement()
        .await?;
    central
        .query("INSERT INTO records VALUES (1, 'central')")
        .statement()
        .await?;
    central.close().await;
    let read = async |file: &std::path::Path| -> Result<Option<String>> {
        // Read through a fixture-only writable handle, then close it so
        // SQLite can clean up the WAL/SHM sidecars. The pool deliberately
        // rejects leftover sidecars before offline maintenance.
        let conn = db(file, false)?;
        let exists = conn
            .query("SELECT count(*) FROM sqlite_schema WHERE name='records'")
            .scalar::<i64>()
            .await?
            == Some(1);
        let result = if exists {
            conn.query("SELECT marker FROM records WHERE id=1")
                .scalar::<String>()
                .await?
        } else {
            None
        };
        conn.close().await;
        Ok(result)
    };
    let policy = Arc::new(AtomicBool::new(false));
    #[cfg(feature = "postgres")]
    {
        use laravel::{
            config::database::{PostgresOptions, SslMode},
            str::Uuid,
        };
        use stero_tenancy::database::{PostgresProvisioner, ServerAllocation};

        let postgres = Arc::new(PostgresProvisioner::new(
            f.registry.clone(),
            PostgresOptions::new()
                .host("127.0.0.1")
                .username("postgres")
                .password("fixture-only")
                .database("fixture_control")
                .ssl_mode(SslMode::Disable),
            "fixture_",
            "",
            [ServerAllocation {
                tenant: a.tenant_id().clone(),
                database_component: "a".into(),
                runtime_role: "runtime_a".into(),
                allocation_id: Uuid::from_u128(1),
            }],
        )?);
        let console = || FleetConsole::new(f.authority(), Arc::new(Admin(policy.clone())));
        assert!(
            console()
                .with_migrations(f.pool.clone(), vec![], vec![])
                .with_postgres_lifecycle(postgres.clone(), vec![], vec![])
                .is_err()
        );
        let conflict = console()
            .with_postgres_lifecycle(postgres, vec![], vec![])?
            .with_migrations(f.pool.clone(), vec![], vec![]);
        let app = Application::configure()
            .replace_env(Env::default())
            .with_services(move |services| {
                services.instance(conflict);
            })
            .with_commands(|commands, _| {
                commands.add::<stero_tenancy::durable::console::FleetCommand>();
            })
            .create();
        app.command("tenancy:fleet migrate --tenant a -- --preview")
            .await
            .assert_failed();
    }
    let service = FleetConsole::new(f.authority(), Arc::new(Admin(policy.clone()))).with_lifecycle(
        f.pool.clone(),
        vec![Migration {
            name: "records",
            up: |tx| {
                Box::pin(async move {
                    tx.query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT)")
                        .statement()
                        .await?;
                    tx.query("INSERT INTO records SELECT 1, name FROM school")
                        .statement()
                        .await?;
                    if tx
                        .query("SELECT marker FROM records WHERE id=1")
                        .scalar::<String>()
                        .await?
                        .as_deref()
                        == Some("b")
                        && FAIL_FIRST_MIGRATION_B.swap(false, Ordering::SeqCst)
                    {
                        return Err(RegistryError::InvalidMetadata.into());
                    }
                    Ok(())
                })
            },
            down: |tx| {
                Box::pin(async move {
                    tx.query("DROP TABLE records").statement().await?;
                    Ok(())
                })
            },
        }],
        vec![Seeder {
            name: "marker",
            run: |tx| {
                Box::pin(async move {
                    let marker = tx
                        .query("SELECT marker FROM records WHERE id=1")
                        .scalar::<String>()
                        .await?;
                    tx.query("UPDATE records SET marker=marker || '-seeded'")
                        .statement()
                        .await?;
                    if marker.as_deref() == Some("b") && FAIL_B.swap(false, Ordering::SeqCst) {
                        return Err(RegistryError::InvalidMetadata.into());
                    }
                    Ok(())
                })
            },
        }],
        vec![],
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |s| {
            s.instance(service);
        })
        .with_providers(|providers| {
            providers.add(stero_tenancy::provider::TenancyConsoleProvider::default());
        })
        .create();
    let implicit = app.command("tenancy:migrate --preview").await;
    let explicit = app.command("tenancy:migrate --all --preview").await;
    implicit.assert_successful();
    explicit.assert_successful();
    assert_eq!(implicit.output(), explicit.output());
    app.command("tenancy:migrate")
        .await
        .assert_exit_code(1)
        .assert_output_contains("a 1 changes")
        .assert_output_contains("b migration failed");
    assert_eq!(read(&a_file).await?.as_deref(), Some("a"));
    assert_eq!(read(&b_file).await?, None);
    app.command("tenancy:migrate --all")
        .await
        .assert_successful()
        .assert_output_contains("a 0 changes")
        .assert_output_contains("b 1 changes");
    assert_eq!(read(&a_file).await?.as_deref(), Some("a"));
    assert_eq!(read(&b_file).await?.as_deref(), Some("b"));
    let before = (fs::read(&a_file)?, fs::read(&b_file)?);
    let receipts_before = f.registry.database_events(a.tenant_id()).await?.len();
    for invalid in [
        "tenancy:fleet rollback --tenant a",
        "tenancy:fleet fresh --tenant a",
        "tenancy:fleet fresh --tenant a -- --preview --confirm",
        "tenancy:fleet rollback --all -- --confirm",
        "tenancy:fleet rollback --tenant b -- --confirm",
        "tenancy:fleet fresh --tenant unknown -- --confirm",
        "tenancy:fleet seed --central",
        "tenancy:fleet seed --tenant a -- --include-pending",
        "tenancy:fleet seed --tenant a --tenant a",
    ] {
        app.command(invalid).await.assert_failed();
    }
    app.command("tenancy:fleet rollback --tenant a -- --preview")
        .await
        .assert_successful()
        .assert_output_contains("a rollback preview 1 changes");
    app.command("tenancy:fresh --tenant a --preview")
        .await
        .assert_successful()
        .assert_output_contains("a fresh preview 2 changes");
    app.command("tenancy:seed --tenant a --preview")
        .await
        .assert_successful()
        .assert_output_contains("a seed preview 1 changes");
    assert_eq!(before, (fs::read(&a_file)?, fs::read(&b_file)?));
    assert_eq!(
        f.registry.database_events(a.tenant_id()).await?.len(),
        receipts_before
    );
    app.command("tenancy:fleet rollback --tenant a -- --confirm")
        .await
        .assert_successful()
        .assert_output_contains("a rollback applied 1 changes");
    assert_eq!(read(&a_file).await?, None);
    assert_eq!(read(&b_file).await?.as_deref(), Some("b"));
    app.command("tenancy:fleet fresh --tenant a -- --confirm")
        .await
        .assert_successful();
    app.command("tenancy:fleet seed --tenant a")
        .await
        .assert_successful();
    app.command("tenancy:fleet seed --tenant a")
        .await
        .assert_successful()
        .assert_output_contains("a seed applied 0 changes");
    assert_eq!(read(&a_file).await?.as_deref(), Some("a-seeded"));
    app.command("tenancy:fleet fresh --tenant a -- --confirm")
        .await
        .assert_successful();
    assert_eq!(read(&a_file).await?.as_deref(), Some("a"));
    app.command("tenancy:fleet seed --tenant a")
        .await
        .assert_successful();
    assert_eq!(read(&b_file).await?.as_deref(), Some("b"));
    assert_eq!(read(&central_file).await?.as_deref(), Some("central"));
    let events = f.registry.database_events(a.tenant_id()).await?;
    for operation in [
        DatabaseOperation::Rollback,
        DatabaseOperation::Fresh,
        DatabaseOperation::Seed,
    ] {
        assert!(events.iter().any(
            |event| event.operation == operation && event.outcome == DatabaseOutcome::Succeeded
        ));
    }
    policy.store(true, Ordering::SeqCst);
    app.command("tenancy:seed --all")
        .await
        .assert_failed()
        .assert_output_contains("a seed applied 0 changes")
        .assert_output_contains("b seed failed");
    assert_eq!(read(&b_file).await?.as_deref(), Some("b"));
    app.command("tenancy:fleet seed --tenant b")
        .await
        .assert_successful();
    assert_eq!(read(&b_file).await?.as_deref(), Some("b-seeded"));
    assert_eq!(read(&a_file).await?.as_deref(), Some("a-seeded"));
    assert_eq!(read(&central_file).await?.as_deref(), Some("central"));
});

central_test!(ops_13_native_maintenance_links_refill, f, {
    use stero_tenancy::durable::console::{CommandOutput, FleetCommand, FleetConsole, Operator};
    struct Admin;
    impl Operator for Admin {
        fn permit(&self, name: &str, _: &[String], id: Option<&TenantId>) -> bool {
            matches!(name, "list" | "refill") || id.is_some_and(|id| id.as_str() == "a")
        }
        fn invoke(
            &self,
            _: String,
            _: Vec<String>,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<CommandOutput>> + Send>> {
            panic!("administrative actions must not fall through")
        }
    }
    let a = f.register("a").await?;
    let b = f.register("b").await?;
    let service = FleetConsole::new(f.authority(), Arc::new(Admin)).with_pool(f.pool.clone());
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |services| {
            services.instance(service);
        })
        .with_commands(|commands, _| {
            commands.add::<FleetCommand>();
        })
        .create();
    app.command("tenancy:fleet down --tenant b")
        .await
        .assert_failed();
    app.command("tenancy:fleet down --all")
        .await
        .assert_failed();
    app.command("tenancy:fleet down --tenant a")
        .await
        .assert_successful()
        .assert_output_contains("a down");
    assert!(f.registry.in_maintenance(a.tenant_id()).await?);
    assert!(!f.registry.in_maintenance(b.tenant_id()).await?);
    app.command("tenancy:fleet up --tenant a")
        .await
        .assert_successful();
    assert!(!f.registry.in_maintenance(a.tenant_id()).await?);
    app.command("tenancy:fleet link --tenant a")
        .await
        .assert_successful();
    app.command("tenancy:fleet refill --central")
        .await
        .assert_successful();
    app.command("tenancy:fleet list --all --status pending")
        .await
        .assert_successful()
        .assert_output_contains(" pending");
});

central_test!(db_30_preserve_and_confirm, f, {
    use stero_tenancy::database::maintenance::Migration;
    let a = f.register("a").await?;
    let b = f.register("b").await?;
    let dir = f.dir.path().join("db");
    let steps = [Migration {
        name: "central",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE settings(id INTEGER)")
                    .statement()
                    .await?;
                Ok(())
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE settings").statement().await?;
                Ok(())
            })
        },
    }];
    let simple = f
        .pool
        .preview_central_fresh(&steps)
        .await?
        .confirm(true, false)
        .await?;
    assert!(simple.removed.is_empty());
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    assert!(
        f.pool
            .preview_central_fresh(&steps)
            .await?
            .include_retired(vec![a.revision().clone()], |_| true)
            .await
            .is_err()
    );
    let retired = f.registry.retire(a.revision()).await?;
    let targets = vec![retired.revision().clone()];
    assert!(
        f.pool
            .preview_central_fresh(&steps)
            .await?
            .include_retired(targets.clone(), |_| false)
            .await
            .is_err()
    );
    assert!(
        f.pool
            .preview_central_fresh(&steps)
            .await?
            .include_retired(targets.clone(), |_| true)
            .await?
            .confirm(true, false)
            .await
            .is_err()
    );
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    let result = f
        .pool
        .preview_central_fresh(&steps)
        .await?
        .include_retired(targets, |_| true)
        .await?
        .confirm(true, true)
        .await?;
    assert_eq!(result.removed, [a.tenant_id().clone()]);
    assert_eq!(fs::read_dir(&dir)?.count(), 1);
    assert_eq!(
        f.pool.resolve("b").await?.unwrap().tenant_id(),
        b.tenant_id()
    );
});

central_test!(ten_11_failed_seed_isolated_then_retried, f, {
    f.template.fail_seed.store(true, Ordering::SeqCst);
    assert!(f.pool.prepare().await.is_err());
    let row = f
        .pool
        .pending(Some(PendingState::Failed), i64::MAX)
        .await?
        .remove(0);
    f.pool.retry_prepare(&row.id).await?;
    assert!(f.registry.get(&row.id).await?.is_none());
    f.issuer.activate(&row.id)?;
    assert!(f.authority().observe(&row.id).await.is_err());
    assert!(
        f.registry
            .create(&row.id, &TenantMetadata::default())
            .await
            .is_err()
    );
    let record = active(f.pool.claim(&signup("ada")).await?);
    assert_eq!(record.tenant_id(), &row.id);
    assert_eq!(record.metadata().properties()["color"], "blue");
    assert_eq!(record.metadata().properties()["name"], "ada");
    f.pool.rename(record.revision(), "new-name").await?;
    assert!(f.pool.resolve("ada").await?.is_none());
    assert_eq!(f.pool.resolve("new-name").await?.unwrap(), record);
    f.pool.catalog("new-name").await?;
});

central_test!(ten_12_two_writers_one_ready_and_fresh_fallback, f, {
    let id = f.pool.prepare().await?.unwrap();
    let registry = Arc::new(
        SqliteRegistry::open_sqlite(&f.issuer.verifier(), f.dir.path().join("central.sqlite"))
            .await?,
    );
    let other = open(&f.dir, registry, Template::default(), config()).await?;
    let (a, b) = (signup("a"), signup("b"));
    let (first, second) = tokio::join!(f.pool.claim(&a), other.claim(&b));
    let (first, second) = (active(first?), active(second?));
    assert_ne!(first.tenant_id(), second.tenant_id());
    assert_ne!(first.tenant_id() == &id, second.tenant_id() == &id);
    assert_eq!(active(other.claim(&a).await?), first);
    let mut conflict = signup("a");
    conflict.external = "different".into();
    assert!(other.claim(&conflict).await.is_err());
    let ready = f.pool.prepare().await?.unwrap();
    f.template.fail_claim.store(true, Ordering::SeqCst);
    assert!(f.pool.claim(&signup("c")).await.is_err());
    assert!(f.registry.get(&ready).await?.is_none());
    assert_eq!(active(other.claim(&signup("c")).await?).tenant_id(), &ready);
});

central_test!(ten_13_cutoff_filters_migrations_and_safe_prune, f, {
    assert_eq!(f.pool.replenish().await?, 2);
    assert_eq!(f.pool.replenish().await?, 0);
    let a = active(f.pool.claim(&signup("a")).await?);
    let row = f
        .pool
        .pending(Some(PendingState::Ready), i64::MAX)
        .await?
        .remove(0);
    assert_eq!(f.pool.pending_count(None, row.created_ms - 1).await?, 0);
    assert_eq!(f.pool.pending_count(None, row.created_ms).await?, 1);
    assert_eq!(
        f.pool.migration_targets(false).await?,
        vec![a.tenant_id().clone()]
    );
    assert_eq!(f.pool.migration_targets(true).await?.len(), 2);
    assert_eq!(
        f.pool.prune(row.created_ms, Purge::Preview).await?,
        vec![row.id.clone()]
    );
    assert_eq!(
        f.pool.prune(row.created_ms, Purge::Confirm).await?,
        vec![row.id]
    );
    assert!(f.pool.prune(i64::MAX, Purge::Confirm).await?.is_empty());
    assert_eq!(f.pool.resolve("a").await?.unwrap(), a);
});

central_test!(ten_13_prune_only_reports_physical_database_deletion, f, {
    use laravel::event::Event;
    use stero_tenancy::events::{CreatingDatabase, DatabaseDeleted};
    let deleted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let log = deleted.clone();
            move |events, _| {
                events.listen(async |_: Event<CreatingDatabase>| {
                    Err::<(), laravel::Error>(std::io::Error::other("deny provisioning").into())
                });
                events.listen(move |event: Event<DatabaseDeleted>| {
                    let log = log.clone();
                    async move {
                        log.lock().unwrap().push(event.tenant.clone());
                    }
                });
            }
        })
        .create();
    assert!(app.scope(async || f.pool.prepare().await).await.is_err());
    assert_eq!(fs::read_dir(f.dir.path().join("db"))?.count(), 0);
    let vetoed = f.pool.pending(Some(PendingState::Failed), i64::MAX).await?;
    assert_eq!(vetoed.len(), 1);
    // A seed failure, unlike a veto, leaves an owned file to remove.
    f.template.fail_seed.store(true, Ordering::SeqCst);
    assert!(f.pool.prepare().await.is_err());
    assert_eq!(fs::read_dir(f.dir.path().join("db"))?.count(), 1);
    let pruned = app
        .scope(async || f.pool.prune(i64::MAX, Purge::Confirm).await)
        .await?;
    assert_eq!(pruned.len(), 2);
    assert!(pruned.contains(&vetoed[0].id));
    let seeded = pruned.into_iter().find(|id| id != &vetoed[0].id).unwrap();
    assert_eq!(*deleted.lock().unwrap(), [seeded]);
    let history = f.registry.lifecycle_events(0).await?;
    assert!(!history.iter().any(|event| event.tenant == vetoed[0].id
        && matches!(
            event.kind,
            EventKind::StorageCreated | EventKind::StorageDeleted
        )));
    assert!(
        history
            .iter()
            .any(|event| event.tenant == vetoed[0].id && event.kind == EventKind::Purged)
    );
    assert_eq!(fs::read_dir(f.dir.path().join("db"))?.count(), 0);
    assert!(f.pool.pending(None, i64::MAX).await?.is_empty());
});

central_test!(ten_13_failed_seed_can_be_pruned, f, {
    let ready = f.pool.prepare().await?.unwrap();
    f.template.fail_seed.store(true, Ordering::SeqCst);
    assert!(f.pool.prepare().await.is_err());
    let failed = f.pool.pending(Some(PendingState::Failed), i64::MAX).await?;
    assert_eq!(failed.len(), 1);
    assert!(f.registry.get(&failed[0].id).await?.is_none());
    let before = failed[0].created_ms;
    // Give the ready sibling a distinct fate by claiming it before pruning.
    let active = active(f.pool.claim(&signup("active")).await?);
    assert_eq!(active.tenant_id(), &ready);
    assert_eq!(
        f.pool.prune(before, Purge::Preview).await?,
        vec![failed[0].id.clone()]
    );
    assert_eq!(
        f.pool.prune(before, Purge::Confirm).await?,
        vec![failed[0].id.clone()]
    );
    assert!(f.pool.prune(i64::MAX, Purge::Confirm).await?.is_empty());
    assert_eq!(fs::read_dir(f.dir.path().join("db"))?.count(), 1);
    f.issuer.activate(active.tenant_id())?;
    f.pool.catalog("active").await?;
});

#[tokio::test]
async fn ten_11_native_refill_and_isolated_queued_pool() -> Result<()> {
    let f = Fixture::new().await?;
    let queue = run_central(f.issuer.grant_central()?, async {
        let mut c = config();
        c.region = "eu".into();
        assert!(
            open(&f.dir, f.registry.clone(), Template::default(), c.clone())
                .await
                .is_err()
        );
        c.name = "basic-eu".into();
        c.fallback = Fallback::Queue;
        let queue = Arc::new(open(&f.dir, f.registry.clone(), Template::default(), c).await?);
        assert!(matches!(
            queue.claim(&signup("a")).await?,
            Claim::Pending(_)
        ));
        assert!(queue.resolve("a").await?.is_none());
        Ok::<_, laravel::Error>(queue)
    })
    .await??;
    let issuer = f.issuer.clone();
    let scheduled = queue.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_schedule(move |schedule, _| scheduled.schedule(schedule, issuer).unwrap())
        .create();
    app.command("schedule:run").await.assert_successful();
    run_central(f.issuer.grant_central()?, async {
        assert!(queue.resolve("a").await?.is_some());
        assert!(f.pool.resolve("a").await?.is_none());
        assert_eq!(
            queue
                .pending_count(Some(PendingState::Ready), i64::MAX)
                .await?,
            2
        );
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn ten_14_bypass_revision_expiry_and_replay() -> Result<()> {
    let f = Fixture::new().await?;
    let (row, token, expired) = run_central(f.issuer.grant_central()?, async {
        let a = f.register("a").await?;
        let b = f.register("b").await?;
        let row = f.registry.set_maintenance(a.revision(), true).await?;
        assert!(f.registry.in_maintenance(a.tenant_id()).await?);
        assert!(!f.registry.in_maintenance(b.tenant_id()).await?);
        assert!(
            f.registry
                .maintenance_bypass(a.revision(), Duration::from_secs(1))
                .await
                .is_err()
        );
        let token = f
            .registry
            .maintenance_bypass(row.revision(), Duration::from_secs(60))
            .await?;
        let expired = f
            .registry
            .maintenance_bypass(row.revision(), Duration::from_millis(1))
            .await?;
        Ok::<_, laravel::Error>((row, token, expired))
    })
    .await??;
    tokio::time::sleep(Duration::from_millis(5)).await;
    for (secret, allowed) in [
        ("wrong", false),
        (expired.as_str(), false),
        (&token, true),
        (&token, false),
    ] {
        let grant = run_central(f.issuer.grant_central()?, async {
            let auth = f.authority();
            Ok::<_, laravel::Error>(auth.authorize(auth.observe(row.tenant_id()).await?)?)
        })
        .await??;
        assert_eq!(
            run_durable_tenant(grant.with_maintenance_bypass(secret), async { Ok(()) })
                .await
                .is_ok(),
            allowed
        );
    }
    run_central(f.issuer.grant_central()?, async {
        let normal = f.registry.set_maintenance(row.revision(), false).await?;
        assert!(!f.registry.in_maintenance(normal.tenant_id()).await?);
        assert!(
            f.registry
                .maintenance_bypass(normal.revision(), Duration::from_secs(1))
                .await
                .is_err()
        );
        let events = f.registry.lifecycle_events(0).await?;
        assert_eq!(
            events
                .iter()
                .rev()
                .take(2)
                .map(|e| e.kind)
                .collect::<Vec<_>>(),
            vec![EventKind::MaintenanceOff, EventKind::MaintenanceOn]
        );
        Ok(())
    })
    .await?
}

struct Policy;
impl TenantAuthorizer for Policy {
    async fn allows(&self, r: &Request, _: &TenantId) -> Result<bool> {
        Ok(r.header("x-user") == Some("member"))
    }
}

#[tokio::test]
async fn feat_11_route_requires_membership_and_single_use_bypass() -> Result<()> {
    let f = Fixture::new().await?;
    let token = run_central(f.issuer.grant_central()?, async {
        let a = f.register("a").await?;
        f.register("b").await?;
        let row = f.registry.set_maintenance(a.revision(), true).await?;
        f.registry
            .maintenance_bypass(row.revision(), Duration::from_secs(60))
            .await
    })
    .await??;
    let authority = f.authority();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(
                        ResolveDurableTenant::new(authority, Policy).allow_maintenance_bypass(),
                    )
                    .group(|router| {
                        router.get("/records", || async { "ok" });
                    });
            });
        })
        .create();
    let url = "/schools/a/records";
    app.get(url)
        .header("x-user", "member")
        .await
        .assert_status(503);
    app.get("/schools/b/records")
        .header("x-user", "member")
        .await
        .assert_ok();
    app.get(url)
        .header("x-tenancy-bypass", &token)
        .await
        .assert_not_found();
    for status in [200, 503] {
        app.get(url)
            .header("x-user", "member")
            .header("x-tenancy-bypass", &token)
            .await
            .assert_status(status);
    }
    Ok(())
}

#[tokio::test]
async fn feat_11_concealed_routes_deny_disabled_and_expired_bypass() -> Result<()> {
    let f = Fixture::new().await?;
    let (token, expired) = run_central(f.issuer.grant_central()?, async {
        let a = f.register("a").await?;
        f.register("b").await?;
        let row = f.registry.set_maintenance(a.revision(), true).await?;
        let token = f
            .registry
            .maintenance_bypass(row.revision(), Duration::from_secs(60))
            .await?;
        let expired = f
            .registry
            .maintenance_bypass(row.revision(), Duration::from_millis(1))
            .await?;
        Ok::<_, laravel::Error>((token, expired))
    })
    .await??;
    tokio::time::sleep(Duration::from_millis(5)).await;

    for enabled in [false, true] {
        let middleware = ResolveDurableTenant::new(f.authority(), Policy).conceal_maintenance();
        let middleware = if enabled {
            middleware.allow_maintenance_bypass()
        } else {
            middleware
        };
        let app = Application::configure()
            .replace_env(Env::default())
            .with_routing(move |routing, _| {
                routing.routes(move |router| {
                    router
                        .prefix("/schools/{tenant}")
                        .middleware(middleware)
                        .group(|router| {
                            router.get("/records", |request: Request| async move {
                                assert!(request.header("x-tenancy-bypass").is_none());
                                stero_tenancy::current_tenant().unwrap().as_str().to_owned()
                            });
                        });
                });
            })
            .create();
        let url = "/schools/a/records";
        app.get(url)
            .header("x-user", "member")
            .await
            .assert_not_found();
        app.get("/schools/b/records")
            .header("x-user", "member")
            .await
            .assert_ok();
        for value in ["malformed", expired.as_str()] {
            app.get(url)
                .header("x-user", "member")
                .header("x-tenancy-bypass", value)
                .await
                .assert_not_found();
        }
        app.get(url)
            .header("x-user", "member")
            .header("x-tenancy-bypass", &token)
            .await
            .assert_status(if enabled { 200 } else { 404 });
    }
    Ok(())
}

central_test!(ten_15_retention_partial_retry_and_tombstone, f, {
    let a = f.register("a").await?;
    let b = f.register("b").await?;
    let dir = f.dir.path().join("db");
    assert!(
        f.pool
            .purge_retired(a.revision(), Purge::Confirm)
            .await
            .is_err()
    );
    let retired = f.registry.retire(a.revision()).await?;
    assert!(f.registry.resolve_domain("a.example.test").await?.is_none());
    assert!(f.pool.resolve("a").await?.is_none());
    f.pool
        .purge_retired(retired.revision(), Purge::Preview)
        .await?;
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    let marker = f
        .dir
        .path()
        .join("disk/tenant")
        .join(hex_id(a.tenant_id()))
        .join("objects/foreign");
    std::os::unix::fs::symlink(&dir, &marker)?;
    assert!(
        f.pool
            .purge_retired(retired.revision(), Purge::Confirm)
            .await
            .is_err()
    );
    assert_eq!(fs::read_dir(&dir)?.count(), 1);
    fs::remove_file(&marker)?;
    for _ in 0..2 {
        f.pool
            .purge_retired(retired.revision(), Purge::Confirm)
            .await?;
    }
    assert!(!marker.parent().unwrap().exists());
    assert!(
        f.pool
            .create_with_id(&signup("new"), a.tenant_id())
            .await
            .is_err()
    );
    assert_eq!(f.pool.resolve("b").await?.unwrap(), b);
    f.pool.catalog("b").await?;
});

fn hex_id(id: &TenantId) -> String {
    id.canonical_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

central_test!(
    ten_15_res_08_recovers_disk_removal_after_moving_the_owner_marker,
    f,
    {
        let sibling = f.register("sibling").await?;
        let root = f.dir.path().join("disk/tenant");
        for (name, leaf_removed) in [("with-leaf", false), ("without-leaf", true)] {
            let record = f.register(name).await?;
            let retired = f.registry.retire(record.revision()).await?;
            let leaf = hex_id(record.tenant_id());
            let path = root.join(&leaf);
            let receipt = root.join(format!(".purge-{leaf}"));
            fs::remove_dir(path.join("objects"))?;
            fs::rename(path.join(".owner"), &receipt)?;
            if leaf_removed {
                fs::remove_dir(&path)?;
            }
            for _ in 0..2 {
                f.pool
                    .purge_retired(retired.revision(), Purge::Confirm)
                    .await?;
            }
            assert!(!receipt.exists());
            assert!(!path.exists());
        }
        assert!(
            root.join(hex_id(sibling.tenant_id()))
                .join("objects")
                .is_dir()
        );
    }
);

central_test!(res_08_links_reject_foreign_targets_and_clean_only_a, f, {
    let a = f.pool.prepare().await?.unwrap();
    let b = f.pool.prepare().await?.unwrap();
    let root = f.dir.path().join("disk/tenant");
    f.pool.set_link(&a, true).await?;
    let link = fs::read_dir(root.join("links"))?.next().unwrap()?.path();
    assert_eq!(link.canonicalize()?, root.join(hex_id(&a)).join("objects"));
    fs::remove_file(&link)?;
    std::os::unix::fs::symlink(root.join(hex_id(&b)).join("objects"), &link)?;
    assert!(f.pool.set_link(&a, false).await.is_err());
    assert!(f.pool.set_link(&a, true).await.is_err());
    assert!(link.is_symlink());
    fs::remove_file(&link)?;
    f.pool.set_link(&a, true).await?;
    f.pool.set_link(&a, false).await?;
    f.pool.set_link(&a, false).await?;
    assert!(!link.is_symlink());
    assert!(root.join(hex_id(&b)).join("objects").is_dir());
});

central_test!(
    ctx_12_laravel_activation_veto_replay_and_mandatory_cleanup,
    f,
    {
        use laravel::event::Event;
        use stero_tenancy::events::*;
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let reject = Arc::new(AtomicBool::new(true));
        let app = Application::configure()
            .replace_env(Env::default())
            .with_events({
                let log = log.clone();
                let reject = reject.clone();
                move |events, _| {
                    macro_rules! observe {
                ($($kind:ident),+) => {$({
                    let log = log.clone();
                    events.listen(move |_: Event<$kind>| {
                        let log = log.clone();
                        async move { log.lock().unwrap().push(stringify!($kind)); }
                    });
                })+};
            }
                    observe!(
                        CreatingPendingTenant,
                        PendingTenantCreated,
                        PullingPendingTenant,
                        PendingTenantPulled,
                        SavingTenant,
                        CreatingTenant,
                        TenantCreated,
                        TenantSaved,
                        SavingDomain,
                        CreatingDomain,
                        DomainCreated,
                        DomainSaved,
                        CreatingDatabase,
                        DatabaseCreated,
                        DeletingDatabase,
                        DatabaseDeleted,
                        TenantMaintenanceModeEnabled,
                        TenantMaintenanceModeDisabled,
                        CreatingStorageSymlink,
                        StorageSymlinkCreated,
                        RemovingStorageSymlink,
                        StorageSymlinkRemoved
                    );
                    events.listen(move |event: Event<CreatingDomain>| {
                        let reject = reject.clone();
                        async move {
                            assert_eq!(event.name, "ada.example.test");
                            assert!(event.before.is_none());
                            assert!(event.after.as_ref().unwrap().primary);
                            if reject.swap(false, Ordering::SeqCst) {
                                return Err(std::io::Error::other("reject activation").into());
                            }
                            Ok::<_, laravel::Error>(())
                        }
                    });
                    events.listen(async |_: Event<RemovingStorageSymlink>| -> Result<()> {
                        Err(std::io::Error::other("cleanup must continue").into())
                    });
                    events.listen(async |_: Event<DomainCreated>| -> Result<()> {
                        Err(std::io::Error::other("already committed").into())
                    });
                }
            })
            .create();
        let take = || std::mem::take(&mut *log.lock().unwrap());
        app.scope(async || {
            let id = f.pool.prepare().await?.unwrap();
            assert_eq!(
                take(),
                [
                    "CreatingPendingTenant",
                    "CreatingDatabase",
                    "DatabaseCreated",
                    "PendingTenantCreated"
                ]
            );
            let mut request = signup("ada");
            request.domain = Some("ADA.example.test".into());
            f.template.fail_claim.store(true, Ordering::SeqCst);
            assert!(f.pool.claim(&request).await.is_err());
            assert!(f.template.fail_claim.swap(false, Ordering::SeqCst));
            assert!(f.registry.get(&id).await?.is_none());
            assert!(f.pool.resolve("ada").await?.is_none());
            assert_eq!(
                take(),
                [
                    "PullingPendingTenant",
                    "SavingTenant",
                    "CreatingTenant",
                    "SavingDomain",
                    "CreatingDomain"
                ]
            );
            let active_row = active(f.pool.claim(&request).await?);
            assert_eq!(active_row.tenant_id(), &id);
            assert_eq!(
                take(),
                [
                    "PullingPendingTenant",
                    "SavingTenant",
                    "CreatingTenant",
                    "SavingDomain",
                    "CreatingDomain",
                    "TenantCreated",
                    "TenantSaved",
                    "DomainCreated",
                    "DomainSaved",
                    "PendingTenantPulled"
                ]
            );
            assert_eq!(active(f.pool.claim(&request).await?), active_row);
            assert!(take().is_empty());
            let down = f
                .registry
                .set_maintenance(active_row.revision(), true)
                .await?;
            f.registry.set_maintenance(down.revision(), true).await?;
            let up = f.registry.set_maintenance(down.revision(), false).await?;
            assert_eq!(
                take(),
                [
                    "TenantMaintenanceModeEnabled",
                    "TenantMaintenanceModeDisabled"
                ]
            );
            f.pool.set_link(&id, true).await?;
            f.pool.set_link(&id, true).await?;
            assert_eq!(take(), ["CreatingStorageSymlink", "StorageSymlinkCreated"]);
            let link = fs::read_dir(f.dir.path().join("disk/tenant/links"))?
                .next()
                .unwrap()?
                .path();
            fs::remove_file(&link)?;
            f.pool.set_link(&id, true).await?;
            assert!(link.is_symlink());
            assert_eq!(take(), ["CreatingStorageSymlink", "StorageSymlinkCreated"]);
            assert!(f.pool.set_link(&id, false).await.is_err());
            assert!(link.is_symlink());
            assert_eq!(take(), ["RemovingStorageSymlink"]);
            fs::remove_file(&link)?;
            f.pool.set_link(&id, true).await?;
            assert_eq!(take(), ["CreatingStorageSymlink", "StorageSymlinkCreated"]);
            let retired = f.registry.retire(up.revision()).await?;
            assert!(take().is_empty());
            f.pool
                .purge_retired(retired.revision(), Purge::Preview)
                .await?;
            assert!(take().is_empty());
            for _ in 0..2 {
                f.pool
                    .purge_retired(retired.revision(), Purge::Confirm)
                    .await?;
            }
            assert_eq!(
                take(),
                [
                    "DeletingDatabase",
                    "RemovingStorageSymlink",
                    "StorageSymlinkRemoved",
                    "DatabaseDeleted"
                ]
            );
            Ok::<_, laravel::Error>(())
        })
        .await?;
    }
);

central_test!(ctx_12_fresh_activation_veto_leaves_storage_uncreated, f, {
    use laravel::event::Event;
    use stero_tenancy::events::{CreatingDomain, DatabaseCreated, DomainCreated, TenantCreated};

    let reject = Arc::new(AtomicBool::new(true));
    let completions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let completions = completions.clone();
            move |events, _| {
                events.listen(move |_: Event<CreatingDomain>| {
                    let reject = reject.clone();
                    async move {
                        if reject.swap(false, Ordering::SeqCst) {
                            return Err(std::io::Error::other("reject fresh activation").into());
                        }
                        Ok::<_, laravel::Error>(())
                    }
                });
                macro_rules! observe {
                    ($($event:ident),+) => {$({
                        let completions = completions.clone();
                        events.listen(move |_: Event<$event>| {
                            let completions = completions.clone();
                            async move { completions.lock().unwrap().push(stringify!($event)); }
                        });
                    })+};
                }
                observe!(DatabaseCreated, TenantCreated, DomainCreated);
            }
        })
        .create();
    app.scope(async || {
        let id = "fresh".parse()?;
        let request = signup("fresh");
        let error = f.pool.create_with_id(&request, &id).await.err().unwrap();
        assert_eq!(error.to_string(), "reject fresh activation");
        assert!(f.registry.get(&id).await?.is_none());
        assert!(
            f.registry
                .resolve_domain("fresh.example.test")
                .await?
                .is_none()
        );
        assert_eq!(fs::read_dir(f.dir.path().join("db"))?.count(), 0);
        assert!(!f.dir.path().join("disk/tenant").join(hex_id(&id)).exists());
        assert!(completions.lock().unwrap().is_empty());
        let row = active(f.pool.create_with_id(&request, &id).await?);
        assert_eq!(active(f.pool.create_with_id(&request, &id).await?), row);
        assert_eq!(
            *completions.lock().unwrap(),
            ["TenantCreated", "DomainCreated", "DatabaseCreated"]
        );
        Ok::<_, laravel::Error>(())
    })
    .await?;
});

central_test!(ctx_11_confirmed_maintenance_events_match_receipts, f, {
    use laravel::event::Event;
    use stero_tenancy::{
        database::maintenance::{Migration, Mode, Operation, Seeder},
        events::*,
    };
    let a = f.register("a").await?;
    let b = f.register("b").await?;
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let veto = Arc::new(AtomicBool::new(true));
    let app = Application::configure().replace_env(Env::default()).with_events({
        let log = log.clone();
        move |events, _| {
            events.listen(move |_: Event<MigratingDatabase>| {
                let veto = veto.clone();
                async move {
                    if veto.swap(false, Ordering::SeqCst) {
                        return Err(std::io::Error::other("veto").into());
                    }
                    Ok::<_, laravel::Error>(())
                }
            });
            macro_rules! observe {
                ($($kind:ident),+) => {$({
                    let log = log.clone();
                    events.listen_at_dispatch(move |event: Event<$kind>| {
                        let log = log.clone();
                        async move { log.lock().unwrap().push((stringify!($kind), event.tenant.clone(), event.target)); }
                    });
                })+};
            }
            observe!(DatabaseMigrated, DatabaseSeeded, DatabaseRolledBack);
        }
    }).create();
    let steps = [Migration {
        name: "school_records",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE records(id INTEGER)")
                    .statement()
                    .await?;
                Ok(())
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE records").statement().await?;
                Ok(())
            })
        },
    }];
    let seeds = [Seeder {
        name: "first",
        run: |tx| {
            Box::pin(async move {
                tx.query("INSERT INTO records VALUES(1)")
                    .statement()
                    .await?;
                Ok(())
            })
        },
    }];
    let apply = async |operation, mode| {
        f.pool
            .maintain_allocation(a.tenant_id(), false, &steps, &seeds, operation, mode)
            .await
    };
    app.scope(async || {
        apply(Operation::Migrate, Mode::Preview).await?;
        assert!(apply(Operation::Migrate, Mode::Apply).await.is_err());
        assert!(f.registry.database_events(a.tenant_id()).await?.is_empty());
        for operation in [Operation::Migrate, Operation::Seed] {
            assert_eq!(apply(operation, Mode::Apply).await?.changes.len(), 1);
            assert!(apply(operation, Mode::Apply).await?.changes.is_empty());
        }
        apply(Operation::RollbackLast, Mode::ConfirmDestructive).await?;
        let receipts = f.registry.database_events(a.tenant_id()).await?;
        assert_eq!(receipts.len(), 5);
        assert!(f.registry.database_events(b.tenant_id()).await?.is_empty());
        let expected = |kind, i: usize| {
            (
                kind,
                a.tenant_id().clone(),
                DatabaseTarget::Registered {
                    revision: a.revision().number(),
                    operation_id: Some(receipts[i].operation_id),
                },
            )
        };
        assert_eq!(
            *log.lock().unwrap(),
            [
                expected("DatabaseMigrated", 0),
                expected("DatabaseSeeded", 2),
                expected("DatabaseRolledBack", 4)
            ]
        );
        Ok::<_, laravel::Error>(())
    })
    .await?;
});

central_test!(ctx_12_only_committed_transitions_are_reported, f, {
    let id = f.pool.prepare().await?.unwrap();
    f.pool.set_link(&id, true).await?;
    f.pool.set_link(&id, true).await?;
    f.pool.set_link(&id, false).await?;
    f.template.fail_claim.store(true, Ordering::SeqCst);
    assert!(f.pool.claim(&signup("ada")).await.is_err());
    let before = f.registry.lifecycle_events(0).await?;
    use EventKind::*;
    assert_eq!(
        before.iter().map(|e| e.kind).collect::<Vec<_>>(),
        vec![
            Preparing,
            StorageCreated,
            Ready,
            Linked,
            Unlinked,
            Claiming,
            Failed
        ]
    );
    let a = active(f.pool.claim(&signup("ada")).await?);
    f.pool.claim(&signup("ada")).await?;
    let a = f.registry.set_maintenance(a.revision(), true).await?;
    let retired = f.registry.retire(a.revision()).await?;
    f.pool
        .purge_retired(retired.revision(), Purge::Confirm)
        .await?;
    let after = f
        .registry
        .lifecycle_events(before.last().unwrap().sequence)
        .await?;
    assert!(after.iter().all(|e| e.tenant == id));
    assert_eq!(
        after.iter().map(|e| e.kind).collect::<Vec<_>>(),
        vec![
            Preparing,
            Activated,
            MaintenanceOn,
            Retired,
            Purging,
            StorageDeleted,
            Purged
        ]
    );
});

central_test!(
    ctx_12_reconciles_link_after_journal_rollback_before_purge,
    f,
    {
        let a = f.register("a").await?;
        let manager = DatabaseManager::new(&Database::default(), f.dir.path());
        manager.add_connection(
            "fixture",
            ConnectionConfig::sqlite(
                SqliteOptions::new().filename(f.dir.path().join("central.sqlite")),
            ),
        );
        let connection = manager.connection("fixture")?;
        use laravel::event::Event;
        use stero_tenancy::events::{StorageSymlinkCreated, StorageSymlinkRemoved};
        let notifications = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Application::configure()
            .replace_env(Env::default())
            .with_events({
                let created = notifications.clone();
                let removed = notifications.clone();
                move |events, _| {
                    events.listen(move |_: Event<StorageSymlinkCreated>| {
                        let log = created.clone();
                        async move {
                            log.lock().unwrap().push("created");
                        }
                    });
                    events.listen(move |_: Event<StorageSymlinkRemoved>| {
                        let log = removed.clone();
                        async move {
                            log.lock().unwrap().push("removed");
                        }
                    });
                }
            })
            .create();
        connection
            .query(
                "CREATE TRIGGER fail_link_event BEFORE INSERT ON tenancy_lifecycle
        WHEN NEW.kind='Linked' BEGIN SELECT RAISE(ABORT, 'journal unavailable'); END",
            )
            .statement()
            .await?;
        assert!(
            app.scope(async || f.pool.set_link(a.tenant_id(), true).await)
                .await
                .is_err()
        );
        assert!(notifications.lock().unwrap().is_empty());
        let root = f.dir.path().join("disk/tenant/links");
        let link = fs::read_dir(&root)?.next().unwrap()?.path();
        assert!(link.is_symlink());
        assert!(
            !f.registry
                .lifecycle_events(0)
                .await?
                .iter()
                .any(|event| event.kind == EventKind::Linked)
        );
        connection
            .query("DROP TRIGGER fail_link_event")
            .statement()
            .await?;
        let retired = f.registry.retire(a.revision()).await?;
        app.scope(async || {
            for _ in 0..2 {
                f.pool
                    .purge_retired(retired.revision(), Purge::Confirm)
                    .await?;
            }
            Ok::<_, laravel::Error>(())
        })
        .await?;
        assert_eq!(*notifications.lock().unwrap(), ["created", "removed"]);
        assert!(!link.is_symlink());
        let link_events: Vec<_> = f
            .registry
            .lifecycle_events(0)
            .await?
            .into_iter()
            .filter(|event| matches!(event.kind, EventKind::Linked | EventKind::Unlinked))
            .map(|event| (event.tenant, event.kind))
            .collect();
        assert_eq!(
            link_events,
            [
                (a.tenant_id().clone(), EventKind::Linked),
                (a.tenant_id().clone(), EventKind::Unlinked)
            ]
        );
    }
);

central_test!(ten_12_reject_wait_and_instant_only_modes, f, {
    for (name, fallback) in [
        ("deny", Fallback::Reject),
        ("wait", Fallback::Wait(Duration::from_millis(30))),
    ] {
        let c = PoolConfig {
            name: name.into(),
            fallback,
            ..config()
        };
        let pool = open(&f.dir, f.registry.clone(), Template::default(), c).await?;
        assert!(pool.claim(&signup(name)).await.is_err());
        assert_eq!(pool.pending_count(None, i64::MAX).await?, 0);
        let id = pool.prepare().await?.unwrap();
        assert_eq!(active(pool.claim(&signup(name)).await?).tenant_id(), &id);
    }
    let c = PoolConfig {
        name: "direct".into(),
        minimum: 0,
        target: 0,
        ..config()
    };
    let pool = open(&f.dir, f.registry.clone(), Template::default(), c).await?;
    assert!(pool.prepare().await?.is_none());
    assert!(active(pool.claim(&signup("new")).await?).is_active());
});

#[tokio::test]
async fn ten_15_live_worker_blocks_permanent_deletion() -> Result<()> {
    let f = Fixture::new().await?;
    let (a, grant) = run_central(f.issuer.grant_central()?, async {
        let a = f.register("a").await?;
        let auth = f.authority();
        let grant = auth.authorize(auth.observe_record(&a).await?)?;
        Ok::<_, laravel::Error>((a, grant))
    })
    .await??;
    run_durable_tenant(grant, async { Ok(()) }).await?;
    run_central(f.issuer.grant_central()?, async {
        let retired = f.registry.retire(a.revision()).await?;
        assert!(
            f.pool
                .purge_retired(retired.revision(), Purge::Confirm)
                .await
                .is_err()
        );
        assert_eq!(fs::read_dir(f.dir.path().join("db"))?.count(), 1);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn ten_11_requires_central_access() -> Result<()> {
    let f = Fixture::new().await?;
    assert!(f.pool.prepare().await.is_err());
    assert!(f.pool.claim(&signup("a")).await.is_err());
    assert!(f.pool.pending(None, i64::MAX).await.is_err());
    assert!(f.registry.lifecycle_events(0).await.is_err());
    assert_eq!(fs::read_dir(f.dir.path().join("db"))?.count(), 0);
    Ok(())
}
