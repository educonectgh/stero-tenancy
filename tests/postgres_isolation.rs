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
            handle_a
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
