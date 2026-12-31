use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use laravel::db::{self, DatabaseManager};
use laravel::http::Request;
use laravel::testing::MakesHttpRequests;
use laravel::{
    Application,
    config::{
        Env,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    event::Event,
};
use stero_tenancy::{
    Authority, ScopeError, TenantId, current_tenant,
    database::{TenantConnection, TenantDatabases},
    durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant},
    events::{
        EndingTenancy, InitializingTenancy, RevertedToCentralContext, RevertingToCentralContext,
        TenancyEnded, TenancyInitialized,
    },
    http::{ResolveDurableTenant, TenantAuthorizer},
    persistent_registry::{DrainStatus, RegistryError, SqliteRegistry, TenantMetadata},
    run_central, run_tenant,
};
use tokio::sync::oneshot;

type Mapping = Vec<(TenantId, String, PathBuf)>;

fn fixture_connection(path: &Path) -> laravel::Result<db::Connection> {
    let manager = DatabaseManager::new(&Database::default(), ".");
    manager.add_connection(
        "fixture",
        ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
    );
    manager.connection("fixture")
}

struct Node {
    issuer: Authority,
    registry: Arc<SqliteRegistry>,
}

impl Node {
    async fn open(path: &Path, ids: &[TenantId], create: bool) -> Self {
        let issuer = Authority::new();
        for id in ids {
            issuer.activate(id).unwrap();
        }
        let registry = run_central(issuer.grant_central().unwrap(), async {
            if create {
                SqliteRegistry::create_sqlite(&issuer.verifier(), path).await
            } else {
                SqliteRegistry::open_sqlite(&issuer.verifier(), path).await
            }
        })
        .await
        .unwrap()
        .unwrap();
        Self {
            issuer,
            registry: Arc::new(registry),
        }
    }

    fn authority(&self) -> DurableAuthority {
        DurableAuthority::new(self.issuer.clone(), self.registry.clone()).unwrap()
    }

    async fn grant(&self, id: &TenantId) -> DurableTenantGrant {
        run_central(self.issuer.grant_central().unwrap(), async {
            let authority = self.authority();
            let candidate = authority.observe(id).await.unwrap();
            authority.authorize(candidate).unwrap()
        })
        .await
        .unwrap()
    }

    async fn rotate(&self, id: &TenantId) {
        run_central(self.issuer.grant_central().unwrap(), async {
            let record = self.registry.get(id).await.unwrap().unwrap();
            self.registry.rotate(record.revision()).await.unwrap();
        })
        .await
        .unwrap();
    }

    async fn drain(&self, id: &TenantId) -> DrainStatus {
        run_central(
            self.issuer.grant_central().unwrap(),
            self.registry.drain_status(id),
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn catalog(&self, mappings: &Mapping) -> Arc<TenantDatabases> {
        Arc::new(
            run_central(
                self.issuer.grant_central().unwrap(),
                TenantDatabases::sqlite_durable_writable(self.registry.clone(), mappings.clone()),
            )
            .await
            .unwrap()
            .unwrap(),
        )
    }
}

struct Fixture {
    first: Node,
    second: Node,
    ids: [TenantId; 2],
    mappings: Mapping,
    directory: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let central = directory.path().join("central.sqlite");
        let ids = ["school-a".parse().unwrap(), "school-b".parse().unwrap()];
        let first = Node::open(&central, &ids, true).await;
        run_central(first.issuer.grant_central().unwrap(), async {
            for id in &ids {
                first
                    .registry
                    .create(id, &TenantMetadata::default())
                    .await
                    .unwrap();
            }
        })
        .await
        .unwrap();
        let second = Node::open(&central, &ids, false).await;
        let seed = DatabaseManager::new(&Database::default(), directory.path());
        let mut mappings = Vec::new();
        for (id, name, marker) in [(&ids[0], "db-a", "A"), (&ids[1], "db-b", "B")] {
            let path = directory.path().join(format!("{name}.sqlite"));
            seed.add_connection(
                name,
                ConnectionConfig::sqlite(
                    SqliteOptions::new().filename(&path).create_if_missing(true),
                ),
            );
            let conn = seed.connection(name).unwrap();
            conn.query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
                .statement()
                .await
                .unwrap();
            conn.query("INSERT INTO records VALUES (1, ?)")
                .bind(marker)
                .statement()
                .await
                .unwrap();
            conn.query("CREATE TABLE children (id INTEGER PRIMARY KEY, record_id INTEGER NOT NULL, marker TEXT NOT NULL)")
                .statement().await.unwrap();
            conn.query("INSERT INTO children VALUES (1, 1, ?)")
                .bind(marker)
                .statement()
                .await
                .unwrap();
            conn.close().await;
            mappings.push((id.clone(), name.to_owned(), path));
        }
        Self {
            first,
            second,
            ids,
            mappings,
            directory,
        }
    }
}

#[derive(db::FromRow)]
struct Record {
    marker: String,
}

async fn read(connection: &TenantConnection) -> laravel::Result<String> {
    Ok(connection
        .find::<Record>("records", 1)
        .await?
        .unwrap()
        .marker)
}

fn denied<T>(result: laravel::Result<T>, error: RegistryError) {
    assert_eq!(
        result
            .err()
            .expect("expected durable denial")
            .downcast_ref::<RegistryError>(),
        Some(&error)
    );
}

fn conflict<T>(result: laravel::Result<T>) {
    assert_eq!(
        result
            .err()
            .expect("expected scope denial")
            .downcast_ref::<ScopeError>(),
        Some(&ScopeError::Conflict)
    );
}

#[tokio::test]
async fn stale_grant_is_denied_before_handler_and_catalogs_cannot_bypass_fencing() {
    let f = Fixture::new().await;
    let a = &f.ids[0];
    let grant = f.first.grant(a).await;
    let old = f.first.catalog(&f.mappings).await;
    let local =
        TenantDatabases::sqlite_writable(&f.first.issuer.verifier(), f.mappings.clone()).unwrap();
    let effects = AtomicUsize::new(0);
    f.second.rotate(a).await;
    denied(
        run_durable_tenant(grant, async {
            effects.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .await,
        RegistryError::StaleRevision,
    );
    assert_eq!(effects.load(Ordering::Relaxed), 0);
    assert!(f.second.drain(a).await.is_drained());

    let fresh = f.first.catalog(&f.mappings).await;
    let local_grant = f
        .first
        .issuer
        .grant_tenant(f.first.issuer.verifier().snapshot_tenant(a).unwrap())
        .unwrap();
    run_tenant(local_grant, async {
        conflict(fresh.current());
    })
    .await
    .unwrap();
    let retained = run_durable_tenant(f.first.grant(a).await, async {
        conflict(old.current());
        conflict(local.current());
        conflict(fresh.connection("db-b"));
        let conn = fresh.current()?;
        assert_eq!(read(&conn).await?, "A");
        Ok(conn)
    })
    .await
    .unwrap();
    let second = f.second.catalog(&f.mappings).await;
    run_durable_tenant(f.second.grant(a).await, async {
        conflict(read(&retained).await);
        assert_eq!(read(&second.current()?).await?, "A");
        Ok(())
    })
    .await
    .unwrap();
    run_durable_tenant(f.second.grant(&f.ids[1]).await, async {
        assert_eq!(read(&second.current()?).await?, "B");
        Ok(())
    })
    .await
    .unwrap();
    assert!(f.second.drain(a).await.is_drained());
}

#[tokio::test]
async fn revision_rotation_drains_an_admitted_native_transaction_before_replacement() {
    let f = Fixture::new().await;
    let a = &f.ids[0];
    let catalog = f.first.catalog(&f.mappings).await;
    let (started, observed) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    let grant = f.first.grant(a).await;
    let task = tokio::spawn(run_durable_tenant(grant, async move {
        catalog
            .current()?
            .transaction(async |conn| {
                assert_eq!(
                    conn.update_text("records", 1, "marker", "settled A")
                        .await?,
                    1
                );
                started.send(()).unwrap();
                paused.await.unwrap();
                denied(read(conn).await, RegistryError::StaleRevision);
                // An admitted root transaction can settle; no new operation can start.
                Ok(())
            })
            .await
    }));
    observed.await.unwrap();
    f.second.rotate(a).await;
    assert_eq!(
        f.second.drain(a).await,
        DrainStatus {
            executions: 1,
            operations: 1,
            stale: 2
        }
    );
    let replacement_calls = AtomicUsize::new(0);
    denied(
        run_durable_tenant(f.second.grant(a).await, async {
            replacement_calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .await,
        RegistryError::DrainPending,
    );
    assert_eq!(replacement_calls.load(Ordering::Relaxed), 0);
    resume.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert!(f.second.drain(a).await.is_drained());
    let fresh = f.second.catalog(&f.mappings).await;
    run_durable_tenant(f.second.grant(a).await, async {
        assert_eq!(read(&fresh.current()?).await?, "settled A");
        Ok(())
    })
    .await
    .unwrap();
    run_durable_tenant(f.second.grant(&f.ids[1]).await, async {
        assert_eq!(read(&fresh.current()?).await?, "B");
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelled_and_uncertain_operations_leave_persistent_quarantine() {
    let f = Fixture::new().await;
    let a = &f.ids[0];
    let cat = f.first.catalog(&f.mappings).await;
    // A returned native error is not a positive acknowledgement. Even when
    // the enclosing handler completes, its operation lease remains.
    run_durable_tenant(f.first.grant(a).await, async {
        assert!(
            cat.current()?
                .find::<Record>("missing_fixture_table", 1)
                .await
                .is_err()
        );
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(
        f.second.drain(a).await,
        DrainStatus {
            executions: 0,
            operations: 1,
            stale: 0
        }
    );
    let grant = f.first.grant(a).await;
    let (started, observed) = oneshot::channel();
    let task = tokio::spawn(run_durable_tenant(grant, async move {
        cat.current()?
            .transaction(async |conn| {
                conn.update_text("records", 1, "marker", "pending A")
                    .await?;
                started.send(()).unwrap();
                std::future::pending::<laravel::Result<()>>().await
            })
            .await
    }));
    observed.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    f.second.rotate(a).await;
    let third = Node::open(&f.directory.path().join("central.sqlite"), &f.ids, false).await;
    assert_eq!(
        third.drain(a).await,
        DrainStatus {
            executions: 1,
            operations: 2,
            stale: 3
        }
    );
    denied(
        run_durable_tenant(third.grant(a).await, async { Ok(()) }).await,
        RegistryError::DrainPending,
    );
    let fresh = third.catalog(&f.mappings).await;
    run_durable_tenant(third.grant(&f.ids[1]).await, async {
        assert_eq!(read(&fresh.current()?).await?, "B");
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn durable_execution_notifies_only_after_admission_and_settles_despite_listener_errors()
-> laravel::Result<()> {
    let f = Fixture::new().await;
    let a = &f.ids[0];
    let stale = f.first.grant(a).await;
    f.second.rotate(a).await;
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reject_initialization = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let log = log.clone();
            let registry = f.first.registry.clone();
            let issuer = f.first.issuer.clone();
            let reject_initialization = reject_initialization.clone();
            move |events, _| {
                macro_rules! record {
                    ($event:ty, $name:literal) => {{
                        let log = log.clone();
                        let issuer = issuer.clone();
                        let registry = registry.clone();
                        let reject_initialization = reject_initialization.clone();
                        events.listen(move |event: Event<$event>| {
                            let log = log.clone();
                            let issuer = issuer.clone();
                            let registry = registry.clone();
                            let reject_initialization = reject_initialization.clone();
                            async move {
                                if matches!($name, "reverted" | "ended") {
                                    issuer.verifier().require_central()?;
                                    assert!(
                                        registry.drain_status(&event.tenant).await?.is_drained()
                                    );
                                } else {
                                    assert_eq!(event.tenant, current_tenant()?);
                                }
                                log.lock().unwrap().push($name);
                                if $name == "ending"
                                    || ($name == "initializing"
                                        && reject_initialization.load(Ordering::Relaxed))
                                {
                                    return Err(std::io::Error::other("listener rejected").into());
                                }
                                Ok(())
                            }
                        });
                    }};
                }
                record!(InitializingTenancy, "initializing");
                record!(TenancyInitialized, "initialized");
                record!(EndingTenancy, "ending");
                record!(RevertingToCentralContext, "reverting");
                record!(RevertedToCentralContext, "reverted");
                record!(TenancyEnded, "ended");
            }
        })
        .create();
    app.scope(async || {
        denied(
            run_durable_tenant::<(), _>(stale, async { panic!("stale admission ran") }).await,
            RegistryError::StaleRevision,
        );
        assert!(log.lock().unwrap().is_empty());
        for reject in [false, true] {
            reject_initialization.store(reject, Ordering::Relaxed);
            let grant = f.first.grant(a).await;
            run_central(f.first.issuer.grant_central()?, async {
                let result = run_durable_tenant(grant, async {
                    assert!(!reject);
                    log.lock().unwrap().push("handler");
                    Ok(())
                })
                .await;
                if reject {
                    assert_eq!(result.unwrap_err().to_string(), "listener rejected");
                } else {
                    result?;
                }
                assert!(f.first.registry.drain_status(a).await?.is_drained());
                Ok::<_, laravel::Error>(())
            })
            .await??;
            let mut expected = vec!["initializing"];
            if !reject {
                expected.extend(["initialized", "handler"]);
            }
            expected.extend(["ending", "reverting", "reverted", "ended"]);
            assert_eq!(std::mem::take(&mut *log.lock().unwrap()), expected);
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn durable_catalog_rejects_central_file_and_wrong_issuer() {
    let f = Fixture::new().await;
    let central = f.directory.path().join("central.sqlite");
    assert!(DurableAuthority::new(f.first.issuer.clone(), f.second.registry.clone()).is_err());
    run_central(f.first.issuer.grant_central().unwrap(), async {
        conflict(
            TenantDatabases::sqlite_durable_writable(
                f.first.registry.clone(),
                [(f.ids[0].clone(), "central-alias".to_owned(), central)],
            )
            .await,
        );
    })
    .await
    .unwrap();
    run_central(f.second.issuer.grant_central().unwrap(), async {
        conflict(
            TenantDatabases::sqlite_durable(f.first.registry.clone(), f.mappings.clone()).await,
        );
    })
    .await
    .unwrap();
}

struct RotatePolicy {
    node: Arc<Node>,
}

impl TenantAuthorizer for RotatePolicy {
    async fn allows(&self, request: &Request, id: &TenantId) -> laravel::Result<bool> {
        match request.header("x-fixture-policy") {
            Some("rotate") => {
                let node = self.node.clone();
                let id = id.clone();
                tokio::spawn(async move { node.rotate(&id).await })
                    .await
                    .unwrap();
                Ok(true)
            }
            Some("allow") => Ok(true),
            _ => Ok(false),
        }
    }
}

#[tokio::test]
async fn http_policy_cannot_admit_an_incarnation_rotated_on_an_independent_node() {
    let f = Fixture::new().await;
    let authority = f.first.authority();
    let policy = RotatePolicy {
        node: Arc::new(f.second),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let handler_calls = calls.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(ResolveDurableTenant::new(authority, policy))
                    .group(|router| {
                        router.get("/records", move || {
                            let calls = handler_calls.clone();
                            async move {
                                calls.fetch_add(1, Ordering::Relaxed);
                                current_tenant().unwrap().as_str().to_owned()
                            }
                        });
                    });
            });
        })
        .create();
    app.get("/schools/school-a/records")
        .await
        .assert_not_found()
        .assert_header("cache-control", "no-store");
    app.get("/schools/school-a/records")
        .header("x-fixture-policy", "rotate")
        .await
        .assert_not_found()
        .assert_header("cache-control", "no-store");
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    app.get("/schools/school-a/records")
        .header("x-fixture-policy", "allow")
        .await
        .assert_ok()
        .assert_header("cache-control", "no-store");
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn retired_revision_denies_grants_even_when_local_authority_is_still_active() {
    let f = Fixture::new().await;
    let a = &f.ids[0];
    let grant = f.first.grant(a).await;
    run_central(f.second.issuer.grant_central().unwrap(), async {
        let record = f.second.registry.get(a).await.unwrap().unwrap();
        f.second.registry.retire(record.revision()).await.unwrap();
    })
    .await
    .unwrap();
    assert!(f.first.issuer.verifier().snapshot_tenant(a).is_ok());
    let calls = AtomicUsize::new(0);
    denied(
        run_durable_tenant(grant, async {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .await,
        RegistryError::StaleRevision,
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    run_central(f.first.issuer.grant_central().unwrap(), async {
        denied(
            f.first.authority().observe(a).await,
            RegistryError::StaleRevision,
        );
    })
    .await
    .unwrap();
    assert!(f.second.drain(a).await.is_drained());
}

#[tokio::test]
async fn unavailable_lease_store_never_falls_back_to_local_admission() {
    let f = Fixture::new().await;
    let a = &f.ids[0];
    let grant = f.first.grant(a).await;
    // Simulate storage failure on synthetic files; never expose a raw registry
    // connection to handlers. This deliberately bypasses the tested adapter.
    let path = f.directory.path().join("central.sqlite");
    let manager = DatabaseManager::new(&Database::default(), f.directory.path());
    manager.add_connection(
        "fixture-failure",
        ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
    );
    let connection = manager.connection("fixture-failure").unwrap();
    connection
        .query("DROP TABLE tenancy_registry_leases")
        .statement()
        .await
        .unwrap();
    connection.close().await;
    let calls = AtomicUsize::new(0);
    assert!(
        run_durable_tenant(grant, async {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .await
        .is_err()
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(f.first.issuer.verifier().snapshot_tenant(a).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_durable_reads_and_writes_preserve_physical_ownership() {
    let f = Fixture::new().await;
    let catalog = f.first.catalog(&f.mappings).await;
    const OPERATIONS: usize = 1000;
    let inspector = DatabaseManager::new(&Database::default(), f.directory.path());
    for (_, name, path) in &f.mappings {
        inspector.add_connection(
            name,
            ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
        );
        inspector
            .connection(name)
            .unwrap()
            .query(
                "WITH RECURSIVE ids(id) AS (SELECT 2 UNION ALL SELECT id + 1 FROM ids WHERE id < ?)
             INSERT INTO records SELECT id, 'initial' FROM ids",
            )
            .bind((OPERATIONS / 2 + 1) as i64)
            .statement()
            .await
            .unwrap();
    }
    let mut tasks = tokio::task::JoinSet::new();
    let gate = Arc::new(tokio::sync::Barrier::new(OPERATIONS));
    for index in 0..OPERATIONS {
        let tenant = f.ids[index % 2].clone();
        let expected = ["A", "B"][index % 2];
        let row = (index / 2 + 2) as i64;
        let grant = f.first.grant(&tenant).await;
        let catalog = catalog.clone();
        let gate = gate.clone();
        tasks.spawn(async move {
            gate.wait().await;
            run_durable_tenant(grant, async {
                assert_eq!(current_tenant()?, tenant);
                let connection = catalog.current()?;
                tokio::task::yield_now().await;
                assert_eq!(read(&connection).await?, expected);
                let marker = format!("{expected}-{row}");
                assert_eq!(
                    connection
                        .update_text("records", row, "marker", &marker)
                        .await?,
                    1
                );
                assert_eq!(current_tenant()?, tenant);
                Ok(())
            })
            .await
        });
    }
    tokio::time::timeout(std::time::Duration::from_secs(90), async {
        while let Some(task) = tasks.join_next().await {
            task.unwrap().unwrap();
        }
    })
    .await
    .expect("durable requests must drain");
    for ((id, name, _), marker) in f.mappings.iter().zip(["A", "B"]) {
        let connection = inspector.connection(name).unwrap();
        let correct = connection
            .query("SELECT COUNT(*) FROM records WHERE id > 1 AND marker = ? || '-' || id")
            .bind(marker)
            .scalar::<i64>()
            .await
            .unwrap();
        assert_eq!(correct, Some((OPERATIONS / 2) as i64));
        let total = connection
            .query("SELECT COUNT(*) FROM records")
            .scalar::<i64>()
            .await
            .unwrap();
        assert_eq!(total, Some((OPERATIONS / 2 + 1) as i64));
        assert_eq!(
            connection
                .query("SELECT marker FROM records WHERE id = 1")
                .scalar::<String>()
                .await
                .unwrap()
                .as_deref(),
            Some(marker)
        );
        assert!(f.second.drain(id).await.is_drained());
    }
}

#[tokio::test]
async fn explicit_registry_read_is_limited_to_the_admitted_tenant_and_revision() {
    let fixture = Fixture::new().await;
    let first = &fixture.first;
    let second = &fixture.second;
    let tenant = &fixture.ids[0];
    assert!(first.registry.read_authorized_tenant().await.is_err());
    run_durable_tenant(first.grant(tenant).await, async {
        assert!(first.registry.read_authorized_tenant().await.is_err());
        Ok(())
    })
    .await
    .unwrap();

    let grant = run_central(first.issuer.grant_central().unwrap(), async {
        let authority = first.authority();
        let candidate = authority.observe(tenant).await.unwrap();
        authority.authorize_with_registry_read(candidate).unwrap()
    })
    .await
    .unwrap();
    let (checked, begin_rotation) = oneshot::channel();
    let (rotated, end_rotation) = oneshot::channel();
    let (execution, ()) = tokio::join!(
        run_durable_tenant(grant, async {
            let read = first.registry.read_authorized_tenant().await?;
            assert_eq!(read.tenant_id(), tenant);
            assert_eq!(current_tenant()?, *tenant);
            assert!(first.registry.get(&fixture.ids[1]).await.is_err());
            assert!(first.registry.rotate(read.revision()).await.is_err());
            assert!(second.registry.read_authorized_tenant().await.is_err());
            checked.send(()).unwrap();
            end_rotation.await?;
            let stale = first.registry.read_authorized_tenant().await.unwrap_err();
            assert_eq!(stale.downcast_ref(), Some(&RegistryError::StaleRevision));
            Ok(())
        }),
        async {
            begin_rotation.await.unwrap();
            second.rotate(tenant).await;
            rotated.send(()).unwrap();
        },
    );
    execution.unwrap();
}

#[laravel::model::model(table = "records")]
struct OwnedRecord {
    pub id: i64,
    pub marker: String,
}

#[laravel::model::model(table = "children")]
struct OwnedChild {
    pub id: i64,
    pub record_id: i64,
    pub marker: String,
}

#[laravel::model::model(table = "records", connection = "central")]
struct CentralRecord {
    pub id: i64,
    pub marker: String,
}

#[tokio::test]
async fn loaded_models_and_relations_keep_the_original_catalog_binding() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let a = &fixture.ids[0];
    let b = &fixture.ids[1];
    let catalog = fixture.first.catalog(&fixture.mappings).await;
    let mut loaded = run_durable_tenant(fixture.first.grant(a).await, async {
        let conn = catalog.current()?;
        let mut model = conn.load_model::<OwnedRecord>(1).await?.unwrap();
        assert_eq!(model.column(OwnedRecord::marker), "A");
        assert!(conn.load_model::<CentralRecord>(1).await.is_err());
        let children = model.children(OwnedChild::record_id, 4.try_into()?).await?;
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].column(OwnedChild::marker), "A");
        assert_eq!(
            model.update_text(OwnedRecord::marker, "A-updated").await?,
            1
        );
        assert_eq!(model.column(OwnedRecord::marker), "A-updated");
        Ok(model)
    })
    .await?;

    run_durable_tenant(fixture.first.grant(b).await, async {
        assert!(
            loaded
                .update_text(OwnedRecord::marker, "cross-tenant")
                .await
                .is_err()
        );
        assert!(
            loaded
                .children(OwnedChild::record_id, 4.try_into()?)
                .await
                .is_err()
        );
        let own = catalog
            .current()?
            .load_model::<OwnedRecord>(1)
            .await?
            .unwrap();
        assert_eq!(own.column(OwnedRecord::marker), "B");
        let children = own.children(OwnedChild::record_id, 4.try_into()?).await?;
        assert_eq!(children[0].column(OwnedChild::marker), "B");
        Ok(())
    })
    .await?;

    fixture.second.rotate(a).await;
    let fresh = fixture.first.catalog(&fixture.mappings).await;
    run_durable_tenant(fixture.first.grant(a).await, async {
        assert!(
            loaded
                .update_text(OwnedRecord::marker, "stale")
                .await
                .is_err()
        );
        assert_eq!(read(&fresh.current()?).await?, "A-updated");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn streaming_holds_a_lease_and_stops_delivery_after_registry_rotation() -> laravel::Result<()>
{
    let fixture = Fixture::new().await;
    let a = &fixture.ids[0];
    let catalog = fixture.first.catalog(&fixture.mappings).await;
    let holder = run_durable_tenant(fixture.first.grant(a).await, async {
        let conn = catalog.current()?;
        conn.insert(
            "records",
            [
                ("id".into(), 2i64.into()),
                ("marker".into(), "second".into()),
            ],
        )
        .await?;
        Ok(conn)
    })
    .await?;
    assert!(
        holder
            .visit::<Record, _, _>("records", async |_| panic!("unscoped cursor ran"))
            .await
            .is_err()
    );
    assert!(
        run_durable_tenant(fixture.first.grant(&fixture.ids[1]).await, async {
            holder
                .visit::<Record, _, _>("records", async |_| panic!("foreign cursor ran"))
                .await
        })
        .await
        .is_err()
    );

    let (announce, streaming) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    let task = tokio::spawn(run_durable_tenant(
        fixture.first.grant(a).await,
        async move {
            assert!(
                holder
                    .visit::<Record, _, _>("records", async |_| panic!("escaped cursor ran"))
                    .await
                    .is_err()
            );
            let holder = catalog.current()?;
            let mut announced = Some(announce);
            let mut paused = Some(paused);
            holder
                .visit::<Record, _, _>("records", |row| {
                    let announced = announced
                        .take()
                        .expect("stale cursor delivered another row");
                    let paused = paused.take().unwrap();
                    let connection = holder.clone();
                    async move {
                        assert_eq!(row.marker, "A");
                        assert!(connection.find::<Record>("records", 1).await.is_err());
                        announced.send(()).unwrap();
                        paused.await.unwrap();
                        Ok(())
                    }
                })
                .await
        },
    ));
    streaming.await?;
    assert_eq!(fixture.second.drain(a).await.operations, 1);
    fixture.second.rotate(a).await;
    assert_eq!(fixture.second.drain(a).await.stale, 2);
    resume.send(()).unwrap();
    denied(task.await?, RegistryError::StaleRevision);
    assert_eq!(fixture.second.drain(a).await.operations, 1);
    Ok(())
}

#[path = "durable_admission/phase4.rs"]
mod phase4;

#[path = "durable_admission/phase5b.rs"]
mod phase5b;

#[cfg(unix)]
#[path = "durable_admission/assets.rs"]
mod assets;
#[path = "durable_admission/delivery.rs"]
mod delivery;
#[path = "durable_admission/queue.rs"]
mod queue;
