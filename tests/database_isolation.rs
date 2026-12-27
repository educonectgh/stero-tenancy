mod support;

use support::{authority, grant};

use std::{future::poll_fn, pin::pin, sync::Arc};

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::db::{self, DatabaseManager, TransactionOutcome};
use laravel::http::Request;
use laravel::testing::MakesHttpRequests;
use rust_tenancy_lab::database::{TenantConnection, TenantDatabases};
use rust_tenancy_lab::http::{ResolveTenant, TenantAuthorizer};
use rust_tenancy_lab::{
    Authority, ScopeError, TenantId, TenantRegistry, require_central, run_central, run_tenant,
};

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

#[tokio::test]
async fn private_memory_databases_keep_overlapping_records_on_reuse() -> laravel::Result<()> {
    let issuer = authority(&["a", "b"]);
    let a: TenantId = "a".parse()?;
    let b: TenantId = "b".parse()?;
    let verifier = issuer.verifier();
    let targets = || [(a.clone(), "a".into()), (b.clone(), "b".into())];
    let initialize = async |id: &TenantId, tx: &mut db::Transaction<'_>| {
        tx.query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
            .statement()
            .await?;
        tx.query("INSERT INTO records VALUES (1, ?)")
            .bind(id.as_str())
            .statement()
            .await?;
        Ok(())
    };
    assert!(
        TenantDatabases::sqlite_memory(&verifier, targets(), initialize)
            .await
            .is_err()
    );
    let catalog = run_central(
        issuer.grant_central()?,
        TenantDatabases::sqlite_memory(&verifier, targets(), initialize),
    )
    .await??;

    let update = async |id: &TenantId, other: &str, value: &str| {
        run_tenant(grant(&issuer, id), async {
            assert!(catalog.connection(other).is_err());
            let connection = catalog.current()?;
            assert_eq!(read(&connection).await?, id.as_str());
            assert_eq!(
                connection
                    .update_text("records", 1, "marker", value)
                    .await?,
                1
            );
            Ok::<_, laravel::Error>(())
        })
        .await?
    };
    tokio::try_join!(update(&a, "b", "A updated"), update(&b, "a", "B updated"))?;

    for (tenant, expected) in [(&a, "A updated"), (&b, "B updated")] {
        run_tenant(grant(&issuer, tenant), async {
            assert_eq!(read(&catalog.current()?).await?, expected);
            Ok::<_, laravel::Error>(())
        })
        .await??;
    }
    Ok(())
}

struct Fixture {
    issuer: Authority,
    databases: Arc<TenantDatabases>,
    directory: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> laravel::Result<Self> {
        Self::with_tenants("school-a".parse()?, "school-b".parse()?).await
    }

    async fn with_tenants(a: TenantId, b: TenantId) -> laravel::Result<Self> {
        let directory = tempfile::tempdir()?;
        let seed = DatabaseManager::new(&Database::default(), directory.path());
        let mut databases = Vec::new();
        let issuer = Authority::new();
        issuer.activate(&a)?;
        issuer.activate(&b)?;
        issuer.activate(&"unmapped".parse()?)?;
        for (tenant, name, marker) in [
            (a, "database-a", "record for school A"),
            (b, "database-b", "record for school B"),
        ] {
            let path = directory.path().join(format!("{name}.sqlite"));
            let options = SqliteOptions::new().filename(&path).create_if_missing(true);
            seed.add_connection(name, ConnectionConfig::sqlite(options));
            let connection = seed.connection(name)?;
            connection
                .query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
                .statement()
                .await?;
            connection
                .query("INSERT INTO records VALUES (1, ?)")
                .bind(marker)
                .statement()
                .await?;
            connection.close().await;
            databases.push((tenant, name.to_owned(), path));
        }
        Ok(Self {
            databases: Arc::new(TenantDatabases::sqlite_writable(
                &issuer.verifier(),
                databases,
            )?),
            issuer,
            directory,
        })
    }
}

#[cfg(unix)]
#[test]
fn catalog_rejects_two_names_for_the_same_sqlite_file() -> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("school-a.sqlite");
    let alias = directory.path().join("school-b.sqlite");
    std::fs::File::create(&path)?;
    std::fs::hard_link(&path, &alias)?;

    let issuer = authority(&["school-a", "school-b"]);
    let result = TenantDatabases::sqlite(
        &issuer.verifier(),
        [
            ("school-a".parse()?, "database-a".into(), path),
            ("school-b".parse()?, "database-b".into(), alias),
        ],
    );
    let error = result
        .err()
        .expect("duplicate SQLite file should be rejected");
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(std::io::ErrorKind::InvalidInput)
    );
    Ok(())
}

struct Registry;

impl TenantRegistry for Registry {
    type Error = std::convert::Infallible;

    async fn find(&self, id: &TenantId) -> Result<Option<TenantId>, Self::Error> {
        require_central().unwrap();
        Ok(["school-a", "school-b"]
            .iter()
            .any(|value| value.parse::<TenantId>().as_ref() == Ok(id))
            .then(|| id.clone()))
    }
}

struct Policy;

impl TenantAuthorizer for Policy {
    async fn allows(&self, request: &Request, id: &TenantId) -> laravel::Result<bool> {
        require_central()?;
        let caller = request
            .header("x-fixture-tenant")
            .and_then(|value| value.parse::<TenantId>().ok());
        Ok(caller.as_ref() == Some(id))
    }
}

#[tokio::test]
async fn authorized_http_requests_read_their_own_record_at_the_same_id() -> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let databases = fixture.databases.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(ResolveTenant::new(issuer, Registry, Policy))
                    .group(|router| {
                        let transactional = databases.clone();
                        router.get("/records/in-transaction", move || {
                            let databases = transactional.clone();
                            async move {
                                databases
                                    .current()?
                                    .transaction(async |connection| read(connection).await)
                                    .await
                            }
                        });
                        router.get("/records", move || {
                            let databases = databases.clone();
                            async move {
                                assert!(db::connection("database-a").is_err());
                                assert!(db::connection("database-b").is_err());
                                db::using_connection("database-a", async {
                                    assert!(db::default_connection().is_err());
                                })
                                .await;
                                read(&databases.current()?).await
                            }
                        });
                    });
            });
        })
        .create();

    for (tenant, marker) in [
        ("school-a", "record for school A"),
        ("school-b", "record for school B"),
    ] {
        for path in ["records", "records/in-transaction"] {
            let response = app
                .get(format!("/schools/{tenant}/{path}"))
                .header("x-fixture-tenant", tenant)
                .await;
            response
                .assert_ok()
                .assert_header("cache-control", "no-store");
            assert_eq!(response.text(), marker);
        }
    }
    app.get("/schools/school-b/records")
        .header("x-fixture-tenant", "school-a")
        .await
        .assert_not_found();
    Ok(())
}

fn assert_scope<T>(result: laravel::Result<T>, expected: ScopeError) {
    let error = result.err().expect("expected database access to be denied");
    assert_eq!(error.downcast_ref::<ScopeError>(), Some(&expected));
}

#[tokio::test]
async fn only_the_owner_can_update_their_record() -> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    let retained = run_tenant(grant(&issuer, &a), async { fixture.databases.current() }).await??;
    let updated = "school A's updated record";

    run_tenant(grant(&issuer, &a), async {
        assert_eq!(
            retained
                .update_text("records", 1, "marker", updated)
                .await?,
            1
        );
        assert_eq!(
            retained
                .update_text("records", 2, "marker", updated)
                .await?,
            0
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;

    assert_scope(
        retained
            .update_text("records", 1, "marker", "unscoped")
            .await,
        ScopeError::Missing,
    );
    run_tenant(grant(&issuer, &b), async {
        assert_scope(
            retained
                .update_text("records", 1, "marker", "wrong tenant")
                .await,
            ScopeError::Conflict,
        );
        assert_eq!(
            read(&fixture.databases.current()?).await?,
            "record for school B"
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;

    let read_only = TenantDatabases::sqlite(
        &issuer.verifier(),
        [(
            a.clone(),
            "database-a".into(),
            fixture.directory.path().join("database-a.sqlite"),
        )],
    )?;
    run_tenant(grant(&issuer, &a), async {
        let connection = read_only.current()?;
        assert_eq!(read(&connection).await?, updated);
        assert!(
            connection
                .update_text("records", 1, "marker", "read-only")
                .await
                .is_err()
        );
        assert_eq!(read(&connection).await?, updated);
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn dropping_a_pending_transaction_rolls_back_its_update() -> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let a: TenantId = "school-a".parse()?;
    let connection =
        run_tenant(grant(&issuer, &a), async { fixture.databases.current() }).await??;
    let (entered, mut started) = tokio::sync::oneshot::channel();
    let mut transaction = Box::pin(connection.transaction(async |connection| {
        assert_eq!(
            connection
                .update_text("records", 1, "marker", "pending")
                .await?,
            1
        );
        assert_eq!(read(connection).await?, "pending");
        entered.send(()).unwrap();
        std::future::pending::<laravel::Result<()>>().await
    }));

    run_tenant(
        grant(&issuer, &a),
        poll_fn(|cx| {
            assert!(transaction.as_mut().poll(cx).is_pending());
            pin!(&mut started).poll(cx).map(|result| result.unwrap())
        }),
    )
    .await?;
    drop(transaction);

    run_tenant(grant(&issuer, &a), async {
        let restored = connection
            .transaction(async |connection| read(connection).await)
            .await?;
        assert_eq!(restored, "record for school A");
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn selection_and_retained_reads_require_connection_ownership() -> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let databases = &fixture.databases;
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    assert_scope(databases.current(), ScopeError::Missing);
    assert_scope(databases.connection("database-a"), ScopeError::Missing);
    run_central(issuer.grant_central().unwrap(), async {
        assert_scope(databases.current(), ScopeError::Conflict);
        assert_scope(databases.connection("database-a"), ScopeError::Conflict);
    })
    .await?;

    let retained = run_tenant(grant(&issuer, &a), async {
        let connection = databases.connection("database-a")?;
        assert_eq!(read(&connection).await?, "record for school A");
        Ok::<_, laravel::Error>(connection)
    })
    .await??;
    assert_scope(read(&retained).await, ScopeError::Missing);
    run_tenant(grant(&issuer, &b), async {
        assert_scope(databases.connection("database-a"), ScopeError::Conflict);
        assert_scope(databases.connection("unknown"), ScopeError::Conflict);
        assert_scope(read(&retained).await, ScopeError::Conflict);
        assert_eq!(
            read(&databases.connection("database-b")?).await?,
            "record for school B"
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    assert_scope(
        run_tenant(grant(&issuer, &"unmapped".parse()?), async {
            databases.current()
        })
        .await?,
        ScopeError::Conflict,
    );
    Ok(())
}

#[tokio::test]
async fn transactions_require_ownership_at_start_and_after_suspension() -> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    let retained = run_tenant(grant(&issuer, &a), async { fixture.databases.current() }).await??;
    assert_scope(
        retained
            .transaction(async |_| -> laravel::Result<()> {
                panic!("unscoped transaction callback ran")
            })
            .await,
        ScopeError::Missing,
    );
    run_tenant(grant(&issuer, &b), async {
        assert_scope(
            retained
                .transaction(async |_| -> laravel::Result<()> {
                    panic!("conflicting transaction callback ran")
                })
                .await,
            ScopeError::Conflict,
        );
    })
    .await?;

    let (entered, mut started) = tokio::sync::oneshot::channel();
    let mut suspended = pin!(retained.transaction(async |connection| {
        assert_eq!(
            connection
                .update_text("records", 1, "marker", "suspended")
                .await?,
            1
        );
        let observer = db::observe_transaction().expect("callback must run in a transaction");
        entered.send(observer).unwrap();
        std::future::pending::<laravel::Result<()>>().await
    }));
    let canceled = run_tenant(
        grant(&issuer, &a),
        poll_fn(|cx| {
            assert!(suspended.as_mut().poll(cx).is_pending());
            pin!(&mut started).poll(cx).map(|result| result.unwrap())
        }),
    )
    .await?;
    assert_scope(
        run_tenant(grant(&issuer, &b), suspended).await?,
        ScopeError::Conflict,
    );
    assert_eq!(canceled.outcome(), Some(TransactionOutcome::RolledBack));

    // A canceled transaction releases its connection, and a failed savepoint
    // rolls back its update while leaving the outer transaction active.
    run_tenant(grant(&issuer, &a), async {
        let committed = retained
            .transaction(async |connection| {
                let root = db::observe_transaction().expect("root transaction must be active");
                let mut savepoint = None;
                let error = connection
                    .transaction(async |nested| -> laravel::Result<()> {
                        savepoint = db::observe_transaction();
                        assert_eq!(read(nested).await?, "record for school A");
                        assert_eq!(
                            nested.update_text("records", 1, "marker", "failed").await?,
                            1
                        );
                        Err(std::io::Error::other("fixture callback failed").into())
                    })
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "fixture callback failed");
                assert_eq!(
                    savepoint.expect("savepoint must be active").outcome(),
                    Some(TransactionOutcome::RolledBack)
                );
                assert_eq!(root.outcome(), None);
                assert_eq!(read(connection).await?, "record for school A");
                Ok(root)
            })
            .await?;
        assert_eq!(committed.outcome(), Some(TransactionOutcome::Committed));
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn stale_catalog_and_retained_connection_deny_new_incarnation_and_foreign_issuer()
-> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let foreign = authority(&["school-a"]);
    let a: TenantId = "school-a".parse()?;
    let retained = run_tenant(grant(&issuer, &a), async { fixture.databases.current() }).await??;

    run_tenant(grant(&foreign, &a), async {
        assert_scope(fixture.databases.current(), ScopeError::Conflict);
        assert_scope(read(&retained).await, ScopeError::Conflict);
        assert_scope(
            retained
                .update_text("records", 1, "marker", "foreign")
                .await,
            ScopeError::Conflict,
        );
    })
    .await?;

    issuer.retire(&a)?;
    issuer.activate(&a)?;
    run_tenant(grant(&issuer, &a), async {
        assert_scope(fixture.databases.current(), ScopeError::Stale);
        assert_scope(read(&retained).await, ScopeError::Stale);
        assert_scope(
            retained.update_text("records", 1, "marker", "stale").await,
            ScopeError::Stale,
        );
    })
    .await?;

    // Reopen the same owned fixture without reassigning a live file. Neither
    // denied operation changed it. A fresh scoped handle can use it.
    let replacement = TenantDatabases::sqlite(
        &issuer.verifier(),
        [(
            a.clone(),
            "database-a".into(),
            fixture.directory.path().join("database-a.sqlite"),
        )],
    )?;
    run_tenant(grant(&issuer, &a), async {
        assert_eq!(read(&replacement.current()?).await?, "record for school A");
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn retiring_an_incarnation_prevents_suspended_transaction_from_resuming()
-> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let a: TenantId = "school-a".parse()?;
    let retained = run_tenant(grant(&issuer, &a), async { fixture.databases.current() }).await??;
    let (entered, mut started) = tokio::sync::oneshot::channel();
    let mut execution = Box::pin(run_tenant(grant(&issuer, &a), async {
        retained
            .transaction(async |connection| {
                connection
                    .update_text("records", 1, "marker", "pending")
                    .await?;
                let observer = db::observe_transaction().expect("transaction must be active");
                entered.send(observer).unwrap();
                std::future::pending::<laravel::Result<()>>().await
            })
            .await
    }));
    let canceled = poll_fn(|cx| {
        assert!(execution.as_mut().poll(cx).is_pending());
        pin!(&mut started).poll(cx).map(|result| result.unwrap())
    })
    .await;
    issuer.retire(&a)?;
    let result = execution.await;
    assert!(matches!(result, Err(ScopeError::Stale)));
    assert_eq!(canceled.outcome(), Some(TransactionOutcome::RolledBack));

    issuer.activate(&a)?;
    let fresh = TenantDatabases::sqlite(
        &issuer.verifier(),
        [(
            a.clone(),
            "database-a".into(),
            fixture.directory.path().join("database-a.sqlite"),
        )],
    )?;
    run_tenant(grant(&issuer, &a), async {
        assert_eq!(read(&fresh.current()?).await?, "record for school A");
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn revoked_successful_callback_cannot_commit() -> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let issuer = fixture.issuer.clone();
    let a: TenantId = "school-a".parse()?;
    let retained = run_tenant(grant(&issuer, &a), async { fixture.databases.current() }).await??;
    let mut observer = None;
    let result = run_tenant(grant(&issuer, &a), async {
        retained
            .transaction(async |connection| {
                connection
                    .update_text("records", 1, "marker", "must roll back")
                    .await?;
                observer = db::observe_transaction();
                issuer.retire(&a)?;
                Ok(())
            })
            .await
    })
    .await;
    match result {
        Err(ScopeError::Stale) => {}
        Ok(result) => assert_scope(result, ScopeError::Stale),
        Err(error) => panic!("unexpected scope error: {error}"),
    }
    assert_eq!(
        observer.expect("transaction was entered").outcome(),
        Some(TransactionOutcome::RolledBack)
    );

    issuer.activate(&a)?;
    let fresh = TenantDatabases::sqlite(
        &issuer.verifier(),
        [(
            a.clone(),
            "database-a".into(),
            fixture.directory.path().join("database-a.sqlite"),
        )],
    )?;
    run_tenant(grant(&issuer, &a), async {
        assert_eq!(read(&fresh.current()?).await?, "record for school A");
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn typed_tenants_with_equal_payloads_cannot_share_database_ownership() -> laravel::Result<()>
{
    let text = TenantId::from_key("42")?;
    let number = TenantId::from_key(&42_i64)?;
    let fixture = Fixture::with_tenants(text.clone(), number.clone()).await?;

    let retained = run_tenant(grant(&fixture.issuer, &text), async {
        let connection = fixture.databases.current()?;
        assert_eq!(read(&connection).await?, "record for school A");
        Ok::<_, laravel::Error>(connection)
    })
    .await??;

    run_tenant(grant(&fixture.issuer, &number), async {
        assert_eq!(
            read(&fixture.databases.current()?).await?,
            "record for school B"
        );
        assert!(fixture.databases.connection("database-a").is_err());
        let error = retained
            .update_text("records", 1, "marker", "unexpected write")
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScopeError>(),
            Some(&ScopeError::Conflict)
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;

    run_tenant(grant(&fixture.issuer, &text), async {
        assert_eq!(read(&retained).await?, "record for school A");
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn updates_join_the_outer_transaction_and_leave_one_committed_effect() -> laravel::Result<()>
{
    let fixture = Fixture::new().await?;
    let path = fixture.directory.path().join("database-a.sqlite");
    let inspector = DatabaseManager::new(&Database::default(), fixture.directory.path());
    inspector.add_connection(
        "inspect",
        ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
    );
    let raw = inspector.connection("inspect")?;
    raw.query("CREATE TABLE effects (marker TEXT NOT NULL)")
        .statement()
        .await?;
    raw.query(
        "CREATE TRIGGER track_update AFTER UPDATE ON records
        BEGIN INSERT INTO effects VALUES (NEW.marker); END",
    )
    .statement()
    .await?;
    let a: TenantId = "school-a".parse()?;
    run_tenant(grant(&fixture.issuer, &a), async {
        let handle = fixture.databases.current()?;
        let failed: laravel::Result<()> = handle
            .transaction(async |tx| {
                assert_eq!(tx.update_text("records", 1, "marker", "discard").await?, 1);
                assert_eq!(read(tx).await?, "discard");
                Err(ScopeError::Conflict.into())
            })
            .await;
        assert_scope(failed, ScopeError::Conflict);
        assert_eq!(read(&handle).await?, "record for school A");
        assert_eq!(handle.update_text("records", 1, "marker", "keep").await?, 1);
        Ok::<_, laravel::Error>(())
    })
    .await??;
    assert_eq!(
        raw.query("SELECT COUNT(*) FROM effects")
            .scalar::<i64>()
            .await?,
        Some(1)
    );
    assert_eq!(
        raw.query("SELECT marker FROM effects")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("keep")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_thousand_interleaved_sqlite_effects_stay_with_the_owner() -> laravel::Result<()> {
    const N: usize = 1000;
    let fixture = Fixture::new().await?;
    let seed = DatabaseManager::new(&Database::default(), fixture.directory.path());
    for (name, marker) in [
        ("database-a", "record for school A"),
        ("database-b", "record for school B"),
    ] {
        let path = fixture.directory.path().join(format!("{name}.sqlite"));
        seed.add_connection(
            name,
            ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
        );
        let db = seed.connection(name)?;
        db.query(
            "WITH RECURSIVE seq(id) AS (VALUES(2) UNION ALL SELECT id+1 FROM seq WHERE id < 500)
                  INSERT INTO records SELECT id, ? FROM seq",
        )
        .bind(marker)
        .statement()
        .await?;
        db.close().await;
    }
    let barrier = Arc::new(tokio::sync::Barrier::new(N));
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..N {
        let (id, marker) = if i % 2 == 0 {
            ("school-a", "record for school A")
        } else {
            ("school-b", "record for school B")
        };
        let tenant: TenantId = id.parse()?;
        let grant = grant(&fixture.issuer, &tenant);
        let catalog = fixture.databases.clone();
        let barrier = barrier.clone();
        tasks.spawn(async move {
            run_tenant(grant, async {
                let connection = catalog.current()?;
                let row = (i / 2 + 1) as i64;
                barrier.wait().await;
                assert_eq!(
                    connection
                        .find::<Record>("records", row)
                        .await?
                        .unwrap()
                        .marker,
                    marker
                );
                tokio::task::yield_now().await;
                let expected = format!("{id}-{row}");
                assert_eq!(
                    connection
                        .update_text("records", row, "marker", &expected)
                        .await?,
                    1
                );
                assert_eq!(
                    connection
                        .find::<Record>("records", row)
                        .await?
                        .unwrap()
                        .marker,
                    expected
                );
                assert_eq!(rust_tenancy_lab::current_tenant()?, tenant);
                Ok::<_, laravel::Error>(())
            })
            .await?
        });
    }
    tokio::time::timeout(std::time::Duration::from_secs(90), async {
        while let Some(task) = tasks.join_next().await {
            task??;
        }
        Ok::<_, laravel::Error>(())
    })
    .await??;
    // Inspect both physical files independently of the catalog under test.
    for (name, prefix) in [("database-a", "school-a-"), ("database-b", "school-b-")] {
        let path = fixture.directory.path().join(format!("{name}.sqlite"));
        let verify = DatabaseManager::new(&Database::default(), fixture.directory.path());
        verify.add_connection(
            name,
            ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
        );
        assert_eq!(
            verify
                .connection(name)?
                .query("SELECT COUNT(*) FROM records WHERE marker = (? || id)")
                .bind(prefix)
                .scalar::<i64>()
                .await?,
            Some(500)
        );
    }
    Ok(())
}

#[tokio::test]
async fn offline_sqlite_maintenance_checks_targets_and_commits_schema_with_history()
-> laravel::Result<()> {
    use rust_tenancy_lab::{
        database::maintenance::{Change, Migration, Mode, Operation, Seeder, Selection},
        durable::{DurableAuthority, run_durable_tenant},
        persistent_registry::{
            DatabaseEventError, DatabaseOperation, DatabaseOutcome, Recorded, ReviewedOutcome,
            SqliteRegistry, TenantMetadata,
        },
    };

    let directory = tempfile::tempdir()?;
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    let unlisted: TenantId = "unknown".parse()?;
    let issuer = Authority::new();
    for tenant in [&a, &b] {
        issuer.activate(tenant)?;
    }
    let paths = [
        directory.path().join("a.sqlite"),
        directory.path().join("b.sqlite"),
    ];
    for path in &paths {
        std::fs::File::create_new(path)?;
    }
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("central.sqlite"),
            )
            .await?,
        );
        for tenant in [&a, &b] {
            registry.create(tenant, &TenantMetadata::default()).await?;
        }
        let catalog = TenantDatabases::sqlite_durable_writable(
            registry.clone(),
            [
                (a.clone(), "a".into(), paths[0].clone()),
                (b.clone(), "b".into(), paths[1].clone()),
            ],
        )
        .await?;
        Ok::<_, laravel::Error>((registry, catalog))
    })
    .await??;
    let create = Migration {
        name: "records",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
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
    };
    let failed_up = Migration {
        name: "records",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE records (id INTEGER PRIMARY KEY)")
                    .statement()
                    .await?;
                Err(std::io::Error::other("synthetic migration failure").into())
            })
        },
        down: create.down,
    };
    let failed_down = Migration {
        name: "records",
        up: create.up,
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE records").statement().await?;
                Err(std::io::Error::other("synthetic rollback failure").into())
            })
        },
    };
    let seed = Seeder {
        name: "fixture",
        run: |tx| {
            Box::pin(async move {
                tx.query("INSERT INTO records VALUES (1, 'fixture')")
                    .statement()
                    .await?;
                Ok(())
            })
        },
    };
    let failed_id = laravel::str::Uuid::from_u128(1);
    let applied_id = laravel::str::Uuid::from_u128(2);
    assert!(registry.database_events(&a).await.is_err());
    let selected = [a.clone()];
    assert!(
        catalog
            .maintain_sqlite(
                Selection::Selected(&selected),
                &[],
                &[],
                Operation::Migrate,
                Mode::Preview
            )
            .await
            .is_err()
    );

    run_central(issuer.grant_central()?, async {
        let migrations = [create];
        let seeders = [seed];
        let central = registry
            .maintain_central(&migrations, &seeders, Operation::Migrate, Mode::Apply)
            .await?;
        assert_eq!(central.changes, [Change::Migrate("records")]);
        let central = registry
            .maintain_central(&migrations, &seeders, Operation::Seed, Mode::Apply)
            .await?;
        assert_eq!(central.changes, [Change::Seed("fixture")]);
        assert!(
            registry
                .maintain_central(&migrations, &seeders, Operation::Migrate, Mode::Preview)
                .await?
                .changes
                .is_empty()
        );
        for invalid in [
            vec![],
            vec![a.clone(), a.clone()],
            vec![a.clone(), unlisted],
        ] {
            assert!(
                catalog
                    .maintain_sqlite(
                        Selection::Selected(&invalid),
                        &migrations,
                        &seeders,
                        Operation::Migrate,
                        Mode::Apply
                    )
                    .await
                    .is_err()
            );
        }
        registry.install_database_events().await?;
        registry.install_database_events().await?;
        let record = registry.get(&a).await?.unwrap();
        let revision = record.revision();
        assert!(
            catalog
                .maintain_sqlite_recorded(
                    revision,
                    failed_id,
                    &[failed_up],
                    &seeders,
                    Operation::Migrate,
                    Mode::Apply
                )
                .await
                .is_err()
        );
        let reopened = SqliteRegistry::open_sqlite(
            &issuer.verifier(),
            directory.path().join("central.sqlite"),
        )
        .await?;
        let events = reopened.database_events(&a).await?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].operation_id, failed_id);
        assert_eq!(events[0].outcome, DatabaseOutcome::Unconfirmed);
        assert_eq!(
            catalog
                .maintain_sqlite_recorded(
                    revision,
                    applied_id,
                    &migrations,
                    &seeders,
                    Operation::Migrate,
                    Mode::Apply
                )
                .await
                .unwrap_err()
                .downcast_ref(),
            Some(&DatabaseEventError::PendingReview)
        );
        assert_eq!(
            catalog
                .maintain_sqlite(
                    Selection::Selected(&selected),
                    &migrations,
                    &seeders,
                    Operation::Migrate,
                    Mode::Apply
                )
                .await
                .unwrap_err()
                .downcast_ref(),
            Some(&DatabaseEventError::PendingReview)
        );
        reopened
            .review_database_event(
                revision,
                failed_id,
                ReviewedOutcome::NoEffect,
                1.try_into()?,
            )
            .await?;
        let preview = catalog
            .maintain_sqlite(
                Selection::AllCatalogTenants,
                &migrations,
                &seeders,
                Operation::Migrate,
                Mode::Preview,
            )
            .await?;
        assert_eq!(preview.len(), 2);
        assert!(
            preview
                .iter()
                .all(|report| !report.applied && report.changes == [Change::Migrate("records")])
        );
        let result = catalog
            .maintain_sqlite_recorded(
                revision,
                applied_id,
                &migrations,
                &seeders,
                Operation::Migrate,
                Mode::Apply,
            )
            .await?;
        let Recorded::Completed(report) = result else {
            panic!("first application must run")
        };
        assert_eq!(report.changes, [Change::Migrate("records")]);
        assert_eq!(
            catalog
                .maintain_sqlite_recorded(
                    revision,
                    applied_id,
                    &migrations,
                    &seeders,
                    Operation::Migrate,
                    Mode::Apply
                )
                .await?,
            Recorded::AlreadyCompleted
        );
        assert_eq!(
            catalog
                .maintain_sqlite_recorded(
                    revision,
                    applied_id,
                    &migrations,
                    &seeders,
                    Operation::Seed,
                    Mode::Apply
                )
                .await
                .unwrap_err()
                .downcast_ref(),
            Some(&DatabaseEventError::ReusedId)
        );
        let events = reopened.database_events(&a).await?;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].outcome, DatabaseOutcome::ReviewedNoEffect);
        assert_eq!(events[0].review_evidence, Some(1));
        assert_eq!(events[1].operation, DatabaseOperation::Migrate);
        assert_eq!(events[1].outcome, DatabaseOutcome::Succeeded);
        assert!(reopened.database_events(&b).await?.is_empty());
        let rest = catalog
            .maintain_sqlite(
                Selection::AllCatalogTenants,
                &migrations,
                &seeders,
                Operation::Migrate,
                Mode::Apply,
            )
            .await?;
        assert!(
            rest.iter()
                .find(|report| report.tenant == a)
                .unwrap()
                .changes
                .is_empty()
        );
        assert_eq!(
            rest.iter()
                .find(|report| report.tenant == b)
                .unwrap()
                .changes,
            [Change::Migrate("records")]
        );
        let bad_seed = Seeder {
            name: "fixture",
            run: |tx| {
                Box::pin(async move {
                    tx.query("INSERT INTO records VALUES (1, 'uncommitted')")
                        .statement()
                        .await?;
                    Err(std::io::Error::other("synthetic seed failure").into())
                })
            },
        };
        assert!(
            catalog
                .maintain_sqlite(
                    Selection::Selected(&selected),
                    &migrations,
                    &[bad_seed],
                    Operation::Seed,
                    Mode::Apply
                )
                .await
                .is_err()
        );
        for expected in [vec![Change::Seed("fixture")], vec![]] {
            assert_eq!(
                catalog
                    .maintain_sqlite(
                        Selection::Selected(&selected),
                        &migrations,
                        &seeders,
                        Operation::Seed,
                        Mode::Apply
                    )
                    .await?[0]
                    .changes,
                expected
            );
        }
        assert!(
            catalog
                .maintain_sqlite(
                    Selection::Selected(&selected),
                    &migrations,
                    &seeders,
                    Operation::Fresh,
                    Mode::Apply
                )
                .await
                .is_err()
        );
        for operation in [Operation::RollbackLast, Operation::Fresh] {
            assert!(
                catalog
                    .maintain_sqlite(
                        Selection::Selected(&selected),
                        std::slice::from_ref(&failed_down),
                        &seeders,
                        operation,
                        Mode::ConfirmDestructive
                    )
                    .await
                    .is_err()
            );
        }
        let preview = catalog
            .maintain_sqlite(
                Selection::Selected(&selected),
                &migrations,
                &seeders,
                Operation::Fresh,
                Mode::Preview,
            )
            .await?;
        assert_eq!(
            preview[0].changes,
            [
                Change::Rollback("records"),
                Change::ClearSeedHistory,
                Change::Migrate("records")
            ]
        );
        for (id, operation, mode) in [
            (3, Operation::Fresh, Mode::ConfirmDestructive),
            (4, Operation::Seed, Mode::Apply),
        ] {
            assert!(matches!(
                catalog
                    .maintain_sqlite_recorded(
                        revision,
                        laravel::str::Uuid::from_u128(id),
                        &migrations,
                        &seeders,
                        operation,
                        mode
                    )
                    .await?,
                Recorded::Completed(_)
            ));
        }
        let b_record = registry.get(&b).await?.unwrap();
        let rolled_back = catalog
            .maintain_sqlite_recorded(
                b_record.revision(),
                laravel::str::Uuid::from_u128(5),
                &migrations,
                &seeders,
                Operation::RollbackLast,
                Mode::ConfirmDestructive,
            )
            .await?;
        assert!(matches!(rolled_back, Recorded::Completed(_)));
        catalog
            .maintain_sqlite(
                Selection::Selected(std::slice::from_ref(&b)),
                &migrations,
                &seeders,
                Operation::Migrate,
                Mode::Apply,
            )
            .await?;
        assert_eq!(
            reopened.database_events(&b).await?[0].operation,
            DatabaseOperation::Rollback
        );
        assert_eq!(
            reopened
                .database_events(&a)
                .await?
                .into_iter()
                .map(|event| event.operation)
                .collect::<Vec<_>>(),
            [
                DatabaseOperation::Migrate,
                DatabaseOperation::Migrate,
                DatabaseOperation::Fresh,
                DatabaseOperation::Seed
            ]
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;

    let authority = DurableAuthority::new(issuer.clone(), registry)?;
    let grants = run_central(issuer.grant_central()?, async {
        Ok::<_, laravel::Error>([
            authority.authorize(authority.observe(&a).await?)?,
            authority.authorize(authority.observe(&b).await?)?,
        ])
    })
    .await??;
    for (grant, expected) in grants.into_iter().zip([Some("fixture"), None]) {
        run_durable_tenant(grant, async {
            let record = catalog.current()?.find::<Record>("records", 1).await?;
            assert_eq!(record.as_ref().map(|row| row.marker.as_str()), expected);
            Ok(())
        })
        .await?;
    }
    assert!(
        run_central(
            issuer.grant_central()?,
            catalog.maintain_sqlite(
                Selection::Selected(&selected),
                &[],
                &[],
                Operation::Fresh,
                Mode::ConfirmDestructive,
            )
        )
        .await?
        .is_err()
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn sqlite_catalog_denies_a_path_replaced_after_registration() -> laravel::Result<()> {
    let fixture = Fixture::new().await?;
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    let path_a = fixture.directory.path().join("database-a.sqlite");
    let path_b = fixture.directory.path().join("database-b.sqlite");
    std::fs::rename(&path_a, path_a.with_extension("original"))?;
    std::fs::hard_link(path_b, path_a)?;
    run_tenant(grant(&fixture.issuer, &a), async {
        let handle = fixture.databases.current()?;
        assert!(handle.find::<Record>("records", 1).await.is_err());
        assert!(
            handle
                .update_text("records", 1, "marker", "wrong")
                .await
                .is_err()
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    run_tenant(grant(&fixture.issuer, &b), async {
        assert_eq!(
            read(&fixture.databases.current()?).await?,
            "record for school B"
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}
