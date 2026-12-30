use std::sync::Arc;

use laravel::{
    config::database::{ConnectionConfig, Database, PostgresOptions, SslMode},
    db::{self, Connection, DatabaseManager},
};
use rust_tenancy_lab::{
    Authority, ScopeError, TenantId,
    database::TenantDatabases,
    durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant},
    persistent_registry::{DrainStatus, RegistryError, SqliteRegistry, TenantMetadata},
    run_central,
};
use tokio::sync::oneshot;

#[path = "support/fleet_lifecycle.rs"]
mod fleet_lifecycle;

#[path = "support/native_lifecycle.rs"]
mod native_lifecycle;

#[tokio::test]
async fn postgres_fleet_lifecycle_uses_actual_console_provider() -> laravel::Result<()> {
    postgres_lifecycle(false).await
}

#[tokio::test]
#[ignore = "requires a separate fresh disposable PostgreSQL fleet fixture"]
async fn postgres_native_tenant_files() -> laravel::Result<()> {
    postgres_lifecycle(true).await
}

async fn postgres_lifecycle(native_files: bool) -> laravel::Result<()> {
    use rust_tenancy_lab::durable::console::FleetConsole;

    let options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_POSTGRES_PORT")?.parse()?)
        .username("postgres")
        .password("fixture-admin")
        .database("postgres")
        .ssl_mode(SslMode::Disable);
    let admin = native(options.clone())?;
    admin
        .query("CREATE DATABASE fleet55_central")
        .unprepared()
        .await?;
    admin.close().await;
    let central = options.clone().database("fleet55_central");
    fleet_lifecycle::central_fixture(native(central.clone())?).await?;
    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let (registry, provisioner) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(&issuer.verifier(), directory.path().join("registry.db"))
                .await?,
        );
        registry.install_database_events().await?;
        let a = "a".parse::<TenantId>()?;
        let b = "b".parse::<TenantId>()?;
        let a_record = registry.create(&a, &TenantMetadata::default()).await?;
        let b_record = registry.create(&b, &TenantMetadata::default()).await?;
        // An active registry row without a configured server allocation is
        // excluded from --all and rejected when selected explicitly.
        registry
            .create(&"unmapped".parse()?, &TenantMetadata::default())
            .await?;
        let provisioner = Arc::new(fleet_lifecycle::postgres_provisioner(
            registry.clone(),
            central,
        )?);
        for record in [&a_record, &b_record] {
            provisioner.prepare_runtime_login(record.revision()).await?;
            provisioner.create(record.revision()).await?;
        }
        Ok::<_, laravel::Error>((registry, provisioner))
    })
    .await??;
    if native_files {
        issuer.activate(&"a".parse()?)?;
        issuer.activate(&"b".parse()?)?;
        return native_lifecycle::exercise_server(
            &issuer,
            &registry,
            |files| {
                FleetConsole::new(
                    DurableAuthority::new(issuer.clone(), registry.clone())?,
                    Arc::new(fleet_lifecycle::Admin),
                )
                .with_postgres_lifecycle(provisioner.clone(), files, vec![])
            },
            |name| native(options.clone().database(name)),
        )
        .await;
    }
    let (migrations, seeders) = fleet_lifecycle::manifests();
    let service = FleetConsole::new(
        DurableAuthority::new(issuer.clone(), registry.clone())?,
        Arc::new(fleet_lifecycle::Admin),
    )
    .with_postgres_lifecycle(provisioner, migrations, seeders)?;
    fleet_lifecycle::exercise(
        service,
        &issuer,
        &registry,
        |name| native(options.clone().database(name)),
        true,
    )
    .await?;
    if let Some(executable) = std::env::var_os("TENANCY_POSTGRES_FLEET_CLI") {
        fleet_lifecycle::exercise_postgres_cli(&executable, directory.path(), |name| {
            native(options.clone().database(name))
        })
        .await?;
    }
    Ok(())
}

#[derive(db::FromRow)]
struct Record {
    marker: String,
}

#[derive(db::FromRow)]
struct Backend {
    pid: i32,
}

#[derive(db::FromRow)]
struct Drift {
    pid: i32,
    marker: String,
}

#[tokio::test]
async fn postgres_schema_catalog_fences_roles_and_reestablishes_search_path_on_reuse()
-> laravel::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(60), exercise_schemas()).await?
}

async fn exercise_schemas() -> laravel::Result<()> {
    let port = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    let a_options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("schema_a_user")
        .password("fixture-schema-a")
        .database("tenancy_schemas")
        .ssl_mode(SslMode::Disable);
    let b_options = a_options
        .clone()
        .username("schema_b_user")
        .password("fixture-schema-b");
    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    issuer.activate(&a)?;
    issuer.activate(&b)?;
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("schema_registry.sqlite"),
            )
            .await?,
        );
        for tenant in [&a, &b] {
            registry.create(tenant, &TenantMetadata::default()).await?;
        }
        for schema in ["tenant_a", "tenant_b, public", "pg_catalog"] {
            assert!(
                TenantDatabases::postgres_schema_durable(
                    registry.clone(),
                    [
                        (a.clone(), "a".into(), a_options.clone(), "tenant_a".into()),
                        (b.clone(), "b".into(), b_options.clone(), schema.into()),
                    ],
                )
                .await
                .is_err()
            );
        }
        let catalog = TenantDatabases::postgres_schema_durable(
            registry.clone(),
            [
                (a.clone(), "a".into(), a_options.clone(), "tenant_a".into()),
                (b.clone(), "b".into(), b_options.clone(), "tenant_b".into()),
            ],
        )
        .await?;
        Ok::<_, laravel::Error>((registry, catalog))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry)?;
    assert!(catalog.current().is_err());

    run_durable_tenant(grant(&issuer, &durable, &a).await?, async {
        assert!(catalog.connection("b").is_err());
        let conn = catalog.current()?;
        let drift = conn.find::<Drift>("drift", 1).await?.unwrap();
        assert_eq!(drift.marker, "tenant_b");
        let reused = conn.find::<Backend>("backend", 1).await?.unwrap();
        assert_eq!(drift.pid, reused.pid);
        assert_eq!(
            conn.find::<Record>("records", 1).await?.unwrap().marker,
            "schema-A"
        );
        assert_eq!(
            conn.update_text("records", 1, "marker", "A-saved").await?,
            1
        );
        assert_eq!(
            conn.find::<Record>("tenant_a.records", 1)
                .await?
                .unwrap()
                .marker,
            "A-saved"
        );
        Ok(())
    })
    .await?;
    run_durable_tenant(grant(&issuer, &durable, &b).await?, async {
        assert!(catalog.connection("a").is_err());
        let conn = catalog.current()?;
        assert_eq!(
            conn.find::<Record>("records", 1).await?.unwrap().marker,
            "schema-B"
        );
        assert_eq!(
            conn.update_text("tenant_b.records", 1, "marker", "B-saved")
                .await?,
            1
        );
        assert_eq!(
            conn.find::<Record>("records", 1).await?.unwrap().marker,
            "B-saved"
        );
        Ok(())
    })
    .await?;

    for (role, other, denied_read, denied_write, own_read, expected) in [
        (
            a_options,
            "tenant_b",
            "SELECT marker FROM tenant_b.records",
            "UPDATE tenant_b.records SET marker = 'denied'",
            "SELECT marker FROM tenant_a.records WHERE id = 1",
            "A-saved",
        ),
        (
            b_options,
            "tenant_a",
            "SELECT marker FROM tenant_a.records",
            "UPDATE tenant_a.records SET marker = 'denied'",
            "SELECT marker FROM tenant_b.records WHERE id = 1",
            "B-saved",
        ),
    ] {
        let inspector = native(role.options(format!("-c search_path={other}")))?;
        assert!(
            inspector
                .query(denied_read)
                .scalar::<String>()
                .await
                .is_err()
        );
        assert!(inspector.query(denied_write).statement().await.is_err());
        assert!(
            inspector
                .query("SELECT marker FROM records")
                .scalar::<String>()
                .await
                .is_err()
        );
        assert_eq!(
            inspector
                .query(own_read)
                .scalar::<String>()
                .await?
                .as_deref(),
            Some(expected)
        );
    }
    Ok(())
}

fn native(options: PostgresOptions) -> laravel::Result<Connection> {
    let manager = DatabaseManager::new(&Database::default(), ".");
    manager.add_connection("inspect", ConnectionConfig::postgres(options));
    manager.connection("inspect")
}

async fn grant(
    issuer: &Authority,
    durable: &DurableAuthority,
    tenant: &TenantId,
) -> laravel::Result<DurableTenantGrant> {
    run_central(issuer.grant_central()?, async {
        Ok(durable.authorize(durable.observe(tenant).await?)?)
    })
    .await?
}

#[tokio::test]
async fn real_postgres_databases_isolate_writes_and_quarantine_cancelled_transactions()
-> laravel::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(60), exercise()).await?
}

async fn exercise() -> laravel::Result<()> {
    let port = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    let a_options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("tenancy_a_user")
        .password("fixture-a")
        .database("tenancy_a")
        .ssl_mode(SslMode::Disable);
    let b_options = a_options
        .clone()
        .username("tenancy_b_user")
        .password("fixture-b")
        .database("tenancy_b");
    let inspector_a = native(a_options.clone())?;
    let inspector_b = native(b_options.clone())?;
    for (options, other) in [
        (a_options.clone(), "tenancy_b"),
        (b_options.clone(), "tenancy_a"),
        (a_options.clone(), "postgres"),
    ] {
        let denied = native(options.database(other))?
            .query("SELECT current_database()")
            .scalar::<String>()
            .await;
        assert!(denied.is_err(), "a runtime role reached {other}");
    }

    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    issuer.activate(&a)?;
    issuer.activate(&b)?;
    let (registry, catalog, invalid_checkout) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("registry.sqlite"),
            )
            .await?,
        );
        for tenant in [&a, &b] {
            registry.create(tenant, &TenantMetadata::default()).await?;
        }
        assert!(
            TenantDatabases::postgres_durable(
                registry.clone(),
                [
                    (a.clone(), "a".into(), a_options.clone()),
                    (b.clone(), "b".into(), a_options.clone()),
                ]
            )
            .await
            .is_err()
        );
        let catalog = TenantDatabases::postgres_durable(
            registry.clone(),
            [
                (a.clone(), "a".into(), a_options.clone()),
                (b.clone(), "b".into(), b_options.clone()),
            ],
        )
        .await?;
        let invalid_checkout = TenantDatabases::postgres_durable(
            registry.clone(),
            [(
                b.clone(),
                "b".into(),
                b_options.password("wrong-fixture-password"),
            )],
        )
        .await?;
        Ok::<_, laravel::Error>((registry, Arc::new(catalog), invalid_checkout))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry.clone())?;
    assert!(catalog.current().is_err());

    let update = async |tenant: &TenantId, other: &str, initial: &str, value: &str| {
        run_durable_tenant(grant(&issuer, &durable, tenant).await?, async {
            assert!(catalog.connection(other).is_err());
            let connection = catalog.current()?;
            assert_eq!(
                connection
                    .find::<Record>("records", 1)
                    .await?
                    .unwrap()
                    .marker,
                initial
            );
            assert_eq!(
                connection
                    .update_text("records", 1, "marker", value)
                    .await?,
                1
            );
            Ok(connection)
        })
        .await
    };
    let (handle_a, handle_b) = tokio::try_join!(
        update(&a, "b", "A", "A-updated"),
        update(&b, "a", "B", "B-updated")
    )?;
    run_durable_tenant(grant(&issuer, &durable, &b).await?, async {
        assert!(handle_a.find::<Record>("records", 1).await.is_err());
        assert!(handle_b.find::<Record>("records", 1).await.is_err());
        let handle_b = catalog.current()?;
        let error = invalid_checkout
            .current()?
            .find::<Record>("records", 1)
            .await
            .err()
            .expect("incorrect credentials must deny checkout");
        assert!(!format!("{error:?}").contains("wrong-fixture-password"));
        assert_eq!(
            handle_b.find::<Record>("records", 1).await?.unwrap().marker,
            "B-updated"
        );
        Ok(())
    })
    .await?;

    let stale_grant = grant(&issuer, &durable, &a).await?;
    let (entered, pending) = oneshot::channel();
    let task = tokio::spawn(run_durable_tenant(
        grant(&issuer, &durable, &a).await?,
        async move {
            assert!(handle_a.find::<Record>("records", 1).await.is_err());
            catalog
                .current()?
                .transaction(async |connection| {
                    connection
                        .update_text("records", 1, "marker", "uncommitted")
                        .await?;
                    entered.send(()).unwrap();
                    std::future::pending::<laravel::Result<()>>().await
                })
                .await
        },
    ));
    pending.await?;
    run_central(issuer.grant_central()?, async {
        let record = registry.get(&a).await?.unwrap();
        registry.rotate(record.revision()).await?;
        assert_eq!(
            registry.drain_status(&a).await?,
            DrainStatus {
                executions: 1,
                operations: 1,
                stale: 2,
            }
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;

    let stale = run_durable_tenant::<(), _>(stale_grant, async { panic!("stale grant entered") })
        .await
        .unwrap_err();
    assert_eq!(
        stale.downcast_ref::<RegistryError>(),
        Some(&RegistryError::StaleRevision)
    );
    let blocked = run_durable_tenant::<(), _>(grant(&issuer, &durable, &a).await?, async {
        panic!("replacement entered before drain")
    })
    .await
    .unwrap_err();
    assert_eq!(
        blocked.downcast_ref::<RegistryError>(),
        Some(&RegistryError::DrainPending)
    );

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    // A physical read that takes the row lock has to wait for native rollback.
    assert_eq!(
        inspector_a
            .query("SELECT marker FROM records WHERE id = 1 FOR UPDATE")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("A-updated")
    );
    assert_eq!(
        inspector_b
            .query("SELECT marker FROM records WHERE id = 1")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("B-updated")
    );
    let denied = run_durable_tenant(grant(&issuer, &durable, &a).await?, async {
        Err::<(), _>(ScopeError::Unavailable.into())
    })
    .await
    .unwrap_err();
    assert_eq!(
        denied.downcast_ref::<RegistryError>(),
        Some(&RegistryError::DrainPending)
    );
    run_central(issuer.grant_central()?, async {
        assert_eq!(registry.drain_status(&a).await?.stale, 2);
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

async fn check_cancelled_server_migration(
    registry: &rust_tenancy_lab::persistent_registry::SqliteRegistry,
    provisioner: &rust_tenancy_lab::database::PostgresProvisioner,
    target: &rust_tenancy_lab::persistent_registry::RegistryRevision,
    options: &PostgresOptions,
) -> laravel::Result<()> {
    use rust_tenancy_lab::{
        database::maintenance::{Migration, Mode, Operation, parallel::ServerRun},
        durable::execution::FailurePolicy,
        persistent_registry::{DatabaseOutcome, ReviewedOutcome},
    };
    use std::time::Duration;
    use tokio::sync::Notify;
    static COMMITTED: Notify = Notify::const_new();
    static RELEASE: Notify = Notify::const_new();
    let steps = [Migration {
        name: "cancellation_marker",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE cancellation_marker(id BIGINT)")
                    .statement()
                    .await?;
                tx.after_commit(|| async {
                    COMMITTED.notify_one();
                    RELEASE.notified().await;
                    Ok(())
                })
                .await
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE cancellation_marker")
                    .statement()
                    .await?;
                Ok(())
            })
        },
    }];
    let request = || ServerRun {
        targets: std::slice::from_ref(target),
        migrations: &steps,
        seeders: &[],
        operation: Operation::Migrate,
        limit: 1,
        policy: FailurePolicy::Stop,
    };
    let mut apply = Box::pin(provisioner.maintain_parallel(request(), |_| true));
    tokio::select! {
        result = &mut apply => panic!("migration finished before acknowledgement: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(10), COMMITTED.notified()) => result?,
    }
    drop(apply);
    RELEASE.notify_one();
    let events = registry.database_events(target.tenant_id()).await?;
    let receipt = events.last().unwrap();
    assert_eq!(receipt.outcome, DatabaseOutcome::Pending);
    assert!(
        provisioner
            .maintain_parallel(request(), |_| true)
            .await
            .is_err()
    );
    let inspection = native(options.clone().database("newtenant_b_db"))?;
    assert_eq!(
        inspection
            .query("SELECT COUNT(*) FROM cancellation_marker")
            .scalar::<i64>()
            .await?,
        Some(0),
    );
    inspection.close().await;
    registry
        .review_database_event(
            target,
            receipt.operation_id,
            ReviewedOutcome::Applied,
            std::num::NonZeroU32::MIN,
        )
        .await?;
    assert!(
        provisioner
            .maintain(
                target,
                &steps,
                &[],
                Operation::RollbackLast,
                Mode::ConfirmDestructive
            )
            .await?
            .applied
    );
    Ok(())
}

#[tokio::test]
async fn postgres_provisioning_creates_restricted_databases_and_deletes_only_retired_owner()
-> laravel::Result<()> {
    use laravel::str::Uuid;
    use rust_tenancy_lab::database::{PostgresProvisioner, ProvisioningError, ServerAllocation};
    use rust_tenancy_lab::persistent_registry::{DatabaseOperation, DatabaseOutcome, Recorded};

    let port = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("postgres")
        .password("fixture-admin")
        .database("postgres")
        .ssl_mode(SslMode::Disable);
    let admin = native(options.clone())?;
    for sql in [
        "CREATE ROLE provision_limited LOGIN PASSWORD 'fixture-limited'",
        "GRANT CONNECT ON DATABASE postgres TO provision_limited",
    ] {
        admin.query(sql).unprepared().await?;
    }

    admin
        .query("CREATE DATABASE provision_template")
        .unprepared()
        .await?;
    let template = native(options.clone().database("provision_template"))?;
    template.query("CREATE TABLE inherited_fixture (marker text NOT NULL); INSERT INTO inherited_fixture VALUES ('template')").unprepared().await?;
    template.close().await;
    admin
        .query("ALTER DATABASE provision_template WITH IS_TEMPLATE true ALLOW_CONNECTIONS false")
        .unprepared()
        .await?;

    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    let (registry, provisioner, a_revision, b_revision) =
        run_central(issuer.grant_central()?, Box::pin(async {
            let registry = Arc::new(
                SqliteRegistry::create_sqlite(
                    &issuer.verifier(),
                    directory.path().join("provision.sqlite"),
                )
                .await?,
            );
            let a_revision = registry
                .create(&a, &TenantMetadata::default())
                .await?
                .revision()
                .clone();
            let b_revision = registry
                .create(&b, &TenantMetadata::default())
                .await?
                .revision()
                .clone();
            let allocation =
                |tenant: &TenantId, component: &str, role: &str, token: &str| ServerAllocation {
                    tenant: tenant.clone(),
                    database_component: component.into(),
                    runtime_role: role.into(),
                    allocation_id: Uuid::parse_str(token).unwrap(),
                };
            let a_allocation = || {
                allocation(
                    &a,
                    "a",
                    "provision_a",
                    "11111111-1111-4111-8111-111111111111",
                )
            };
            let b_allocation = || {
                allocation(
                    &b,
                    "b",
                    "provision_b",
                    "22222222-2222-4222-8222-222222222222",
                )
            };
            let invalid = allocation(
                &b,
                "b;bad",
                "provision_b",
                "22222222-2222-4222-8222-222222222222",
            );
            assert!(
                PostgresProvisioner::new(
                    registry.clone(),
                    options.clone(),
                    "newtenant_",
                    "_db",
                    [a_allocation(), invalid]
                )
                .is_err()
            );
            let provisioner = PostgresProvisioner::new(
                registry.clone(),
                options.clone(),
                "newtenant_",
                "_db",
                [a_allocation(), b_allocation()],
            )?;
            let provisioner = provisioner.with_template("provision_template")?;
            provisioner.prepare_runtime_login(&a_revision).await?;
            provisioner.prepare_runtime_login(&b_revision).await?;
            let denied = provisioner.delete_retired(&a_revision).await.unwrap_err();
            assert_eq!(denied.downcast_ref(), Some(&RegistryError::StaleRevision));
            let limited = PostgresProvisioner::new(
                registry.clone(),
                options
                    .clone()
                    .username("provision_limited")
                    .password("fixture-limited"),
                "newtenant_",
                "_db",
                [a_allocation()],
            )?;
            assert_eq!(
                limited
                    .create(&a_revision)
                    .await
                    .unwrap_err()
                    .downcast_ref(),
                Some(&ProvisioningError::MissingCreateDatabase)
            );
            assert_eq!(admin.query("SELECT count(*) FROM pg_catalog.pg_database WHERE datname='newtenant_a_db'").scalar::<i64>().await?, Some(0));
            registry.install_database_events().await?;
            let id = Uuid::from_u128(1);
            assert_eq!(
                provisioner.create_recorded(&a_revision, id).await?,
                Recorded::Completed(())
            );
            assert_eq!(
                provisioner.create_recorded(&a_revision, id).await?,
                Recorded::AlreadyCompleted
            );
            let duplicate = provisioner.create(&a_revision).await.unwrap_err();
            assert_eq!(
                duplicate.downcast_ref(),
                Some(&ProvisioningError::CreateUnconfirmed)
            );
            provisioner.create(&b_revision).await?;
            use rust_tenancy_lab::database::maintenance::{
                Change, Migration, Mode, Operation, Seeder, ServerSelection,
            };
            let migrations = [Migration {
                name: "records",
                up: |tx| {
                    Box::pin(async move {
                        tx.query("CREATE TABLE records (id bigint PRIMARY KEY, marker text)")
                            .unprepared()
                            .await?;
                        Ok(())
                    })
                },
                down: |tx| Box::pin(async move { tx.schema().drop("records").await }),
            }];
            let seeders = [Seeder {
                name: "sample",
                run: |tx| {
                    Box::pin(async move {
                        tx.query("INSERT INTO records VALUES (1, 'provisioned')")
                            .statement()
                            .await?;
                        Ok(())
                    })
                },
            }];
            let preview = provisioner
                .maintain(
                    &a_revision,
                    &migrations,
                    &seeders,
                    Operation::Migrate,
                    Mode::Preview,
                )
                .await?;
            assert!(!preview.applied);
            assert_eq!(preview.changes, [Change::Migrate("records")]);
            let batch = provisioner
                .maintain_selection(
                    ServerSelection::AllActiveAllocations,
                    &migrations,
                    &seeders,
                    Operation::Migrate,
                    Mode::Preview,
                )
                .await?;
            assert_eq!(
                batch
                    .iter()
                    .map(|report| &report.tenant)
                    .collect::<Vec<_>>(),
                [&a, &b]
            );
            let unknown = [a_revision.clone(), a_revision.clone()];

            {
                use rust_tenancy_lab::{
                    database::maintenance::parallel::ServerRun,
                    durable::execution::{FailurePolicy, Outcome},
                };
                let targets = [b_revision.clone(), a_revision.clone()];
                {
                    // Dedicated empty allocations. The template-backed databases
                    // above already contain an inherited table and are ineligible.
                    let c="school-c".parse::<TenantId>()?;
                    let d="school-d".parse::<TenantId>()?;
                    let registry=Arc::new(SqliteRegistry::create_sqlite(&issuer.verifier(),directory.path().join("schema_registry.sqlite")).await?);
                    let c_rev=registry.create(&c,&TenantMetadata::default()).await?.revision().clone();
                    let d_rev=registry.create(&d,&TenantMetadata::default()).await?.revision().clone();
                    let empty=PostgresProvisioner::new(registry.clone(),options.clone(),"newtenant_","_db",[
                        allocation(&c,"c","schema_import_c","33333333-3333-4333-8333-333333333333"),
                        allocation(&d,"d","schema_import_d","44444444-4444-4444-8444-444444444444"),
                    ])?;
                    for revision in [&c_rev,&d_rev]{
                        empty.prepare_runtime_login(revision).await?;
                        empty.create(revision).await?;
                    }
                    assert!(empty.dump_schema(&c_rev,&migrations).await.is_err());
                    empty.maintain(&c_rev,&migrations,&[],Operation::Migrate,Mode::Apply).await?;
                    let dump=empty.dump_schema(&c_rev,&migrations).await?;
                    let d_admin = native(options.clone().database("newtenant_d_db"))?;
                    d_admin.query("CREATE SEQUENCE existing_sequence").statement().await?;
                    d_admin.close().await;
                    assert!(empty.load_schema(&d_rev,&migrations,&dump,Mode::Preview).await.is_err());
                    let d_admin = native(options.clone().database("newtenant_d_db"))?;
                    d_admin.query("DROP SEQUENCE existing_sequence").statement().await?;
                    d_admin.close().await;
                    let mut corrupt=dump.clone();
                    corrupt[0]^=1;
                    assert!(empty.load_schema(&d_rev,&migrations,&corrupt,Mode::Apply).await.is_err());
                    assert!(!empty.load_schema(&d_rev,&migrations,&dump,Mode::Preview).await?.applied);
                    assert!(empty.load_schema(&d_rev,&migrations,&dump,Mode::Apply).await?.applied);
                    assert!(empty.load_schema(&d_rev,&migrations,&dump,Mode::Apply).await.is_err());
                    assert_eq!(empty.dump_schema(&d_rev,&migrations).await?,dump);
                    let targets=[c_rev.clone(),d_rev.clone()];
                    let c_admin = native(options.clone().database("newtenant_c_db"))?;
                    c_admin.query("CREATE INDEX records_marker_drift ON records(marker)").statement().await?;
                    c_admin.close().await;
                    assert!(empty.compact_schema(&targets,&migrations,&dump,|_|true).await.is_err());
                    let c_admin = native(options.clone().database("newtenant_c_db"))?;
                    c_admin.query("DROP INDEX records_marker_drift").statement().await?;
                    c_admin.close().await;
                    assert!(empty.compact_schema(&targets[..1],&migrations,&dump,|_|true).await.is_err());
                    assert!(empty.compact_schema(&targets,&migrations,&corrupt,|_|true).await.is_err());
                    assert!(empty.compact_schema(&targets,&migrations,&dump,|_|false).await.is_err());
                    empty.compact_schema(&targets,&migrations,&dump,|reports|reports.len()==2 && reports.iter().all(|r|!r.applied)).await?;
                    assert_eq!(empty.dump_schema(&targets[0],&migrations).await?,dump);
                    for revision in &targets{
                        empty.maintain(revision,&migrations,&[],Operation::RollbackLast,Mode::ConfirmDestructive).await?;
                    }
                    assert!(provisioner.load_schema(&b_revision,&migrations,&dump,Mode::Apply).await.is_err());
                }
                let request = |operation| ServerRun {
                    targets: &targets,
                    migrations: &migrations,
                    seeders: &seeders,
                    operation,
                    limit: 2,
                    policy: FailurePolicy::Continue,
                };
                assert!(
                    provisioner
                        .maintain_parallel(request(Operation::Migrate), |_| false)
                        .await
                        .is_err()
                );
                Box::pin(check_cancelled_server_migration(&registry, &provisioner, &b_revision, &options)).await?;
                let interrupted=[Migration{
                    name:"records",
                    up:|tx|Box::pin(async move{
                        if tx.query("SELECT current_database()").scalar::<String>().await?.as_deref()==Some("newtenant_b_db"){
                            return Err(std::io::Error::other("synthetic interruption").into())
                        }
                        tx.query("CREATE TABLE records (id bigint PRIMARY KEY, marker text)").unprepared().await?;
                        Ok(())
                    }),
                    down:migrations[0].down,
                }];
                let partial=provisioner.maintain_parallel(ServerRun{migrations:&interrupted,..request(Operation::Migrate)},|_|true).await?;
                assert!(matches!(partial[0].1,Outcome::Completed(_)));
                assert!(matches!(partial[1].1,Outcome::Failed));
                for operation in [
                    Operation::Migrate,
                    Operation::Fresh,
                    Operation::RollbackLast,
                ] {
                    let result = provisioner
                        .maintain_parallel(request(operation), |reports| {
                            reports.len() == 2 && reports.iter().all(|r| !r.applied)
                        })
                        .await?;
                    assert_eq!(result.len(), 2);
                    if operation==Operation::Migrate{
                        assert!(matches!(&result[0].1,Outcome::Completed(report) if report.changes.is_empty()));
                        assert!(matches!(&result[1].1,Outcome::Completed(report) if report.changes.len()==1));
                    }
                    assert!(result.iter().all(
                        |(_, status)| matches!(status,Outcome::Completed(report) if report.applied)
                    ));
                }
            }
            assert!(
                provisioner
                    .maintain_selection(
                        ServerSelection::Selected(&unknown),
                        &migrations,
                        &seeders,
                        Operation::Migrate,
                        Mode::Apply
                    )
                    .await
                    .is_err()
            );

            provisioner
                .maintain(
                    &a_revision,
                    &migrations,
                    &seeders,
                    Operation::Migrate,
                    Mode::Apply,
                )
                .await?;
            provisioner
                .maintain(
                    &a_revision,
                    &migrations,
                    &seeders,
                    Operation::Seed,
                    Mode::Apply,
                )
                .await?;
            assert!(
                provisioner
                    .maintain(
                        &a_revision,
                        &migrations,
                        &seeders,
                        Operation::Seed,
                        Mode::Apply
                    )
                    .await?
                    .changes
                    .is_empty()
            );

            let failing_down = [Migration {
                name: "records",
                up: migrations[0].up,
                down: |tx| {
                    Box::pin(async move {
                        tx.schema().drop("records").await?;
                        Err(std::io::Error::other("synthetic PostgreSQL rollback failure").into())
                    })
                },
            }];
            assert!(
                provisioner
                    .maintain(
                        &a_revision,
                        &failing_down,
                        &seeders,
                        Operation::Fresh,
                        Mode::ConfirmDestructive
                    )
                    .await
                    .is_err()
            );
            let snapshot = native(options.clone().database("newtenant_a_db"))?;
            assert_eq!(
                snapshot
                    .query("SELECT marker FROM records WHERE id = 1")
                    .scalar::<String>()
                    .await?
                    .as_deref(),
                Some("provisioned")
            );
            snapshot.close().await;

            let fresh = provisioner
                .maintain(
                    &a_revision,
                    &migrations,
                    &seeders,
                    Operation::Fresh,
                    Mode::ConfirmDestructive,
                )
                .await?;
            assert_eq!(
                fresh.changes,
                [
                    Change::Rollback("records"),
                    Change::ClearSeedHistory,
                    Change::Migrate("records")
                ]
            );
            provisioner
                .maintain(
                    &a_revision,
                    &migrations,
                    &seeders,
                    Operation::Seed,
                    Mode::Apply,
                )
                .await?;
            assert!(
                provisioner
                    .grant_runtime_tables(&a_revision, &["records", "missing_fixture"])
                    .await
                    .is_err()
            );
            let inspector = native(options.clone().database("newtenant_a_db"))?;
            assert_eq!(
                inspector
                    .query("SELECT has_table_privilege('provision_a', 'public.records', 'SELECT')")
                    .scalar::<bool>()
                    .await?,
                Some(false)
            );
            inspector.close().await;
            provisioner
                .grant_runtime_tables(&a_revision, &["records", "inherited_fixture"])
                .await?;
            provisioner
                .grant_runtime_tables(&b_revision, &["inherited_fixture"])
                .await?;
            for sql in [
                "ALTER ROLE provision_a LOGIN PASSWORD 'fixture-provision-a'",
                "ALTER ROLE provision_b LOGIN PASSWORD 'fixture-provision-b'",
            ] {
                admin.query(sql).unprepared().await?;
            }
            Ok::<_, laravel::Error>((registry, provisioner, a_revision, b_revision))
        }))
        .await??;
    assert!(provisioner.delete_retired(&a_revision).await.is_err());

    let a_runtime = options
        .clone()
        .database("newtenant_a_db")
        .username("provision_a")
        .password("fixture-provision-a");
    let b_runtime = options
        .clone()
        .database("newtenant_b_db")
        .username("provision_b")
        .password("fixture-provision-b");
    let b_connection = native(b_runtime)?;
    assert_eq!(
        b_connection
            .query("SELECT current_database()")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("newtenant_b_db")
    );
    let forbidden = native(a_runtime.clone().database("newtenant_b_db"))?;
    assert!(
        forbidden
            .query("SELECT current_database()")
            .scalar::<String>()
            .await
            .is_err()
    );
    let a_connection = native(a_runtime)?;
    assert_eq!(
        a_connection
            .query("SELECT marker FROM inherited_fixture")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("template")
    );
    assert_eq!(
        a_connection
            .query("SELECT marker FROM records WHERE id = 1")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("provisioned")
    );
    assert!(
        b_connection
            .query("SELECT marker FROM records")
            .scalar::<String>()
            .await
            .is_err()
    );

    assert_eq!(
        a_connection
            .query("SELECT current_database()")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("newtenant_a_db")
    );

    run_central(issuer.grant_central()?, async {
        let retired = registry.retire(&a_revision).await?;
        let denied = provisioner
            .delete_retired(retired.revision())
            .await
            .unwrap_err();
        assert_eq!(
            denied.downcast_ref(),
            Some(&ProvisioningError::DeleteUnconfirmed)
        );
        a_connection.close().await;
        let id = Uuid::from_u128(2);
        assert_eq!(
            provisioner
                .delete_retired_recorded(retired.revision(), id)
                .await?,
            Recorded::Completed(())
        );
        assert_eq!(
            provisioner
                .delete_retired_recorded(retired.revision(), id)
                .await?,
            Recorded::AlreadyCompleted
        );
        let events = registry.database_events(&a).await?;
        assert_eq!(
            events
                .iter()
                .map(|event| event.operation)
                .collect::<Vec<_>>(),
            [
                DatabaseOperation::Create,
                DatabaseOperation::Migrate,
                DatabaseOperation::Migrate,
                DatabaseOperation::Fresh,
                DatabaseOperation::Rollback,
                DatabaseOperation::Delete,
            ]
        );
        assert!(
            events
                .iter()
                .all(|event| event.outcome == DatabaseOutcome::Succeeded)
        );
        assert_eq!(
            admin
                .query(
                    "SELECT count(*) FROM pg_catalog.pg_database WHERE datname = 'newtenant_a_db'"
                )
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        assert_eq!(
            b_connection
                .query("SELECT current_database()")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some("newtenant_b_db")
        );
        assert_eq!(
            admin
                .query("SELECT current_database()")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some("postgres")
        );
        b_connection.close().await;
        let retired = registry.retire(&b_revision).await?;
        provisioner.delete_retired(retired.revision()).await?;
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}
